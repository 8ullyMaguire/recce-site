use crate::db::{apply_catalog, catalog_version, record_audit, software_count};
use crate::lift::{rebuild_aggregates, seed_demo_if_empty};
use crate::models::CatalogFile;
use crate::state::{db_err, AppError, AppResult, AppState};
use crate::util::{day_offset, sha256_hex, today};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, ETAG};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;

fn json_etag(headers: &HeaderMap, value: &Value, status: StatusCode) -> AppResult<Response> {
    let body = serde_json::to_string(value).map_err(|e| AppError::internal(e.to_string()))?;
    let tag = format!("\"{}\"", &sha256_hex(body.as_bytes())[..24]);
    if headers.get("if-none-match").and_then(|v| v.to_str().ok()).map(|v| v.split(',').any(|x| x.trim() == tag)).unwrap_or(false) {
        return Response::builder().status(StatusCode::NOT_MODIFIED).header(ETAG, tag).body(Body::empty()).map_err(|e| AppError::internal(e.to_string()));
    }
    Response::builder().status(status).header(CONTENT_TYPE, "application/json").header(ETAG, tag).body(Body::from(body)).map_err(|e| AppError::internal(e.to_string()))
}

pub async fn active_installations(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(DISTINCT s.installation_id) FROM snapshots s JOIN installations i ON i.id=s.installation_id WHERE s.source='recce' AND s.day >= $1 AND i.revoked_at IS NULL"
    ).bind(day_offset(30)).fetch_one(pool).await.unwrap_or(0)
}

pub async fn get_health(State(state): State<AppState>) -> Json<Value> {
    let ok: i64 = sqlx::query_scalar("SELECT 1::bigint").fetch_one(&state.pool).await.unwrap_or(0);
    Json(json!({
        "status": if ok == 1 { "ok" } else { "degraded" },
        "service": "recce-site",
        "protocols": {"recce": [1], "pkgstats_compat": 1},
        "model": "site-lift-v1",
        "k_min": state.k_min,
        "catalog_version": catalog_version(&state.pool).await,
        "admin_configured": !state.admin_token.is_empty()
    }))
}

