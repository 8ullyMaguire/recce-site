//! Lightweight, non-editorial collaborative catalog suggestions.
//!
//! No admin curation: objective metadata with verifiable provenance is applied
//! automatically; subjective edits require a small public quorum of distinct
//! pseudonymous contributor keys. Every action is logged in audit_log.

use crate::ingest::valid_id;
use crate::state::{AppError, AppResult, AppState};
use crate::util::{esc, sha256_hex};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;

pub const QUORUM: i64 = 3;
const FIELDS: [&str; 6] = ["summary", "homepage", "category", "tag", "package", "relation"];
const TRUSTED_HOSTS: [&str; 17] = [
    "github.com", "gitlab.com", "codeberg.org", "archlinux.org", "crates.io",
    "pypi.org", "flathub.org", "nixos.org", "gnu.org", "kde.org", "gnome.org",
    "mozilla.org", "sourceforge.net", "freedesktop.org", "debian.org",
    "fedoraproject.org", "python.org",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionPayload {
    pub software_id: String,
    pub field: String,
    pub value: String,
    pub source_url: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub contributor_key: String,
}

#[derive(Debug, Deserialize)]
pub struct SuggestionForm {
    pub software_id: String,
    pub field: String,
    pub value: String,
    pub source_url: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub contributor_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndorsePayload {
    pub contributor_key: String,
}

pub fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() || authority.contains('@') || authority.contains(' ') { return None; }
    let host = authority.split(':').next()?.to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') { return None; }
    Some(host.trim_start_matches("www.").to_string())
}

fn host_is_trusted(host: &str) -> bool {
    TRUSTED_HOSTS.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn same_host(a: &str, b: &str) -> bool {
    host_of(a).zip(host_of(b)).map(|(x, y)| x == y).unwrap_or(false)
}

fn valid_value(field: &str, value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.len() > 500 || v.contains('\n') || v.contains('\r') { return false; }
    match field {
        "homepage" => host_of(v).is_some() && v.len() <= 300,
        "package" => v.len() <= 120 && valid_id(v),
        "relation" => valid_id(v),
        "tag" | "category" => v.len() <= 60 && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | '.')),
        "summary" => v.chars().count() >= 8 && v.chars().count() <= 300,
        _ => false,
    }
}

fn contributor_hash(key: &str) -> Option<String> {
    let k = key.trim();
    if k.is_empty() { return None; }
    if k.len() < 6 || k.len() > 128 || !k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' )) { return None; }
    Some(sha256_hex(format!("recce-contributor-v1:{k}").as_bytes()))
}

fn auto_accept(field: &str, value: &str, source_url: &str, current_homepage: &str) -> bool {
    let Some(host) = host_of(source_url) else { return false; };
    match field {
        "homepage" => same_host(value, source_url),
        "package" => host_is_trusted(&host),
        "summary" => !current_homepage.is_empty() && same_host(current_homepage, source_url),
        _ => false,
    }
}

fn validate(p: &SuggestionPayload) -> Result<(), AppError> {
    if !FIELDS.contains(&p.field.as_str()) {
        return Err(AppError::bad("invalid_field", "field must be one of summary, homepage, category, tag, package, relation"));
    }
    if !valid_id(&p.software_id) { return Err(AppError::bad("invalid_software", "invalid software id")); }
    if !valid_value(&p.field, &p.value) { return Err(AppError::bad("invalid_value", "value is invalid for this field")); }
    if host_of(&p.source_url).is_none() { return Err(AppError::bad("invalid_source", "source_url must be an https:// URL with a host")); }
    if p.reason.len() > 500 || p.source_url.len() > 500 { return Err(AppError::bad("too_long", "reason/source too long")); }
    Ok(())
}

