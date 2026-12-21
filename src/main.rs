mod api;
mod curation;
mod db;
mod ingest;
mod lift;
mod models;
mod pages;
mod state;
mod util;

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use state::AppState;

async fn stylesheet() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=3600")], include_str!("../assets/style.css"))
}

async fn robots() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "User-agent: *\nAllow: /\nDisallow: /admin\n")
}

async fn openapi_spec() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=300")], include_str!("../assets/openapi.json"))
}

async fn favicon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#0c1117"/><path d="M16 42V22h10a8 8 0 0 1 0 16h-6v4zm6-10h4a2 2 0 0 0 0-4h-4zm14-10h10v6h-6v2h5v6h-5v8h-6z" fill="#63d2b4"/></svg>"##)
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], "<!doctype html><html><head><title>Not found — recce</title><link rel=\"stylesheet\" href=\"/static/style.css\"></head><body><main><h1>404</h1><p>Not found. <a href=\"/\">Back to overview</a></p></main></body></html>").into_response()
}

fn app(state: AppState) -> Router {
    Router::new()
        .route("/", get(pages::home))
        .route("/software", get(pages::software_list))
        .route("/software/{slug}", get(pages::software_detail))
        .route("/stacks", get(pages::stacks))
        .route("/stacks/{slug}", get(pages::stack_detail))
        .route("/tasks/{slug}", get(pages::task_detail))
        .route("/compare", get(pages::compare))
        .route("/trends", get(pages::trends))
        .route("/sources", get(pages::sources))
        .route("/api", get(pages::api_docs))
        .route("/about", get(pages::about))
        .route("/privacy", get(pages::privacy))
        .route("/status", get(pages::status_page))
        .route("/suggestions", get(curation::suggestions_page).post(curation::post_suggestion_form))
        .route("/admin", get(pages::admin_page))
        .route("/static/style.css", get(stylesheet))
        .route("/robots.txt", get(robots))
        .route("/openapi.json", get(openapi_spec))
        .route("/favicon.svg", get(favicon))
        .route("/v1/health", get(api::get_health))
        .route("/v1/status", get(api::get_status))
        .route("/v1/software", get(api::get_software_list))
        .route("/v1/software/{slug}", get(api::get_software_detail))
        .route("/v1/stacks", get(api::get_stacks))
        .route("/v1/stacks/{slug}", get(api::get_stack_detail))
        .route("/v1/tasks/{slug}", get(api::get_task_detail))
        .route("/v1/lift", get(api::get_lift))
        .route("/v1/trends", get(api::get_trends))
        .route("/v1/compare", get(api::get_compare))
        .route("/v1/catalog", get(api::get_catalog))
        .route("/v1/export", get(api::get_export))
        .route("/v1/snapshots", post(ingest::post_snapshot))
        .route("/v1/pkgstats", post(ingest::post_pkgstats))
        .route("/v1/feedback", post(ingest::post_feedback))
        .route("/v1/installations/{id}", delete(ingest::delete_installation_handler))
        .route("/v1/forget", post(ingest::post_forget))
        .route("/v1/suggestions", get(curation::get_suggestions).post(curation::post_suggestion))
        .route("/v1/suggestions/{id}/endorse", post(curation::endorse_suggestion))
        .route("/admin/rebuild", post(api::admin_rebuild))
        .route("/admin/seed-demo", post(api::admin_seed_demo))
        .route("/admin/catalog/import", post(api::admin_catalog_import))
        .route("/admin/blocklist", post(api::admin_blocklist))
        .route("/admin/stats", get(api::admin_stats))
        .route("/admin/audit", get(api::admin_audit))
        .fallback(not_found)
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres:///recce?host=/var/run/postgresql".into());
    let pool = sqlx::postgres::PgPoolOptions::new().max_connections(10).connect(&db_url).await?;
    db::migrate(&pool).await?;
    db::seed_catalog(&pool).await?;
    db::seed_contexts(&pool).await?;
    let state = AppState::new(pool.clone());
    if state.demo_seed {
        let seeded = lift::seed_demo_if_empty(&pool).await?;
        if seeded { eprintln!("recce-site: seeded synthetic demo population (RECCE_SEED_DEMO=0 disables)"); }
    }
    lift::rebuild_aggregates(&pool).await?;
    let addr = std::env::var("RECCE_SITE_ADDR").unwrap_or_else(|_| "127.0.0.1:8055".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("recce-site listening on http://{addr} (catalog {}, k_min {})", db::catalog_version(&pool).await, state.k_min);
    axum::serve(listener, app(state)).await?;
    Ok(())
}