pub async fn get_catalog(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> AppResult<Response> {
    let version = catalog_version(&state.pool).await;
    if q.get("since").map(|s| s == &version).unwrap_or(false) {
        return json_etag(&headers, &json!({"version": version, "up_to_date": true}), StatusCode::OK);
    }
    let rows = sqlx::query("SELECT id,slug,name,summary,description,categories,tags,homepage,kind,install_hint,fit_source,exec_name,package FROM software ORDER BY name")
        .fetch_all(&state.pool).await.map_err(db_err)?;
    let items: Vec<Value> = rows.iter().map(software_json).collect();
    let rels = sqlx::query("SELECT from_id,to_id,kind,weight,provenance FROM software_relation ORDER BY from_id,to_id,kind")
        .fetch_all(&state.pool).await.map_err(db_err)?;
    let relations: Vec<Value> = rels.iter().map(|r| json!({
        "from": r.get::<String,_>(0), "to": r.get::<String,_>(1), "kind": r.get::<String,_>(2),
        "weight": r.get::<f64,_>(3), "provenance": r.get::<String,_>(4)
    })).collect();
    let meta = sqlx::query("SELECT version, hash, source, retrieved_at::text FROM catalog_snapshots ORDER BY retrieved_at DESC LIMIT 1").fetch_optional(&state.pool).await.map_err(db_err)?;
    let meta_json = meta.map(|r| json!({"version": r.get::<String,_>(0), "hash": r.get::<String,_>(1), "source": r.get::<String,_>(2), "retrieved_at": r.get::<String,_>(3)})).unwrap_or_else(|| json!({}));
    let mut out = json!({"version": version, "snapshot": meta_json, "schema": "recce.protocol.v1", "items": items, "relations": relations});
    if let Some(raw) = q.get("signed") { out["signed_note"] = json!(format!("signed snapshot request: {raw} (content hash is in snapshot.hash; recommend publishing offline signatures)")); }
    json_etag(&headers, &out, StatusCode::OK)
}

pub async fn get_lift(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> AppResult<Response> {
    let context = q.get("context").cloned().unwrap_or_else(|| "all".into());
    let limit = q.get("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(25).clamp(1, 200);
    let window = parse_window(q.get("window").or_else(|| q.get("window_days")))?;
    let ctx = sqlx::query("SELECT slug,name,kind,description FROM contexts WHERE slug=$1").bind(&context).fetch_optional(&state.pool).await.map_err(db_err)?;
    let Some(ctx) = ctx else { return Err(AppError::new(StatusCode::NOT_FOUND, "unknown_context", format!("unknown context: {context}"))); };
    let edges = lift_edges_for(&state.pool, &context, limit, window).await?;
    let out = json!({
        "context": {"slug": ctx.get::<String,_>(0), "name": ctx.get::<String,_>(1), "kind": ctx.get::<String,_>(2), "description": ctx.get::<String,_>(3)},
        "algorithm": "site-lift-v1",
        "window_days": window,
        "available_windows": [7, 30, 90, 365],
        "k_min": state.k_min,
        "ordering": "score desc where score = ci_low * outcome_weight; outcome_weight dampens lift using accepted/impression feedback (min 10 impressions); never raw popularity",
        "pseudo_count": 20.0,
        "support_threshold": state.k_min,
        "edges": edges,
    });
    json_etag(&headers, &out, StatusCode::OK)
}

pub fn parse_window(raw: Option<&String>) -> AppResult<i64> {
    let w = raw.map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("30");
    match w.parse::<i64>() {
        Ok(v) if [7, 30, 90, 365].contains(&v) => Ok(v),
        _ => Err(AppError::bad("invalid_window", "window must be one of 7, 30, 90 or 365 days")),
    }
}

pub async fn lift_edges_for(pool: &sqlx::PgPool, context: &str, limit: i64, window: i64) -> AppResult<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT context, candidate, observed, expected, support, lift, ci_low, algorithm, computed_at::text, window_days, outcome_weight, outcome_lift, (ci_low * outcome_weight) AS score
         FROM lift_edges WHERE context=$1 AND window_days=$3
         ORDER BY (ci_low * outcome_weight) DESC, ci_low DESC, lift DESC, candidate LIMIT $2"
    ).bind(context).bind(limit).bind(window).fetch_all(pool).await.map_err(db_err)?;
    Ok(rows.iter().map(|r| json!({
        "context": r.get::<String,_>(0), "candidate": r.get::<String,_>(1), "observed": r.get::<i64,_>(2),
        "expected": r.get::<f64,_>(3), "support": r.get::<i64,_>(4), "lift": r.get::<f64,_>(5),
        "ci_low": r.get::<f64,_>(6), "algorithm": r.get::<String,_>(7), "computed_at": r.get::<String,_>(8),
        "window_days": r.get::<i32,_>(9), "outcome_weight": r.get::<f64,_>(10),
        "outcome_lift": r.get::<f64,_>(11), "score": r.get::<f64,_>(12)
    })).collect())
}

fn software_json(row: &sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<String,_>("id"), "slug": row.get::<String,_>("slug"), "name": row.get::<String,_>("name"),
        "summary": row.get::<String,_>("summary"), "description": row.get::<String,_>("description"),
        "categories": row.try_get::<Value,_>("categories").unwrap_or_else(|_| json!([])),
        "tags": row.try_get::<Value,_>("tags").unwrap_or_else(|_| json!([])),
        "homepage": row.get::<String,_>("homepage"), "kind": row.get::<String,_>("kind"),
        "install_hint": row.get::<String,_>("install_hint"), "fit_source": row.get::<String,_>("fit_source"),
        "exec_name": row.get::<String,_>("exec_name"), "package": row.get::<String,_>("package")
    })
}

const SOFTWARE_COLS: &str = "id,slug,name,summary,description,categories,tags,homepage,kind,install_hint,fit_source,exec_name,package";

#[derive(Deserialize)]
pub struct SoftwareQuery { pub q: Option<String>, pub category: Option<String>, pub limit: Option<i64>, pub offset: Option<i64>, pub sort: Option<String> }

