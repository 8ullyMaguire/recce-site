use crate::db::{blocklist_matches, ensure_observed_software, record_audit};
use crate::lift::rebuild_aggregates;
use crate::models::{FeedbackPayload, PkgstatsPayload, SnapshotPayload};
use crate::state::{db_err, AppError, AppResult, AppState};
use crate::util::{sha256_hex, today};
use axum::extract::{Path, State};
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde_json::{json, Value};
use sqlx::Row;

pub fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '@' | '+'))
}

pub fn json_body<T>(payload: Result<Json<T>, JsonRejection>) -> AppResult<T> {
    payload.map(|Json(v)| v).map_err(|e| AppError::bad("invalid_json", e.body_text()))
}

pub fn validate_snapshot(p: &SnapshotPayload) -> Result<(), String> {
    if p.protocol != 1 { return Err("unsupported protocol; expected 1".into()); }
    if p.install_id.len() < 8 || p.install_id.len() > 64 || !p.install_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return Err("install_id must be 8-64 chars [A-Za-z0-9_-]".into());
    }
    if p.consent_version != 1 { return Err("consent_version must be 1".into()); }
    if p.tools.len() > 200 { return Err("too many tools (max 200)".into()); }
    if p.stack.len() > 200 { return Err("stack too long (max 200)".into()); }
    if let Some(w) = p.window_days { if !(1..=365).contains(&w) { return Err("window_days must be 1..=365".into()); } }
    let mut seen = std::collections::HashSet::new();
    for t in &p.tools {
        if !valid_id(&t.id) { return Err(format!("invalid tool id: {}", t.id)); }
        if !seen.insert(t.id.as_str()) { return Err(format!("duplicate tool id: {}", t.id)); }
        if !(0..=6).contains(&t.runs_bucket) || !(0..=6).contains(&t.focus_bucket) {
            return Err("buckets must be 0..=6".into());
        }
    }
    for s in &p.stack {
        if !valid_id(s) { return Err(format!("invalid stack tool id: {s}")); }
    }
    if let Some(s) = &p.snapshot_id {
        if !valid_id(s) { return Err("invalid snapshot_id".into()); }
    }
    Ok(())
}