async fn apply_accepted(pool: &PgPool, software_id: &str, field: &str, value: &str, suggestion_id: i64) -> Result<(), AppError> {
    let value = value.trim();
    let affected = match field {
        "summary" => sqlx::query("UPDATE software SET summary=$1 WHERE id=$2").bind(value).bind(software_id).execute(pool).await.map_err(crate::state::db_err)?.rows_affected(),
        "homepage" => sqlx::query("UPDATE software SET homepage=$1 WHERE id=$2").bind(value).bind(software_id).execute(pool).await.map_err(crate::state::db_err)?.rows_affected(),
        "package" => sqlx::query("UPDATE software SET package=$1 WHERE id=$2").bind(value).bind(software_id).execute(pool).await.map_err(crate::state::db_err)?.rows_affected(),
        "tag" => sqlx::query("UPDATE software SET tags = CASE WHEN tags @> jsonb_build_array($1::text) THEN tags ELSE tags || jsonb_build_array($1::text) END WHERE id=$2").bind(value).bind(software_id).execute(pool).await.map_err(crate::state::db_err)?.rows_affected(),
        "category" => sqlx::query("UPDATE software SET categories = CASE WHEN categories @> jsonb_build_array($1::text) THEN categories ELSE categories || jsonb_build_array($1::text) END WHERE id=$2").bind(value).bind(software_id).execute(pool).await.map_err(crate::state::db_err)?.rows_affected(),
        "relation" => {
            let target = sqlx::query_scalar::<_, String>("SELECT id FROM software WHERE id=$1").bind(value).fetch_optional(pool).await.map_err(crate::state::db_err)?;
            let Some(target) = target else { return Err(AppError::bad("unknown_relation_target", "relation target software id does not exist")); };
            if target == software_id { return Err(AppError::bad("self_relation", "relation cannot target itself")); }
            sqlx::query("INSERT INTO software_relation(from_id,to_id,kind,weight,provenance) VALUES($1,$2,'community',0.5,'community') ON CONFLICT(from_id,to_id,kind) DO UPDATE SET provenance='community'")
                .bind(software_id).bind(&target).execute(pool).await.map_err(crate::state::db_err)?.rows_affected()
        }
        _ => 0,
    };
    if affected == 0 && field != "relation" {
        return Err(AppError::new(StatusCode::NOT_FOUND, "unknown_software", "software id not found"));
    }
    crate::db::record_audit(pool, "community", "suggestion_applied", json!({"suggestion_id": suggestion_id, "software_id": software_id, "field": field, "value": value})).await.map_err(crate::state::db_err)?;
    Ok(())
}

pub async fn create_suggestion(pool: &PgPool, p: &SuggestionPayload) -> Result<Value, AppError> {
    validate(p)?;
    let row = sqlx::query(
        "SELECT homepage FROM software WHERE id=$1"
    ).bind(&p.software_id).fetch_optional(pool).await.map_err(crate::state::db_err)?;
    let Some(row) = row else { return Err(AppError::new(StatusCode::NOT_FOUND, "unknown_software", "software id not found")); };
    let homepage: String = row.get::<String, _>(0);
    let ckey_hash = contributor_hash(&p.contributor_key).unwrap_or_default();
    let auto = auto_accept(&p.field, &p.value, &p.source_url, &homepage);
    let status = if auto { "accepted" } else { "pending" };
    let provenance = if auto { "auto-verified" } else { "community-pending" };
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO catalog_suggestion(software_id,field,value,source_url,reason,contributor_hash,status,provenance,decided_at)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,CASE WHEN $7='accepted' THEN now() ELSE NULL END) RETURNING id"
    ).bind(&p.software_id).bind(&p.field).bind(p.value.trim()).bind(p.source_url.trim()).bind(p.reason.trim())
     .bind(&ckey_hash).bind(status).bind(provenance).fetch_one(pool).await.map_err(crate::state::db_err)?;
    if auto {
        if let Err(e) = apply_accepted(pool, &p.software_id, &p.field, &p.value, id).await {
            sqlx::query("UPDATE catalog_suggestion SET status='pending', provenance='community-pending', decided_at=NULL, public_note=$1 WHERE id=$2")
                .bind(e.detail.clone()).bind(id).execute(pool).await.ok();
            return Err(e);
        }
    }
    crate::db::record_audit(pool, "community", "suggestion_created", json!({"suggestion_id": id, "software_id": p.software_id, "field": p.field, "status": status, "auto": auto})).await.map_err(crate::state::db_err)?;
    Ok(json!({"id": id, "status": status, "applied": auto, "provenance": provenance, "quorum": QUORUM}))
}

pub async fn post_suggestion(State(state): State<AppState>, headers: HeaderMap, payload: Result<Json<SuggestionPayload>, axum::extract::rejection::JsonRejection>) -> AppResult<(StatusCode, Json<Value>)> {
    state.check_rate(&headers)?;
    let Json(p) = payload.map_err(|e| AppError::bad("invalid_json", e.body_text()))?;
    let out = create_suggestion(&state.pool, &p).await?;
    let status = if out.get("applied").and_then(|v| v.as_bool()).unwrap_or(false) { StatusCode::CREATED } else { StatusCode::ACCEPTED };
    Ok((status, Json(out)))
}

pub async fn post_suggestion_form(State(state): State<AppState>, headers: HeaderMap, Form(f): Form<SuggestionForm>) -> AppResult<Response> {
    state.check_rate(&headers)?;
    let p = SuggestionPayload { software_id: f.software_id, field: f.field, value: f.value, source_url: f.source_url, reason: f.reason, contributor_key: f.contributor_key };
    create_suggestion(&state.pool, &p).await?;
    Ok(Redirect::to("/suggestions").into_response())
}