pub async fn get_software_list(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<SoftwareQuery>) -> AppResult<Response> {
    let rows = sqlx::query(&format!("SELECT {SOFTWARE_COLS} FROM software ORDER BY name")).fetch_all(&state.pool).await.map_err(db_err)?;
    let ql = q.q.as_deref().unwrap_or("").trim().to_lowercase();
    let cat = q.category.as_deref().unwrap_or("").trim().to_lowercase();
    let mut items: Vec<Value> = rows.iter().map(software_json).filter(|v| {
        let name = v["name"].as_str().unwrap_or("").to_lowercase();
        let summary = v["summary"].as_str().unwrap_or("").to_lowercase();
        let tags = v["tags"].to_string().to_lowercase();
        let cats = v["categories"].to_string().to_lowercase();
        let text_ok = ql.is_empty() || name.contains(&ql) || summary.contains(&ql) || tags.contains(&ql) || v["id"].as_str().unwrap_or("").contains(&ql);
        let cat_ok = cat.is_empty() || cats.contains(&cat);
        text_ok && cat_ok
    }).collect();
    let sort = q.sort.as_deref().unwrap_or("name");
    if sort == "category" { items.sort_by(|a, b| a["categories"].to_string().cmp(&b["categories"].to_string()).then(a["name"].as_str().cmp(&b["name"].as_str()))); }
    let total = items.len() as i64;
    let limit = q.limit.unwrap_or(100).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let page: Vec<Value> = items.into_iter().skip(offset as usize).take(limit as usize).collect();
    let out = json!({"items": page, "total": total, "limit": limit, "offset": offset, "ordering": "stable by name/category; no popularity default", "k_min": state.k_min});
    json_etag(&headers, &out, StatusCode::OK)
}

pub async fn get_software_detail(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> AppResult<Response> {
    let sw = sqlx::query(&format!("SELECT {SOFTWARE_COLS} FROM software WHERE slug=$1 OR id=$1")).bind(&slug).fetch_optional(&state.pool).await.map_err(db_err)?;
    let Some(sw) = sw else { return Err(AppError::new(StatusCode::NOT_FOUND, "not_found", format!("unknown software: {slug}"))); };
    let id: String = sw.get("id");
    let base = software_json(&sw);
    let aliases: Vec<Value> = sqlx::query("SELECT manager,package_name,desktop_id,external_id FROM software_alias WHERE software_id=$1 ORDER BY manager,package_name")
        .bind(&id).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"manager": r.get::<String,_>(0), "package_name": r.get::<String,_>(1), "desktop_id": r.get::<String,_>(2), "external_id": r.get::<String,_>(3)})).collect();
    let rels: Vec<Value> = sqlx::query("SELECT from_id,to_id,kind,weight FROM software_relation WHERE from_id=$1 OR to_id=$1 ORDER BY kind,to_id")
        .bind(&id).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"from": r.get::<String,_>(0), "to": r.get::<String,_>(1), "kind": r.get::<String,_>(2), "weight": r.get::<f64,_>(3)})).collect();
    let series: Vec<Value> = sqlx::query("SELECT day, devices, runs_bucket_sum, focus_bucket_sum, stack_count FROM usage_daily WHERE software_id=$1 AND devices >= $2 ORDER BY day ASC")
        .bind(&id).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"day": r.get::<String,_>(0), "devices": r.get::<i64,_>(1), "runs_bucket_sum": r.get::<i64,_>(2), "focus_bucket_sum": r.get::<i64,_>(3), "stack_count": r.get::<i64,_>(4)})).collect();
    let total = active_installations(&state.pool).await;
    let latest_devices = series.last().and_then(|v| v["devices"].as_i64()).unwrap_or(0);
    let share = if total > 0 { latest_devices as f64 / total as f64 } else { 0.0 };
    let peers: Vec<Value> = if total >= state.k_min {
        sqlx::query("SELECT CASE WHEN a=$1 THEN b ELSE a END AS peer, observed, expected, support, lift, ci_low FROM stack_cooccurrence WHERE context='global' AND (a=$1 OR b=$1) AND support >= $2 ORDER BY ci_low DESC, lift DESC LIMIT 12")
            .bind(&id).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"peer": r.get::<String,_>(0), "observed": r.get::<i64,_>(1), "expected": r.get::<f64,_>(2), "support": r.get::<i64,_>(3), "lift": r.get::<f64,_>(4), "ci_low": r.get::<f64,_>(5)})).collect()
    } else { vec![] };
    let lifted_from: Vec<Value> = sqlx::query("SELECT context, observed, expected, support, lift, ci_low FROM lift_edges WHERE candidate=$1 AND window_days=30 ORDER BY (ci_low * outcome_weight) DESC, ci_low DESC, lift DESC LIMIT 12")
        .bind(&id).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"context": r.get::<String,_>(0), "observed": r.get::<i64,_>(1), "expected": r.get::<f64,_>(2), "support": r.get::<i64,_>(3), "lift": r.get::<f64,_>(4), "ci_low": r.get::<f64,_>(5)})).collect();
    let out = json!({
        "software": base, "aliases": aliases, "relations": rels,
        "adoption": {"latest_devices": latest_devices, "active_installations": total, "share": share, "support": latest_devices, "k_min": state.k_min,
                     "ci_95_low": wilson(latest_devices as f64, total as f64, 1.96), "suppressed": total < state.k_min},
        "series": series, "peers": peers, "lift_edges": lifted_from,
        "coverage": "usage/lift from opt-in recce snapshots only; pkgstats records are inventory-only",
        "model": "site-lift-v1"
    });
    json_etag(&headers, &out, StatusCode::OK)
}

