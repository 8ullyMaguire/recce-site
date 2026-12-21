use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone)]
pub struct AppState {
    pub pool: sqlx::PgPool,
    pub base_url: String,
    pub k_min: i64,
    pub admin_token: String,
    pub rate_per_min: usize,
    pub rate: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
    pub demo_seed: bool,
}

impl AppState {
    pub fn new(pool: sqlx::PgPool) -> Self {
        let base_url = std::env::var("RECCE_SITE_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8055".into());
        let k_min = std::env::var("RECCE_K_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
        let admin_token = std::env::var("RECCE_ADMIN_TOKEN").unwrap_or_default();
        let rate_per_min = std::env::var("RECCE_RATE_PER_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
        let demo_seed = std::env::var("RECCE_SEED_DEMO").map(|v| v != "0").unwrap_or(true);
        Self { pool, base_url: base_url.trim_end_matches('/').to_string(), k_min, admin_token, rate_per_min, rate: Arc::new(Mutex::new(HashMap::new())), demo_seed }
    }

    pub fn check_rate(&self, headers: &HeaderMap) -> Result<(), AppError> {
        let key = headers.get("cf-connecting-ip").and_then(|v| v.to_str().ok())
            .or_else(|| headers.get("x-real-ip").and_then(|v| v.to_str().ok()))
            .or_else(|| headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()))
            .unwrap_or("local").trim().to_string();
        let now = Instant::now();
        let mut map = self.rate.lock().map_err(|_| AppError::internal("rate limiter poisoned"))?;
        let entry = map.entry(key).or_default();
        entry.retain(|t| now.duration_since(*t).as_secs() < 60);
        if entry.len() >= self.rate_per_min {
            return Err(AppError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many requests; retry later"));
        }
        entry.push(now);
        if map.len() > 4096 {
            map.retain(|_, v| v.iter().any(|t| now.duration_since(*t).as_secs() < 60));
        }
        Ok(())
    }

    pub fn require_admin(&self, headers: &HeaderMap) -> Result<(), AppError> {
        if self.admin_token.is_empty() {
            return Err(AppError::new(StatusCode::SERVICE_UNAVAILABLE, "admin_disabled", "RECCE_ADMIN_TOKEN is not configured"));
        }
        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
        let ok = auth.strip_prefix("Bearer ").map(|t| t == self.admin_token).unwrap_or(false);
        if !ok { return Err(AppError::new(StatusCode::UNAUTHORIZED, "unauthorized", "admin bearer token required")); }
        Ok(())
    }
}

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub code: String,
    pub detail: String,
}

impl AppError {
    pub fn new(status: StatusCode, code: &str, detail: impl Into<String>) -> Self {
        Self { status, code: code.into(), detail: detail.into() }
    }
    pub fn bad(code: &str, detail: impl Into<String>) -> Self { Self::new(StatusCode::BAD_REQUEST, code, detail) }
    pub fn internal(detail: impl Into<String>) -> Self { Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", detail) }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let mut res = (self.status, Json(json!({"error": self.code, "detail": self.detail}))).into_response();
        if self.status == StatusCode::TOO_MANY_REQUESTS {
            res.headers_mut().insert("retry-after", axum::http::HeaderValue::from_static("60"));
        }
        res
    }
}

pub type AppResult<T> = Result<T, AppError>;

pub fn db_err(e: sqlx::Error) -> AppError {
    AppError::internal(format!("database error: {e}"))
}