pub async fn get_suggestions(State(state): State<AppState>, q: Query<HashMap<String, String>>) -> AppResult<Json<Value>> {
    let limit = q.get("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT id,software_id,field,value,source_url,reason,status,provenance,endorsement_count,public_note,created_at::text,decided_at::text
         FROM catalog_suggestion
         WHERE ($1::text IS NULL OR software_id=$1) AND ($2::text IS NULL OR status=$2)
         ORDER BY created_at DESC, id DESC LIMIT $3"
    ).bind(q.get("software_id")).bind(q.get("status")).bind(limit).fetch_all(&state.pool).await.map_err(crate::state::db_err)?;
    let items: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.get::<i64,_>(0), "software_id": r.get::<String,_>(1), "field": r.get::<String,_>(2),
        "value": r.get::<String,_>(3), "source_url": r.get::<String,_>(4), "reason": r.get::<String,_>(5),
        "status": r.get::<String,_>(6), "provenance": r.get::<String,_>(7), "endorsements": r.get::<i32,_>(8),
        "public_note": r.get::<String,_>(9), "created_at": r.get::<String,_>(10), "decided_at": r.get::<Option<String>,_>(11)
    })).collect();
    Ok(Json(json!({"quorum": QUORUM, "items": items})))
}

pub async fn endorse_suggestion(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>, payload: Result<Json<EndorsePayload>, axum::extract::rejection::JsonRejection>) -> AppResult<Json<Value>> {
    state.check_rate(&headers)?;
    let Json(p) = payload.map_err(|e| AppError::bad("invalid_json", e.body_text()))?;
    let hash = contributor_hash(&p.contributor_key).ok_or_else(|| AppError::bad("invalid_contributor_key", "contributor_key must be 6-128 [A-Za-z0-9_.-] chars"))?;
    let row = sqlx::query("SELECT software_id,field,value,status FROM catalog_suggestion WHERE id=$1")
        .bind(id).fetch_optional(&state.pool).await.map_err(crate::state::db_err)?;
    let Some(row) = row else { return Err(AppError::new(StatusCode::NOT_FOUND, "unknown_suggestion", "suggestion not found")); };
    let status: String = row.get::<String,_>(3);
    if status != "pending" {
        return Ok(Json(json!({"id": id, "status": status, "accepted": status == "accepted"})));
    }
    sqlx::query("INSERT INTO catalog_suggestion_endorsement(suggestion_id,contributor_hash) VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(id).bind(&hash).execute(&state.pool).await.map_err(crate::state::db_err)?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM catalog_suggestion_endorsement WHERE suggestion_id=$1")
        .bind(id).fetch_one(&state.pool).await.map_err(crate::state::db_err)?;
    sqlx::query("UPDATE catalog_suggestion SET endorsement_count=$1 WHERE id=$2").bind(count as i32).bind(id)
        .execute(&state.pool).await.map_err(crate::state::db_err)?;
    let mut accepted = false;
    if count >= QUORUM {
        let software_id: String = row.get::<String,_>(0);
        let field: String = row.get::<String,_>(1);
        let value: String = row.get::<String,_>(2);
        match apply_accepted(&state.pool, &software_id, &field, &value, id).await {
            Ok(()) => {
                sqlx::query("UPDATE catalog_suggestion SET status='accepted', provenance='community-quorum', decided_at=now(), public_note=$1 WHERE id=$2")
                    .bind(format!("accepted by {count} distinct community endorsers")).bind(id).execute(&state.pool).await.map_err(crate::state::db_err)?;
                accepted = true;
            }
            Err(e) => {
                sqlx::query("UPDATE catalog_suggestion SET public_note=$1 WHERE id=$2").bind(e.detail.clone()).bind(id).execute(&state.pool).await.ok();
                return Err(e);
            }
        }
    }
    crate::db::record_audit(&state.pool, "community", "suggestion_endorsed", json!({"suggestion_id": id, "endorsements": count, "accepted": accepted})).await.map_err(crate::state::db_err)?;
    Ok(Json(json!({"id": id, "endorsements": count, "quorum": QUORUM, "accepted": accepted, "status": if accepted {"accepted"} else {"pending"}})))
}