pub fn wilson(k: f64, n: f64, z: f64) -> f64 {
    if n <= 0.0 { return 0.0; }
    let p = (k / n).clamp(0.0, 1.0);
    let denom = 1.0 + z * z / n;
    let center = p + z * z / (2.0 * n);
    let margin = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
    ((center - margin) / denom).clamp(0.0, 1.0)
}

pub async fn get_stacks(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    let rows = sqlx::query("SELECT slug,name,kind,description,definition_json FROM contexts WHERE kind='stack' ORDER BY name").fetch_all(&state.pool).await.map_err(db_err)?;
    let mut items = Vec::new();
    for r in rows {
        let slug: String = r.get(0);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lift_edges WHERE context=$1 AND window_days=30").bind(&slug).fetch_one(&state.pool).await.unwrap_or(0);
        items.push(json!({"slug": slug, "name": r.get::<String,_>(1), "kind": r.get::<String,_>(2), "description": r.get::<String,_>(3), "definition": r.try_get::<Value,_>(4).unwrap_or_else(|_| json!({})), "lift_edges": n}));
    }
    json_etag(&headers, &json!({"items": items, "note": "stack archetypes from co-occurrence and explicit definitions"}), StatusCode::OK)
}

async fn context_detail(state: &AppState, headers: HeaderMap, slug: &str, expected_kind: &str) -> AppResult<Response> {
    let row = sqlx::query("SELECT slug,name,kind,description,definition_json FROM contexts WHERE slug=$1").bind(slug).fetch_optional(&state.pool).await.map_err(db_err)?;
    let Some(row) = row else { return Err(AppError::new(StatusCode::NOT_FOUND, "not_found", format!("unknown context: {slug}"))); };
    let kind: String = row.get("kind");
    if kind != expected_kind { return Err(AppError::new(StatusCode::NOT_FOUND, "not_found", format!("{slug} is not a {expected_kind}"))); }
    let edges = lift_edges_for(&state.pool, slug, 50, 30).await?;
    let out = json!({"context": {"slug": row.get::<String,_>("slug"), "name": row.get::<String,_>("name"), "kind": kind, "description": row.get::<String,_>("description"), "definition": row.try_get::<Value,_>("definition_json").unwrap_or_else(|_| json!({}))},
        "algorithm": "site-lift-v1", "k_min": state.k_min, "edges": edges,
        "note": "ranked by lower confidence bound of observed/expected adoption; raw counts are shown only as evidence"});
    json_etag(&headers, &out, StatusCode::OK)
}