pub async fn ingest_snapshot(state: &AppState, payload: &SnapshotPayload) -> AppResult<(StatusCode, Json<Value>)> {
    validate_snapshot(payload).map_err(|e| AppError::bad("invalid_snapshot", e))?;
    let day = today();
    let canonical = serde_json::to_string(payload).unwrap_or_default();
    let hash = sha256_hex(canonical.as_bytes());
    let snapshot_id = payload.snapshot_id.clone().unwrap_or_else(|| format!("auto-{}", &hash[..24]));
    let mut tx = state.pool.begin().await.map_err(db_err)?;
    sqlx::query(
        "INSERT INTO installations(id,consent_version,client_version,distro_family,session,last_seen)
         VALUES($1,$2,$3,$4,$5,now())
         ON CONFLICT(id) DO UPDATE SET last_seen=now(), consent_version=EXCLUDED.consent_version,
           client_version=COALESCE(EXCLUDED.client_version, installations.client_version),
           distro_family=COALESCE(EXCLUDED.distro_family, installations.distro_family),
           session=COALESCE(EXCLUDED.session, installations.session)"
    )
    .bind(&payload.install_id).bind(payload.consent_version as i32).bind(&payload.client_version)
    .bind(&payload.distro_family).bind(&payload.session).execute(&mut *tx).await.map_err(db_err)?;

    let existing = sqlx::query("SELECT snapshot_id FROM snapshots WHERE installation_id=$1 AND day=$2 AND source='recce' LIMIT 1")
        .bind(&payload.install_id).bind(&day).fetch_optional(&mut *tx).await.map_err(db_err)?;
    if let Some(row) = existing {
        let existing_id: String = row.get(0);
        tx.commit().await.map_err(db_err)?;
        let status = if existing_id == snapshot_id { "duplicate" } else { "duplicate_day" };
        return Ok((StatusCode::OK, Json(json!({
            "status": status, "snapshot_id": existing_id, "day": day,
            "note": "one recce snapshot per installation per day; existing snapshot retained"
        }))));
    }

    let snap_pk = format!("{}:{}-{}", payload.install_id, day, &hash[..12]);
    let coverage = json!({
        "tools": payload.tools.len(),
        "stack": payload.stack.len(),
        "window_days": payload.window_days,
        "source": "recce",
    });
    sqlx::query(
        "INSERT INTO snapshots(id,installation_id,snapshot_id,day,window_start,window_end,catalog_version,coverage_json,client_version,source)
         VALUES($1,$2,$3,$4,$5,$4,$6,$7,$8,'recce')"
    )
    .bind(&snap_pk).bind(&payload.install_id).bind(&snapshot_id).bind(&day)
    .bind(crate::util::day_offset(payload.window_days.unwrap_or(30) as i64))
    .bind(&payload.catalog_version).bind(&coverage).bind(&payload.client_version)
    .execute(&mut *tx).await.map_err(db_err)?;

    for t in &payload.tools {
        let sw = ensure_observed_software(&state.pool, &t.id, Some("recce")).await.map_err(db_err)?;
        sqlx::query("INSERT INTO snapshot_tools(snapshot_id,software_id,runs_bucket,focus_bucket,source) VALUES($1,$2,$3,$4,'recce') ON CONFLICT(snapshot_id,software_id) DO UPDATE SET runs_bucket=EXCLUDED.runs_bucket, focus_bucket=EXCLUDED.focus_bucket")
            .bind(&snap_pk).bind(&sw).bind(t.runs_bucket).bind(t.focus_bucket).execute(&mut *tx).await.map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    let _ = record_audit(&state.pool, &payload.install_id, "snapshot_ingested", json!({"day": day, "tools": payload.tools.len(), "snapshot_id": snapshot_id})).await;
    let _ = rebuild_aggregates(&state.pool).await;
    Ok((StatusCode::CREATED, Json(json!({
        "status": "accepted", "snapshot_id": snapshot_id, "day": day,
        "tools": payload.tools.len(), "idempotent": true, "privacy": "bucketed aggregate only"
    }))))
}

pub async fn ingest_feedback(state: &AppState, payload: &FeedbackPayload) -> AppResult<(StatusCode, Json<Value>)> {
    if payload.protocol != 1 { return Err(AppError::bad("unsupported_protocol", "expected protocol 1")); }
    if payload.install_id.len() < 8 || payload.install_id.len() > 64 { return Err(AppError::bad("invalid_install_id", "invalid install_id")); }
    if payload.events.len() > 500 { return Err(AppError::bad("too_many_events", "max 500 events per request")); }
    let day = today();
    let cohort = sha256_hex(payload.install_id.as_bytes());
    let cohort = &cohort[..16];
    let allowed = ["shown", "accepted", "installed", "kept", "dismissed"];
    let mut tx = state.pool.begin().await.map_err(db_err)?;
    for ev in &payload.events {
        if !valid_id(&ev.software_id) { return Err(AppError::bad("invalid_software_id", "invalid software id")); }
        if !allowed.contains(&ev.outcome.as_str()) { return Err(AppError::bad("invalid_outcome", "outcome must be shown|accepted|installed|kept|dismissed")); }
        if let Some(c) = &ev.context { if !valid_id(c) { return Err(AppError::bad("invalid_context", "invalid context")); } }
        let payload_json = json!({"context": ev.context, "position": ev.position, "algorithm_version": ev.algorithm_version});
        sqlx::query("INSERT INTO feedback_events(day,installation_hash,software_id,outcome,context,position,algorithm_version,payload_json) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(&day).bind(cohort).bind(&ev.software_id).bind(&ev.outcome).bind(&ev.context).bind(ev.position).bind(&ev.algorithm_version).bind(&payload_json)
            .execute(&mut *tx).await.map_err(db_err)?;
        let (imp, acc, dis, kept) = match ev.outcome.as_str() {
            "shown" => (1, 0, 0, 0),
            "accepted" | "installed" => (0, 1, 0, 0),
            "dismissed" => (0, 0, 1, 0),
            "kept" => (0, 0, 0, 1),
            _ => (0, 0, 0, 0),
        };
        sqlx::query(
            "INSERT INTO recommendation_events(day,software_id,cohort_hash,impressions,accepted,dismissed,kept)
             VALUES($1,$2,$3,$4,$5,$6,$7)
             ON CONFLICT(day,software_id,cohort_hash) DO UPDATE SET
               impressions=recommendation_events.impressions+EXCLUDED.impressions,
               accepted=recommendation_events.accepted+EXCLUDED.accepted,
               dismissed=recommendation_events.dismissed+EXCLUDED.dismissed,
               kept=recommendation_events.kept+EXCLUDED.kept"
        ).bind(&day).bind(&ev.software_id).bind(cohort).bind(imp).bind(acc).bind(dis).bind(kept).execute(&mut *tx).await.map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    Ok((StatusCode::ACCEPTED, Json(json!({"status": "accepted", "events": payload.events.len(), "day": day, "aggregate_only": true}))))
}

pub async fn ingest_pkgstats(state: &AppState, payload: &PkgstatsPayload) -> AppResult<(StatusCode, Json<Value>)> {
    if payload.packages.is_empty() { return Err(AppError::bad("empty_packages", "packages must not be empty")); }
    if payload.packages.len() > 5000 { return Err(AppError::bad("too_many_packages", "max 5000 packages")); }
    let mut names: Vec<String> = Vec::new();
    for p in &payload.packages {
        let name = match p {
            Value::String(s) => s.clone(),
            Value::Object(o) => o.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            _ => String::new(),
        };
        let name = name.trim().to_string();
        if name.is_empty() || name.len() > 128 { return Err(AppError::bad("invalid_package", "package entries must be strings or {name} objects")); }
        names.push(name);
    }
    let raw_id = payload.install_id.clone().unwrap_or_else(|| format!("pkgstats-{}", &sha256_hex(names.join("\n").as_bytes())[..24]));
    if raw_id.len() < 8 || raw_id.len() > 64 { return Err(AppError::bad("invalid_install_id", "invalid install_id")); }
    let day = today();
    let mut accepted = Vec::new();
    let mut blocked = Vec::new();
    for name in names {
        if blocklist_matches(&state.pool, &name).await { blocked.push(name); } else { accepted.push(name); }
    }
    let mut tx = state.pool.begin().await.map_err(db_err)?;
    sqlx::query("INSERT INTO installations(id,consent_version,client_version,distro_family,session,last_seen) VALUES($1,1,$2,NULL,'unknown',now()) ON CONFLICT(id) DO UPDATE SET last_seen=now()")
        .bind(&raw_id).bind(payload.version.as_deref().unwrap_or("pkgstats-cli")).execute(&mut *tx).await.map_err(db_err)?;
    let existed: Option<String> = sqlx::query_scalar("SELECT snapshot_id FROM snapshots WHERE installation_id=$1 AND day=$2 AND source='pkgstats' LIMIT 1")
        .bind(&raw_id).bind(&day).fetch_optional(&mut *tx).await.map_err(db_err)?;
    if existed.is_some() {
        tx.commit().await.map_err(db_err)?;
        return Ok((StatusCode::OK, Json(json!({"status": "duplicate_day", "source": "pkgstats", "inventory_only": true}))));
    }
    let snap_pk = format!("pkgstats:{raw_id}:{day}");
    sqlx::query("INSERT INTO snapshots(id,installation_id,snapshot_id,day,coverage_json,client_version,source) VALUES($1,$2,$3,$4,$5,$6,'pkgstats')")
        .bind(&snap_pk).bind(&raw_id).bind(format!("pkgstats-{day}")).bind(&day)
        .bind(json!({"source":"pkgstats","architecture":payload.architecture,"mirror":"ignored","inventory_only":true,"blocked":blocked.len()}))
        .bind(payload.version.as_deref().unwrap_or("pkgstats-cli")).execute(&mut *tx).await.map_err(db_err)?;
    for name in &accepted {
        let sw = ensure_observed_software(&state.pool, &format!("pkg:{name}"), Some("pkgstats")).await.map_err(db_err)?;
        let _ = sqlx::query("INSERT INTO software_alias(software_id,manager,package_name) VALUES($1,'pkgstats',$2) ON CONFLICT DO NOTHING")
            .bind(&sw).bind(name).execute(&state.pool).await;
        sqlx::query("INSERT INTO snapshot_tools(snapshot_id,software_id,runs_bucket,focus_bucket,manager,source) VALUES($1,$2,0,0,'pkgstats','pkgstats') ON CONFLICT(snapshot_id,software_id) DO NOTHING")
            .bind(&snap_pk).bind(&sw).execute(&mut *tx).await.map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    let _ = record_audit(&state.pool, "pkgstats", "pkgstats_ingested", json!({"day": day, "accepted": accepted.len(), "blocked": blocked.len(), "mirror_ignored": payload.mirror.is_some()})).await;
    Ok((StatusCode::CREATED, Json(json!({
        "status": "accepted", "source": "pkgstats", "inventory_only": true, "day": day,
        "accepted": accepted.len(), "blocked": blocked.len(), "mirror_ignored": payload.mirror.is_some(),
        "note": "pkgstats records are inventory-only and excluded from usage/lift evidence"
    }))))
}

pub async fn delete_installation(state: &AppState, id: &str) -> AppResult<Json<Value>> {
    if !valid_id(id) { return Err(AppError::bad("invalid_install_id", "invalid installation id")); }
    let mut tx = state.pool.begin().await.map_err(db_err)?;
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM installations WHERE id=$1").bind(id).fetch_one(&mut *tx).await.map_err(db_err)?;
    if exists == 0 {
        tx.commit().await.map_err(db_err)?;
        return Ok(Json(json!({"status": "not_found", "removed": false})));
    }
    sqlx::query("DELETE FROM installations WHERE id=$1").bind(id).execute(&mut *tx).await.map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let _ = record_audit(&state.pool, "api", "installation_deleted", json!({"installation_id": id})).await;
    let _ = rebuild_aggregates(&state.pool).await;
    Ok(Json(json!({"status": "deleted", "removed": true, "installation_id": id, "rebuilt": true})))
}

pub async fn post_feedback(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<FeedbackPayload>, JsonRejection>) -> AppResult<(StatusCode, Json<Value>)> {
    state.check_rate(&headers)?;
    let payload = json_body(payload)?;
    ingest_feedback(&state, &payload).await
}

pub async fn post_snapshot(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<SnapshotPayload>, JsonRejection>) -> AppResult<(StatusCode, Json<Value>)> {
    state.check_rate(&headers)?;
    let payload = json_body(payload)?;
    ingest_snapshot(&state, &payload).await
}

pub async fn post_pkgstats(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<PkgstatsPayload>, JsonRejection>) -> AppResult<(StatusCode, Json<Value>)> {
    state.check_rate(&headers)?;
    let payload = json_body(payload)?;
    ingest_pkgstats(&state, &payload).await
}

pub async fn delete_installation_handler(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> AppResult<Json<Value>> {
    state.check_rate(&headers)?;
    delete_installation(&state, &id).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetPayload { pub install_id: String }

pub async fn post_forget(State(state): State<AppState>, headers: HeaderMap, p: Result<Json<ForgetPayload>, axum::extract::rejection::JsonRejection>) -> AppResult<Json<Value>> {
    state.check_rate(&headers)?;
    let Json(p) = p.map_err(|e| AppError::bad("invalid_json", e.body_text()))?;
    delete_installation(&state, &p.install_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_payload() -> SnapshotPayload {
        serde_json::from_value(json!({
            "protocol":1,"install_id":"abcdef0123456789","consent_version":1,"catalog_version":"builtin-2026-12-21",
            "distro_family":"arch","session":"wayland","window_days":30,
            "tools":[{"id":"ripgrep","runs_bucket":3,"focus_bucket":2}],"stack":["ripgrep"]
        })).unwrap()
    }

    #[test]
    fn snapshot_validation_accepts_minimal_payload() {
        assert!(validate_snapshot(&valid_payload()).is_ok());
    }

    #[test]
    fn snapshot_rejects_unknown_fields_at_deserialize() {
        let v = json!({"protocol":1,"install_id":"abcdef0123456789","consent_version":1,"catalog_version":"x","tools":[],"raw_commands":["secret"]});
        assert!(serde_json::from_value::<SnapshotPayload>(v).is_err());
    }

    #[test]
    fn snapshot_validation_rejects_bad_buckets_and_duplicates() {
        let mut p = valid_payload();
        p.tools[0].runs_bucket = 99;
        assert!(validate_snapshot(&p).is_err());
        let mut p = valid_payload();
        p.tools.push(p.tools[0].clone());
        assert!(validate_snapshot(&p).is_err());
    }
}