pub async fn suggestions_page(State(state): State<AppState>) -> AppResult<Html<String>> {
    let rows = sqlx::query(
        "SELECT id,software_id,field,value,source_url,reason,status,provenance,endorsement_count,created_at::text
         FROM catalog_suggestion ORDER BY created_at DESC, id DESC LIMIT 100"
    ).fetch_all(&state.pool).await.map_err(crate::state::db_err)?;
    let mut table = String::new();
    for r in rows {
        let status: String = r.get(6);
        let prov: String = r.get(7);
        table.push_str(&format!(
            "<tr><td>{}<br><span class=\"small muted\">{}</span></td><td><a href=\"/software/{}\">{}</a></td><td><code>{}</code></td><td class=\"small\">{}</td><td><span class=\"pill\">{}</span><br><span class=\"small muted\">{}</span></td><td>{}</td></tr>",
            r.get::<i64,_>(0), esc(&r.get::<String,_>(9)),
            esc(&r.get::<String,_>(1)), esc(&r.get::<String,_>(1)),
            esc(&r.get::<String,_>(3)),
            esc(&r.get::<String,_>(4)),
            esc(&status), esc(&prov), esc(&r.get::<String,_>(5))
        ));
    }
    if table.is_empty() { table = "<tr><td colspan=\"6\">No suggestions yet. Objective fixes with a verifiable source apply automatically; subjective changes wait for community endorsements.</td></tr>".into(); }
    let body = format!(r#"<h1>Collaborative catalog suggestions</h1>
<p class="notice">There is no editorial admin curation. Metadata is automated from package registries and usage evidence. Public suggestions are append-only, source-backed and transparent: objective facts with verifiable provenance apply immediately; subjective edits (tags, categories, relations, summaries without matching provenance) require {quorum} distinct contributor endorsements.</p>
<div class="card"><h2>Suggest a correction or addition</h2>
<form method="post" action="/suggestions">
<p><label>Software id<br><input name="software_id" required placeholder="ripgrep" pattern="[A-Za-z0-9_.:@+\-]+"></label></p>
<p><label>Field<br><select name="field"><option value="homepage">homepage</option><option value="package">package</option><option value="summary">summary</option><option value="tag">tag</option><option value="category">category</option><option value="relation">relation (target software id)</option></select></label></p>
<p><label>Value<br><input name="value" required maxlength="500" style="width:100%"></label></p>
<p><label>Source URL (https)<br><input name="source_url" required type="url" placeholder="https://..." style="width:100%"></label></p>
<p><label>Reason / context<br><input name="reason" maxlength="500" style="width:100%"></label></p>
<p><label>Public pseudonym (optional, 6+ chars; only a domain-separated one-way hash is stored)<br><input name="contributor_key" maxlength="128" placeholder="e.g. quiet-otter-42"></label></p>
<p><button type="submit">Submit suggestion</button></p>
</form>
<p class="small muted">No account or email required. Endorse pending suggestions via <code>POST /v1/suggestions/:id/endorse</code> with a pseudonym; {quorum} distinct endorsers accept subjective changes. Sources are public; never include personal data.</p></div>
<h2>Public suggestion history</h2>
<table><thead><tr><th>ID / created</th><th>Software</th><th>Value</th><th>Source</th><th>Status</th><th>Reason</th></tr></thead><tbody>{table}</tbody></table>
<p class="small muted">API: <code>GET /v1/suggestions</code>, <code>POST /v1/suggestions</code>, <code>POST /v1/suggestions/:id/endorse</code>. No admin editorial override exists; operational admin routes are limited to rebuilds, backups, abuse blocklists and deployment.</p>"#, quorum = QUORUM, table = table);
    Ok(Html(crate::pages::page("Suggestions — recce", "suggestions", "Source-backed, non-editorial collaborative catalog suggestions.", &body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_parsed_strictly() {
        assert_eq!(host_of("https://www.GitHub.com/BurntSushi/ripgrep").as_deref(), Some("github.com"));
        assert_eq!(host_of("http://github.com/x"), None);
        assert_eq!(host_of("https://user@github.com/x"), None);
        assert_eq!(host_of("https://example.com:8443/x").as_deref(), Some("example.com"));
    }

    #[test]
    fn objective_autoverify_rules() {
        assert!(auto_accept("homepage", "https://github.com/a/b", "https://github.com/a/b", ""));
        assert!(!auto_accept("homepage", "https://evil.example/x", "https://github.com/a/b", ""));
        assert!(auto_accept("package", "ripgrep", "https://archlinux.org/packages/extra/x86_64/ripgrep/", ""));
        assert!(!auto_accept("package", "ripgrep", "https://random.example/pkg", ""));
        assert!(!auto_accept("tag", "search", "https://github.com/a/b", ""));
        assert!(auto_accept("summary", "Fast line-oriented search tool", "https://github.com/BurntSushi/ripgrep", "https://github.com/BurntSushi/ripgrep"));
    }

    #[test]
    fn validation_rejects_bad_fields_and_values() {
        let mut p = SuggestionPayload { software_id: "ripgrep".into(), field: "homepage".into(), value: "https://github.com/BurntSushi/ripgrep".into(), source_url: "https://github.com/BurntSushi/ripgrep".into(), reason: String::new(), contributor_key: String::new() };
        assert!(validate(&p).is_ok());
        p.field = "admin".into(); assert!(validate(&p).is_err());
        p.field = "tag".into(); p.value = "bad\ntag".into(); assert!(validate(&p).is_err());
        p.value = "search".into(); p.source_url = "http://example.com".into(); assert!(validate(&p).is_err());
    }
}