pub async fn get_stack_detail(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> AppResult<Response> {
    context_detail(&state, headers, &slug, "stack").await
}

pub async fn get_task_detail(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> AppResult<Response> {
    context_detail(&state, headers, &slug, "task").await
}

pub async fn get_trends(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> AppResult<Response> {
    let window = parse_window(q.get("window").or_else(|| q.get("window_days")))?;
    let start = day_offset(window);
    let days = sqlx::query(
        "SELECT day, COUNT(DISTINCT software_id) AS tools, SUM(devices)::bigint AS device_tool_pairs, SUM(runs_bucket_sum)::bigint AS runs_bucket_sum
         FROM usage_daily WHERE devices >= $1 AND day >= $2 GROUP BY day ORDER BY day DESC LIMIT 365"
    ).bind(state.k_min).bind(&start).fetch_all(&state.pool).await.map_err(db_err)?;
    let daily: Vec<Value> = days.iter().map(|r| json!({"day": r.get::<String,_>(0), "active_tools": r.get::<i64,_>(1), "device_tool_pairs": r.get::<i64,_>(2), "runs_bucket_sum": r.get::<i64,_>(3)})).collect();
    let rising = sqlx::query(
        "SELECT context, candidate, observed, expected, support, lift, ci_low, outcome_weight, (ci_low * outcome_weight) AS score FROM lift_edges WHERE support >= $1 AND window_days=$2 ORDER BY (ci_low * outcome_weight) DESC, ci_low DESC, lift DESC LIMIT 25"
    ).bind(state.k_min).bind(window).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({
        "context": r.get::<String,_>(0), "candidate": r.get::<String,_>(1), "observed": r.get::<i64,_>(2), "expected": r.get::<f64,_>(3),
        "support": r.get::<i64,_>(4), "lift": r.get::<f64,_>(5), "ci_low": r.get::<f64,_>(6),
        "outcome_weight": r.get::<f64,_>(7), "score": r.get::<f64,_>(8)
    })).collect::<Vec<_>>();
    let mix = sqlx::query("SELECT c.cat AS category, COUNT(DISTINCT u.software_id) AS tools FROM usage_daily u JOIN software s ON s.id=u.software_id CROSS JOIN LATERAL jsonb_array_elements_text(s.categories) AS c(cat) WHERE u.devices >= $1 AND u.day >= $2 GROUP BY c.cat ORDER BY tools DESC LIMIT 12")
        .bind(state.k_min).bind(&start).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({"category": r.get::<String,_>(0), "tools": r.get::<i64,_>(1)})).collect::<Vec<_>>();
    json_etag(&headers, &json!({"window_days": window, "available_windows": [7,30,90,365], "daily": daily, "rising": rising, "category_mix": mix, "k_min": state.k_min, "note": "daily cells suppressed below k_min; rising ranked by ci_low * outcome_weight"}), StatusCode::OK)
}

pub async fn get_compare(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> AppResult<Response> {
    let a = q.get("a").cloned().unwrap_or_default();
    let b = q.get("b").cloned().unwrap_or_default();
    if a.is_empty() || b.is_empty() { return Err(AppError::bad("missing_params", "query parameters a and b are required")); }
    let fa = sqlx::query(&format!("SELECT {SOFTWARE_COLS} FROM software WHERE slug=$1 OR id=$1")).bind(&a).fetch_optional(&state.pool).await.map_err(db_err)?;
    let fb = sqlx::query(&format!("SELECT {SOFTWARE_COLS} FROM software WHERE slug=$1 OR id=$1")).bind(&b).fetch_optional(&state.pool).await.map_err(db_err)?;
    let (Some(fa), Some(fb)) = (fa, fb) else { return Err(AppError::new(StatusCode::NOT_FOUND, "not_found", "one or both software slugs not found")); };
    let ida: String = fa.get("id"); let idb: String = fb.get("id");
    if ida == idb { return Err(AppError::bad("same_item", "choose two different software items")); }
    let total = active_installations(&state.pool).await;
    let da: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(devices),0) FROM usage_daily WHERE software_id=$1 AND devices >= $2").bind(&ida).bind(state.k_min).fetch_one(&state.pool).await.unwrap_or(0);
    let dbv: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(devices),0) FROM usage_daily WHERE software_id=$1 AND devices >= $2").bind(&idb).bind(state.k_min).fetch_one(&state.pool).await.unwrap_or(0);
    let pair = sqlx::query("SELECT observed, expected, support, lift, ci_low FROM stack_cooccurrence WHERE context='global' AND ((a=$1 AND b=$2) OR (a=$2 AND b=$1)) LIMIT 1")
        .bind(&ida).bind(&idb).fetch_optional(&state.pool).await.map_err(db_err)?;
    let rels = sqlx::query("SELECT from_id,to_id,kind,weight FROM software_relation WHERE (from_id=$1 AND to_id=$2) OR (from_id=$2 AND to_id=$1) ORDER BY kind")
        .bind(&ida).bind(&idb).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut peer_scores: HashMap<String, (f64, f64)> = HashMap::new();
    for (focus, slot) in [(&ida, 0usize), (&idb, 1usize)] {
        let rows = sqlx::query("SELECT CASE WHEN a=$1 THEN b ELSE a END AS peer, ci_low FROM stack_cooccurrence WHERE context='global' AND (a=$1 OR b=$1)").bind(focus).fetch_all(&state.pool).await.map_err(db_err)?;
        for r in rows {
            let peer: String = r.get(0);
            if peer == ida || peer == idb { continue; }
            let ci: f64 = r.get(1);
            let entry = peer_scores.entry(peer).or_insert((0.0, 0.0));
            if slot == 0 { entry.0 = ci; } else { entry.1 = ci; }
        }
    }
    let mut shared_vec: Vec<(String, f64, f64)> = peer_scores.into_iter().filter(|(_, (a, b))| *a > 0.0 && *b > 0.0).map(|(k, (a, b))| (k, a, b)).collect();
    shared_vec.sort_by(|x, y| (y.1 + y.2).partial_cmp(&(x.1 + x.2)).unwrap_or(std::cmp::Ordering::Equal));
    shared_vec.truncate(10);
    let shared: Vec<Value> = shared_vec.into_iter().map(|(id, la, lb)| json!({"id": id, "ci_low_with_a": la, "ci_low_with_b": lb})).collect();
    let pair_json = pair.as_ref().map(|r| json!({"observed": r.get::<i64,_>(0), "expected": r.get::<f64,_>(1), "support": r.get::<i64,_>(2), "lift": r.get::<f64,_>(3), "ci_low": r.get::<f64,_>(4)}));
    let out = json!({
        "a": software_json(&fa), "b": software_json(&fb),
        "adoption": {
            "a": {"devices": da, "share": if total > 0 { da as f64 / total as f64 } else { 0.0 }, "support": da},
            "b": {"devices": dbv, "share": if total > 0 { dbv as f64 / total as f64 } else { 0.0 }, "support": dbv},
            "active_installations": total, "k_min": state.k_min,
            "suppressed": total < state.k_min
        },
        "cooccurrence": pair_json,
        "lift_relative": {
            "a_given_b_context": if da > 0 { pair.as_ref().map(|r| r.get::<f64,_>(3)).unwrap_or(0.0) } else { 0.0 },
            "note": "pairwise lift describes co-adoption, not a preference vote"
        },
        "relations": rels.iter().map(|r| json!({"from": r.get::<String,_>(0), "to": r.get::<String,_>(1), "kind": r.get::<String,_>(2), "weight": r.get::<f64,_>(3)})).collect::<Vec<_>>(),
        "shared_peers": shared,
        "caveats": ["sample sizes below k are suppressed", "co-adoption is not causation", "pairwise votes are shown separately only when explicit votes exist"]
    });
    json_etag(&headers, &out, StatusCode::OK)
}

pub async fn get_export(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> AppResult<Response> {
    let format = q.get("format").map(|s| s.as_str()).unwrap_or("json");
    if format == "csv" {
        let rows = sqlx::query(
            "SELECT u.day, u.software_id, s.name, u.devices, u.runs_bucket_sum, u.focus_bucket_sum, u.stack_count
             FROM usage_daily u JOIN software s ON s.id=u.software_id WHERE u.devices >= $1 ORDER BY u.day, u.software_id"
        ).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?;
        let mut csv = String::from("day,software_id,name,devices,runs_bucket_sum,focus_bucket_sum,stack_count\n");
        for r in rows {
            let name = r.get::<String,_>(2).replace('"', "\"\"");
            csv.push_str(&format!("{},{},\"{}\",{},{},{},{}\n", r.get::<String,_>(0), r.get::<String,_>(1), name, r.get::<i64,_>(3), r.get::<i64,_>(4), r.get::<i64,_>(5), r.get::<i64,_>(6)));
        }
        return Response::builder().status(StatusCode::OK).header(CONTENT_TYPE, "text/csv; charset=utf-8")
            .header(CONTENT_DISPOSITION, "attachment; filename=recce-aggregates.csv").body(Body::from(csv)).map_err(|e| AppError::internal(e.to_string()));
    }
    let sw = software_count(&state.pool).await;
    let usage: Vec<Value> = sqlx::query(
        "SELECT day, software_id, devices, runs_bucket_sum, focus_bucket_sum, stack_count FROM usage_daily WHERE devices >= $1 ORDER BY day, software_id LIMIT 5000"
    ).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({
        "day": r.get::<String,_>(0), "software_id": r.get::<String,_>(1), "devices": r.get::<i64,_>(2),
        "runs_bucket_sum": r.get::<i64,_>(3), "focus_bucket_sum": r.get::<i64,_>(4), "stack_count": r.get::<i64,_>(5)
    })).collect();
    let lift: Vec<Value> = sqlx::query("SELECT context,candidate,observed,expected,support,lift,ci_low,algorithm,window_days,outcome_weight,outcome_lift FROM lift_edges ORDER BY context,window_days,ci_low DESC LIMIT 5000")
        .fetch_all(&state.pool).await.map_err(db_err)?.iter().map(|r| json!({
            "context": r.get::<String,_>(0), "candidate": r.get::<String,_>(1), "observed": r.get::<i64,_>(2), "expected": r.get::<f64,_>(3),
            "support": r.get::<i64,_>(4), "lift": r.get::<f64,_>(5), "ci_low": r.get::<f64,_>(6), "algorithm": r.get::<String,_>(7)
        })).collect();
    let out = json!({"export_version": 1, "generated_at": chrono::Utc::now().to_rfc3339(), "software_count": sw,
        "k_min": state.k_min, "note": "aggregate export; no installation IDs, raw events, timestamps finer than day, or user identifiers",
        "usage_daily": usage, "lift_edges": lift});
    let body = serde_json::to_string_pretty(&out).map_err(|e| AppError::internal(e.to_string()))?;
    Response::builder().status(StatusCode::OK).header(CONTENT_TYPE, "application/json").body(Body::from(body)).map_err(|e| AppError::internal(e.to_string()))
}

#[derive(Deserialize)]
pub struct BlocklistPayload { #[serde(default)] pub patterns: Vec<String>, #[serde(default)] pub packages: Vec<String>, #[serde(default)] pub yaml: Option<String> }

pub async fn admin_stats(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    let installs = active_installations(&state.pool).await;
    let snapshots: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM snapshots").fetch_one(&state.pool).await.unwrap_or(0);
    let tools: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM software").fetch_one(&state.pool).await.unwrap_or(0);
    let lift: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lift_edges").fetch_one(&state.pool).await.unwrap_or(0);
    let pairs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stack_cooccurrence").fetch_one(&state.pool).await.unwrap_or(0);
    let blocked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pkgstats_blocklist").fetch_one(&state.pool).await.unwrap_or(0);
    Ok(Json(json!({"active_installations": installs, "snapshots": snapshots, "software": tools, "lift_edges": lift, "cooccurrence_pairs": pairs, "blocklist_patterns": blocked, "k_min": state.k_min, "catalog_version": catalog_version(&state.pool).await})))
}

pub async fn admin_rebuild(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    rebuild_aggregates(&state.pool).await.map_err(db_err)?;
    let _ = record_audit(&state.pool, "admin", "rebuild", json!({})).await;
    Ok(Json(json!({"status": "rebuilt", "algorithm": "site-lift-v1", "k_min": state.k_min})))
}

pub async fn admin_seed_demo(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    let seeded = seed_demo_if_empty(&state.pool).await.map_err(db_err)?;
    let _ = record_audit(&state.pool, "admin", "seed_demo", json!({"seeded": seeded})).await;
    Ok(Json(json!({"status": if seeded { "seeded" } else { "already_has_installations" }, "seeded": seeded})))
}

pub async fn admin_catalog_import(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<CatalogFile>, axum::extract::rejection::JsonRejection>) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    let Json(cat) = payload.map_err(|e| AppError::bad("invalid_json", e.body_text()))?;
    if cat.items.is_empty() { return Err(AppError::bad("empty_catalog", "catalog has no items")); }
    if cat.items.len() > 1000 { return Err(AppError::bad("too_many_items", "max 1000 catalog items per import")); }
    let n = apply_catalog(&state.pool, &cat, "admin").await.map_err(db_err)?;
    let _ = record_audit(&state.pool, "admin", "catalog_import", json!({"version": cat.version, "items": n})).await;
    Ok(Json(json!({"status": "imported", "items": n, "version": cat.version, "catalog_version": catalog_version(&state.pool).await})))
}

pub async fn admin_blocklist(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<BlocklistPayload>, axum::extract::rejection::JsonRejection>) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    let Json(p) = payload.map_err(|e| AppError::bad("invalid_json", e.body_text()))?;
    let mut patterns: Vec<String> = p.patterns.into_iter().chain(p.packages.into_iter()).collect();
    if let Some(yaml) = p.yaml {
        // Minimal pkgstats YAML compatibility: lines under `packages:` / `mirrors:`, list items or inline arrays.
        let mut in_packages = false;
        for line in yaml.lines() {
            let t = line.trim();
            if t.starts_with("packages:") { in_packages = true; continue; }
            if t.starts_with("mirrors:") { in_packages = false; continue; }
            if in_packages {
                let clean = t.trim_start_matches('-').trim().trim_matches('"').trim_matches('\'');
                if !clean.is_empty() && !clean.starts_with('#') { patterns.push(clean.to_string()); }
            }
        }
    }
    patterns.retain(|s| !s.trim().is_empty() && s.len() <= 128);
    patterns.sort(); patterns.dedup();
    for pat in &patterns {
        sqlx::query("INSERT INTO pkgstats_blocklist(pattern) VALUES($1) ON CONFLICT(pattern) DO NOTHING").bind(pat).execute(&state.pool).await.map_err(db_err)?;
    }
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pkgstats_blocklist").fetch_one(&state.pool).await.unwrap_or(0);
    let _ = record_audit(&state.pool, "admin", "blocklist_updated", json!({"added": patterns, "total": total})).await;
    Ok(Json(json!({"status": "updated", "added": patterns.len(), "total": total})))
}

pub async fn admin_audit(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    state.require_admin(&headers)?;
    let rows = sqlx::query("SELECT id, ts::text, actor, action, detail_json FROM audit_log ORDER BY id DESC LIMIT 100").fetch_all(&state.pool).await.map_err(db_err)?;
    let items: Vec<Value> = rows.iter().map(|r| json!({"id": r.get::<i64,_>(0), "ts": r.get::<String,_>(1), "actor": r.get::<String,_>(2), "action": r.get::<String,_>(3), "detail": r.try_get::<Value,_>(4).unwrap_or_else(|_| json!({}))})).collect();
    Ok(Json(json!({"items": items})))
}

pub async fn get_status(State(state): State<AppState>) -> Json<Value> {
    let today_str = today();
    let cov = sqlx::query("SELECT source, day, installations FROM source_coverage WHERE day >= $1 ORDER BY day DESC, source LIMIT 30").bind(day_offset(7)).fetch_all(&state.pool).await.unwrap_or_default();
    let coverage: Vec<Value> = cov.iter().map(|r| json!({"source": r.get::<String,_>(0), "day": r.get::<String,_>(1), "installations": r.get::<i64,_>(2)})).collect();
    Json(json!({"status": "ok", "today": today_str, "k_min": state.k_min, "model": "site-lift-v1", "catalog_version": catalog_version(&state.pool).await,
        "active_installations": active_installations(&state.pool).await, "source_coverage": coverage,
        "retention": {"raw_snapshots_days": 180, "aggregates": "indefinite"}, "cloud_required": false}))
}
