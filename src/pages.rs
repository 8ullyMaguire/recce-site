use crate::api::{active_installations, lift_edges_for, wilson};
use crate::db::catalog_version;
use crate::state::{db_err, AppError, AppResult, AppState};
use crate::util::{bar, day_offset, esc, fmt2, pct, sparkline, today, urlenc};
use axum::extract::{Path, Query, State};
use axum::response::Html;
use leptos::prelude::*;
use serde_json::Value;
use sqlx::Row;
use std::collections::HashMap;

fn shell(title: &str, description: &str, body: &str) -> String {
    let doc = view! {
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <title>{title.to_owned()}</title>
                <meta name="description" content=description.to_owned()/>
                <link rel="stylesheet" href="/static/style.css"/>
            </head>
            <body inner_html=body.to_owned()></body>
        </html>
    };
    doc.to_html()
}

pub(crate) fn nav(active: &str) -> String {
    let items = [
        ("/", "Overview", "home"), ("/software", "Software", "software"), ("/stacks", "Stacks", "stacks"),
        ("/trends", "Trends", "trends"), ("/compare", "Compare", "compare"), ("/tasks/search-text", "Tasks", "tasks"),
        ("/sources", "Sources", "sources"), ("/suggestions", "Suggestions", "suggestions"), ("/api", "API", "api"), ("/privacy", "Privacy", "privacy"),
    ];
    let mut out = String::from("<header><nav class=\"nav\"><a class=\"brand\" href=\"/\">recce</a>");
    for (href, label, key) in items {
        out.push_str(&format!("<a href=\"{href}\"{}>{}</a>", if active == key { " class=\"active\"" } else { "" }, esc(label)));
    }
    out.push_str("</nav></header>");
    out
}

pub(crate) fn page(title: &str, active: &str, description: &str, main: &str) -> String {
    let body = format!(
        "{}<main>{}</main><footer>recce — local-first software usage observatory · lift, not popularity · k-anonymity k=20 · <a href=\"/api\">open API</a> · <a href=\"/privacy\">privacy</a> · no third-party analytics</footer>",
        nav(active), main
    );
    shell(title, description, &body)
}

fn row_sw(row: &sqlx::postgres::PgRow) -> (String, String, String, String, Value, Value, String, String, String, String) {
    (
        row.get::<String, _>("id"), row.get::<String, _>("slug"), row.get::<String, _>("name"), row.get::<String, _>("summary"),
        row.try_get::<Value, _>("categories").unwrap_or_else(|_| serde_json::json!([])),
        row.try_get::<Value, _>("tags").unwrap_or_else(|_| serde_json::json!([])),
        row.get::<String, _>("homepage"), row.get::<String, _>("install_hint"), row.get::<String, _>("fit_source"), row.get::<String, _>("package"),
    )
}

fn pills(v: &Value) -> String {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| format!("<span class=\"pill\">{}</span>", esc(s))).collect::<Vec<_>>().join("")).unwrap_or_default()
}

fn sw_name(pool: &sqlx::PgPool, id: &str) -> String {
    // Synchronous helper kept for templates; callers already have names where possible.
    let _ = (pool, id);
    id.to_string()
}

pub async fn home(State(state): State<AppState>) -> AppResult<Html<String>> {
    let total = active_installations(&state.pool).await;
    let sw = crate::db::software_count(&state.pool).await;
    let snaps: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM snapshots WHERE source='recce'").fetch_one(&state.pool).await.unwrap_or(0);
    let days: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT day) FROM snapshots WHERE source='recce'").fetch_one(&state.pool).await.unwrap_or(0);
    let since = day_offset(30);
    let rising_rows = sqlx::query(
        "SELECT l.context, l.candidate, COALESCE(s.name,l.candidate), l.observed, l.expected, l.support, l.lift, l.ci_low
         FROM lift_edges l LEFT JOIN software s ON s.id=l.candidate WHERE l.window_days=30 AND l.context <> 'all' AND l.support >= $1 ORDER BY (l.ci_low * l.outcome_weight) DESC, l.ci_low DESC, l.lift DESC LIMIT 10"
    ).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut rising = String::new();
    for r in rising_rows {
        let cand: String = r.get(1);
        let name: String = r.get(2);
        let ctx: String = r.get(0);
        rising.push_str(&format!(
            "<tr><td><a href=\"/software/{}\">{}</a></td><td><a href=\"/stacks/{}\">{}</a></td><td>{}</td><td>{}</td><td><span class=\"badge good\">{}×</span></td><td>{}</td><td>{}</td></tr>",
            urlenc(&cand), esc(&name), urlenc(&ctx), esc(&ctx), r.get::<i64, _>(3), fmt2(r.get::<f64, _>(4)), fmt2(r.get::<f64, _>(6)), fmt2(r.get::<f64, _>(7)), r.get::<i64, _>(5)
        ));
    }
    if rising.is_empty() { rising = "<tr><td colspan=\"7\">insufficient data at k=20 yet</td></tr>".into(); }
    let cat_rows = sqlx::query(
        "SELECT c.cat AS category, COUNT(*) AS tools FROM software s CROSS JOIN LATERAL jsonb_array_elements_text(s.categories) AS c(cat) GROUP BY c.cat ORDER BY tools DESC, c.cat LIMIT 14"
    ).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut cats = String::new();
    for r in cat_rows {
        let cat: String = r.get(0);
        cats.push_str(&format!("<a class=\"card\" href=\"/software?category={}\"><h3>{}</h3><div class=\"muted small\">{} catalog items</div></a>", urlenc(&cat), esc(&cat), r.get::<i64, _>(1)));
    }
    let cov = sqlx::query("SELECT source, MAX(day) AS day, SUM(installations)::bigint AS installs FROM source_coverage GROUP BY source ORDER BY source").fetch_all(&state.pool).await.map_err(db_err)?;
    let mut coverage = String::new();
    for r in cov {
        coverage.push_str(&format!("<span class=\"pill accent\">{}: {} install-days (last {})</span>", esc(&r.get::<String,_>(0)), r.get::<i64,_>(2), esc(&r.get::<String,_>(1))));
    }
    let body = format!(
        r#"<div class="hero"><div class="stat-label">public software usage observatory</div><h1>What tools people actually use — and what over-index with their stack</h1>
<p>Anonymous, bucketed snapshots from the local-first <code>recce</code> CLI. Recommendations rank by <strong>lift</strong> (observed adoptions divided by expected adoptions for a cohort), ordered by the lower confidence bound — never by raw popularity. Small cells are suppressed at k={k}.</p>
<div class="grid"><div><div class="stat">{total}</div><div class="stat-label">reporting installations</div></div><div><div class="stat">{sw}</div><div class="stat-label">catalog &amp; observed software</div></div><div><div class="stat">{snaps}</div><div class="stat-label">recce snapshots</div></div><div><div class="stat">{days}</div><div class="stat-label">days of data</div></div></div>
<div class="toolbar" style="margin-top:.8rem"><span class="pill">model site-lift-v1</span><span class="pill">protocol recce.protocol.v1</span><span class="pill accent">no tracking scripts</span><a class="pill" href="/api">JSON API</a><a class="pill" href="/sources">coverage &amp; blind spots</a></div></div>
<h2>Rising by lift</h2>
<p class="small muted">Each row is a context cohort: observed adoptions, expected adoptions if the cohort matched the population, lift, CI lower bound and support. A ubiquitous tool cannot win on raw count alone.</p>
<div style="overflow-x:auto"><table><thead><tr><th>candidate</th><th>context</th><th>observed</th><th>expected</th><th>lift</th><th>CI low</th><th>support n</th></tr></thead><tbody>{rising}</tbody></table></div>
<h2>Categories</h2><div class="grid">{cats}</div>
<h2>Sources &amp; privacy</h2><p>{coverage}</p>
<div class="notice">No raw commands, arguments, titles, paths, hostnames or precise timestamps are accepted. Counts are bucketed; cells below k={k} distinct installations are not published. There is no required account and no third-party analytics.</div>
<h2>Try the local CLI</h2>
<pre>cargo install --path ~/code/rust/recce    # or run the single binary
recce init --history
recce scan --packages --proc
recce recommend -n 10 --explain
recce cloud enable https://recce.polarisocial.xyz
recce cloud preview   # inspect exact payload before opting in
recce cloud push</pre>"#,
        total = total, sw = sw, snaps = snaps, days = days, k = state.k_min, rising = rising, cats = cats, coverage = coverage
    );
    Ok(Html(page("recce — software usage observatory", "home", "Anonymous software usage statistics and lift-based recommendations from the local-first recce CLI.", &body)))
}

pub async fn software_list(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> AppResult<Html<String>> {
    let query = q.get("q").cloned().unwrap_or_default();
    let category = q.get("category").cloned().unwrap_or_default();
    let rows = sqlx::query("SELECT id,slug,name,summary,description,categories,tags,homepage,kind,install_hint,fit_source,exec_name,package FROM software ORDER BY name").fetch_all(&state.pool).await.map_err(db_err)?;
    let ql = query.to_lowercase();
    let cl = category.to_lowercase();
    let mut body_rows = String::new();
    let mut count = 0;
    for r in rows {
        let (id, slug, name, summary, cats, tags, _home, hint, fit, _pkg) = row_sw(&r);
        let hay = format!("{} {} {} {}", id, name, summary, tags).to_lowercase();
        if !ql.is_empty() && !hay.contains(&ql) { continue; }
        if !cl.is_empty() && !cats.to_string().to_lowercase().contains(&cl) { continue; }
        count += 1;
        let usage: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(devices),0) FROM usage_daily WHERE software_id=$1 AND devices >= $2").bind(&id).bind(state.k_min).fetch_one(&state.pool).await.unwrap_or(0);
        body_rows.push_str(&format!(
            "<tr><td><a href=\"/software/{}\"><strong>{}</strong></a><div class=\"muted small\">{}</div></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            urlenc(&slug), esc(&name), esc(&summary), pills(&cats), if usage > 0 { format!("{usage} devices (k≥{})", state.k_min) } else { "suppressed / no usage cell".into() }, esc(&hint)
        ));
        let _ = (tags, fit);
    }
    if body_rows.is_empty() { body_rows = "<tr><td colspan=\"4\">no matching software</td></tr>".into(); }
    let body = format!(
        r#"<h1>Software catalog</h1><p>Curated catalog plus observed software, searchable by aliases, tags and categories. Default order is alphabetical; we do not sort the catalog by raw popularity.</p>
<form class="search" method="get" action="/software"><input name="q" placeholder="search name, alias, tag…" value="{q}"/><input name="category" placeholder="category" value="{cat}"/><button type="submit">Search</button><a class="pill" href="/v1/software">JSON</a><a class="pill" href="/v1/export?format=csv">CSV aggregates</a><a class="pill" href="/v1/catalog">catalog snapshot</a></form>
<p class="small muted">{count} matching items. Cell counts are shown only when support ≥ k={k}.</p>
<div style="overflow-x:auto"><table><thead><tr><th>software</th><th>categories</th><th>adoption baseline</th><th>install hint</th></tr></thead><tbody>{rows}</tbody></table></div>"#,
        q = esc(&query), cat = esc(&category), count = count, k = state.k_min, rows = body_rows
    );
    Ok(Html(page("Software — recce", "software", "Search the recce software catalog and usage baseline.", &body)))
}

pub async fn software_detail(State(state): State<AppState>, Path(slug): Path<String>) -> AppResult<Html<String>> {
    let row = sqlx::query("SELECT id,slug,name,summary,description,categories,tags,homepage,kind,install_hint,fit_source,exec_name,package FROM software WHERE slug=$1 OR id=$1").bind(&slug).fetch_optional(&state.pool).await.map_err(db_err)?;
    let Some(row) = row else { return Err(AppError::new(axum::http::StatusCode::NOT_FOUND, "not_found", format!("unknown software: {slug}"))); };
    let (id, slug, name, summary, cats, tags, home, hint, fit, pkg) = row_sw(&row);
    let desc: String = row.get("description");
    let aliases = sqlx::query("SELECT manager,package_name FROM software_alias WHERE software_id=$1 ORDER BY manager,package_name").bind(&id).fetch_all(&state.pool).await.map_err(db_err)?;
    let rels = sqlx::query("SELECT r.kind, r.weight, CASE WHEN r.from_id=$1 THEN r.to_id ELSE r.from_id END AS peer, COALESCE(s.name, CASE WHEN r.from_id=$1 THEN r.to_id ELSE r.from_id END) AS peer_name FROM software_relation r LEFT JOIN software s ON s.id = CASE WHEN r.from_id=$1 THEN r.to_id ELSE r.from_id END WHERE r.from_id=$1 OR r.to_id=$1 ORDER BY r.kind, peer LIMIT 30").bind(&id).fetch_all(&state.pool).await.map_err(db_err)?;
    let series = sqlx::query("SELECT day, devices, runs_bucket_sum, focus_bucket_sum FROM usage_daily WHERE software_id=$1 AND devices >= $2 ORDER BY day ASC").bind(&id).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?;
    let total = active_installations(&state.pool).await;
    let vals: Vec<i64> = series.iter().map(|r| r.get::<i64,_>(1)).collect();
    let latest = vals.last().copied().unwrap_or(0);
    let share = if total > 0 { latest as f64 / total as f64 } else { 0.0 };
    let spark = if vals.is_empty() { "<span class=\"muted\">insufficient data at k-min</span>".into() } else { sparkline(&vals, 240, 46) };
    let mut rel_html = String::new();
    for r in rels {
        let peer: String = r.get(2); let pname: String = r.get(3);
        rel_html.push_str(&format!("<tr><td><a href=\"/software/{}\">{}</a></td><td><span class=\"pill\">{}</span></td><td>{}</td></tr>", urlenc(&peer), esc(&pname), esc(&r.get::<String,_>(0)), fmt2(r.get::<f64,_>(1))));
    }
    if rel_html.is_empty() { rel_html = "<tr><td colspan=\"3\">no curated relations</td></tr>".into(); }
    let peers = if total >= state.k_min {
        sqlx::query("SELECT CASE WHEN a=$1 THEN b ELSE a END AS peer, COALESCE(s.name, CASE WHEN a=$1 THEN b ELSE a END) AS name, observed, expected, support, lift, ci_low FROM stack_cooccurrence c LEFT JOIN software s ON s.id = CASE WHEN c.a=$1 THEN c.b ELSE c.a END WHERE c.context='global' AND (c.a=$1 OR c.b=$1) AND c.support >= $2 ORDER BY c.ci_low DESC, c.lift DESC LIMIT 12").bind(&id).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?
    } else { vec![] };
    let mut peer_html = String::new();
    for r in peers {
        let peer: String = r.get(0); let pname: String = r.get(1);
        peer_html.push_str(&format!("<tr><td><a href=\"/software/{}\">{}</a></td><td>{}</td><td>{}</td><td><span class=\"badge good\">{}×</span></td><td>{}</td><td>{}</td></tr>", urlenc(&peer), esc(&pname), r.get::<i64,_>(2), fmt2(r.get::<f64,_>(3)), fmt2(r.get::<f64,_>(5)), fmt2(r.get::<f64,_>(6)), r.get::<i64,_>(4)));
    }
    if peer_html.is_empty() { peer_html = "<tr><td colspan=\"6\">no co-occurrence cells above support threshold</td></tr>".into(); }
    let lifted = sqlx::query("SELECT context, observed, expected, support, lift, ci_low FROM lift_edges WHERE candidate=$1 AND support >= $2 AND window_days=30 ORDER BY ci_low DESC, lift DESC LIMIT 12").bind(&id).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut lift_html = String::new();
    for r in lifted {
        lift_html.push_str(&format!("<tr><td><a href=\"/stacks/{}\">{}</a></td><td>{}</td><td>{}</td><td><span class=\"badge good\">{}×</span></td><td>{}</td><td>{}</td></tr>", urlenc(&r.get::<String,_>(0)), esc(&r.get::<String,_>(0)), r.get::<i64,_>(1), fmt2(r.get::<f64,_>(2)), fmt2(r.get::<f64,_>(4)), fmt2(r.get::<f64,_>(5)), r.get::<i64,_>(3)));
    }
    if lift_html.is_empty() { lift_html = "<tr><td colspan=\"6\">no lift edges above support threshold</td></tr>".into(); }
    let mut trend_rows = String::new();
    for r in series.iter().rev().take(14) {
        trend_rows.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&r.get::<String,_>(0)), r.get::<i64,_>(1), r.get::<i64,_>(2), r.get::<i64,_>(3)));
    }
    let aliases_html = aliases.iter().map(|r| format!("<span class=\"pill\">{}/{} </span>", esc(&r.get::<String,_>(0)), esc(&r.get::<String,_>(1)))).collect::<Vec<_>>().join("");
    let ci = wilson(latest as f64, total as f64, 1.96);
    let body = format!(
        r#"<h1>{name}</h1><p>{summary}</p><p class="small muted">{desc}</p>
<div class="toolbar">{cat_pills}{tag_pills}<span class="pill">fit: {fit}</span><span class="pill">package: {pkg}</span><a class="pill" href="/v1/software/{slug}">JSON API</a><a class="pill" href="/compare?a={slug}&b=ripgrep">Compare</a></div>
<div class="grid two" style="margin-top:1rem"><div class="card"><h3>Adoption baseline</h3><div class="stat">{share}</div><div class="muted small">latest day: {latest} devices of {total} active installations · support n={latest} · 95% CI low {ci} · k_min={k}</div><div style="margin-top:.6rem">{spark}</div></div>
<div class="card"><h3>Install hint</h3><pre>{hint}</pre><div class="muted small">Install hints are display-only. recce never executes them.</div><h3>Aliases / managers</h3>{aliases}</div></div>
<h2>Co-occurrence peers by lift</h2><p class="small muted">Expected co-adoption assumes independence; ranking uses the lower confidence bound with support ≥ k. Not a popularity list.</p>
<div style="overflow-x:auto"><table><thead><tr><th>peer</th><th>observed</th><th>expected</th><th>lift</th><th>CI low</th><th>support</th></tr></thead><tbody>{peer_html}</tbody></table></div>
<h2>Where this over-indexes</h2><div style="overflow-x:auto"><table><thead><tr><th>context</th><th>observed</th><th>expected</th><th>lift</th><th>CI low</th><th>support</th></tr></thead><tbody>{lift_html}</tbody></table></div>
<h2>Relations &amp; alternatives</h2><table><thead><tr><th>peer</th><th>relation</th><th>weight</th></tr></thead><tbody>{rel_html}</tbody></table>
<h2>Daily series</h2><table><thead><tr><th>day</th><th>devices</th><th>runs bucket Σ</th><th>focus bucket Σ</th></tr></thead><tbody>{trend_rows}</tbody></table>
<div class="notice">All counts are aggregate cells with n ≥ k={k}. pkgstats-compatible snapshots are inventory-only and never enter usage/lift evidence. A blank cell means insufficient data, not zero.</div>"#,
        name = esc(&name), summary = esc(&summary), desc = esc(&desc), cat_pills = pills(&cats), tag_pills = pills(&tags), fit = esc(&fit), pkg = esc(&pkg),
        slug = urlenc(&slug), share = pct(share), latest = latest, total = total, ci = fmt2(ci), k = state.k_min, spark = spark, hint = esc(&hint),
        aliases = aliases_html, peer_html = peer_html, lift_html = lift_html, rel_html = rel_html, trend_rows = trend_rows
    );
    let _ = home;
    Ok(Html(page(&format!("{} — recce", name), "software", &summary, &body)))
}

async fn context_page(state: &AppState, slug: &str, expected: &str) -> AppResult<Html<String>> {
    let row = sqlx::query("SELECT slug,name,kind,description,definition_json FROM contexts WHERE slug=$1").bind(slug).fetch_optional(&state.pool).await.map_err(db_err)?;
    let Some(row) = row else { return Err(AppError::new(axum::http::StatusCode::NOT_FOUND, "not_found", format!("unknown context: {slug}"))); };
    let kind: String = row.get("kind");
    if kind != expected { return Err(AppError::new(axum::http::StatusCode::NOT_FOUND, "not_found", format!("{slug} is not a {expected}"))); }
    let edges = lift_edges_for(&state.pool, slug, 50, 30).await?;
    let mut rows = String::new();
    for e in &edges {
        let cand = e["candidate"].as_str().unwrap_or("");
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM software WHERE id=$1").bind(cand).fetch_optional(&state.pool).await.ok().flatten();
        rows.push_str(&format!("<tr><td><a href=\"/software/{}\">{}</a></td><td>{}</td><td>{}</td><td><span class=\"badge good\">{}×</span></td><td>{}</td><td>{}</td></tr>",
            urlenc(cand), esc(name.as_deref().unwrap_or(cand)), e["observed"], fmt2(e["expected"].as_f64().unwrap_or(0.0)), fmt2(e["lift"].as_f64().unwrap_or(0.0)), fmt2(e["ci_low"].as_f64().unwrap_or(0.0)), e["support"]));
    }
    if rows.is_empty() { rows = "<tr><td colspan=\"6\">insufficient data at k_min</td></tr>".into(); }
    let label = if kind == "stack" { "Stack" } else { "Task" };
    let body = format!(
        r#"<h1>{name}</h1><p>{desc}</p><div class="toolbar"><span class="pill">{label} context</span><span class="pill">algorithm site-lift-v1</span><a class="pill" href="/v1/{api}/{slug}">JSON API</a></div>
<h2>Tools that over-index with this context</h2><p class="small muted">lift = (observed + a·p) / (p·(n + a)), a=20; ordered by lower confidence bound. Supports below k={k} are omitted.</p>
<div style="overflow-x:auto"><table><thead><tr><th>candidate</th><th>observed</th><th>expected</th><th>lift</th><th>CI low</th><th>support</th></tr></thead><tbody>{rows}</tbody></table></div>
<div class="notice">A high lift means more adoptions than expected given baseline popularity. Popularity is only the denominator; observed counts alone never determine order.</div>"#,
        name = esc(&row.get::<String,_>("name")), desc = esc(&row.get::<String,_>("description")), label = label, api = if kind == "stack" { "stacks" } else { "tasks" }, slug = urlenc(slug), rows = rows, k = state.k_min
    );
    Ok(Html(page(&format!("{} — recce", row.get::<String,_>("name")), if kind == "stack" { "stacks" } else { "tasks" }, "Lift-ranked software for a stack or task context.", &body)))
}

pub async fn stacks(State(state): State<AppState>) -> AppResult<Html<String>> {
    let rows = sqlx::query("SELECT slug,name,kind,description FROM contexts WHERE kind IN ('stack','task') ORDER BY kind, name").fetch_all(&state.pool).await.map_err(db_err)?;
    let mut stack_cards = String::new();
    let mut task_rows = String::new();
    for r in rows {
        let slug: String = r.get(0); let name: String = r.get(1); let kind: String = r.get(2); let desc: String = r.get(3);
        if kind == "stack" {
            stack_cards.push_str(&format!("<a class=\"card\" href=\"/stacks/{}\"><h3>{}</h3><p class=\"small\">{}</p><span class=\"pill\">stack archetype</span></a>", urlenc(&slug), esc(&name), esc(&desc)));
        } else {
            task_rows.push_str(&format!("<tr><td><a href=\"/tasks/{}\">{}</a></td><td>{}</td><td><a class=\"pill\" href=\"/v1/tasks/{}\">JSON</a></td></tr>", urlenc(&slug), esc(&name), esc(&desc), urlenc(&slug)));
        }
    }
    let body = format!(r#"<h1>Stacks &amp; tasks</h1><p>Stack archetypes and task contexts are cohorts of installations sharing tools or capabilities. Expansion tables are ranked by lift with support thresholds.</p>
<h2>Stack archetypes</h2><div class="grid">{stack_cards}</div>
<h2>Task contexts</h2><table><thead><tr><th>task</th><th>description</th><th>data</th></tr></thead><tbody>{task_rows}</tbody></table>
<div class="notice">Definitions are inspectable in the app and at <a href="/v1/stacks">/v1/stacks</a>; stack membership uses curated tool/category definitions plus co-occurrence aggregates.</div>"#, stack_cards = stack_cards, task_rows = task_rows);
    Ok(Html(page("Stacks & tasks — recce", "stacks", "Lift-ranked software for stack archetypes and task contexts.", &body)))
}

pub async fn stack_detail(State(state): State<AppState>, Path(slug): Path<String>) -> AppResult<Html<String>> {
    context_page(&state, &slug, "stack").await
}

pub async fn task_detail(State(state): State<AppState>, Path(slug): Path<String>) -> AppResult<Html<String>> {
    context_page(&state, &slug, "task").await
}

pub async fn compare(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> AppResult<Html<String>> {
    let a = q.get("a").cloned().unwrap_or_default();
    let b = q.get("b").cloned().unwrap_or_default();
    let mut body = r#"<h1>Compare two tools</h1><p>Compare adoption baselines, co-adoption lift, shared peers and replacement relations. Pairwise votes are not inferred from usage; only explicit votes would be shown separately.</p>"#.to_string();
    if a.is_empty() || b.is_empty() {
        let opts = sqlx::query("SELECT slug,name FROM software ORDER BY name LIMIT 300").fetch_all(&state.pool).await.map_err(db_err)?;
        let options: String = opts.iter().map(|r| format!("<option value=\"{}\">{}</option>", esc(&r.get::<String,_>(0)), esc(&r.get::<String,_>(1)))).collect();
        body.push_str(&format!("<form class=\"search\" method=\"get\" action=\"/compare\"><select name=\"a\">{options}</select><select name=\"b\">{options}</select><button type=\"submit\">Compare</button></form>"));
        return Ok(Html(page("Compare — recce", "compare", "Compare two software tools on adoption and lift.", &body)));
    }
    let fa = sqlx::query("SELECT id,slug,name,summary,categories,tags,homepage,install_hint,fit_source,package FROM software WHERE slug=$1 OR id=$1").bind(&a).fetch_optional(&state.pool).await.map_err(db_err)?;
    let fb = sqlx::query("SELECT id,slug,name,summary,categories,tags,homepage,install_hint,fit_source,package FROM software WHERE slug=$1 OR id=$1").bind(&b).fetch_optional(&state.pool).await.map_err(db_err)?;
    let (Some(fa), Some(fb)) = (fa, fb) else { return Err(AppError::new(axum::http::StatusCode::NOT_FOUND, "not_found", "one or both software slugs not found")); };
    let ida: String = fa.get("id"); let idb: String = fb.get("id");
    let total = active_installations(&state.pool).await;
    let da: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(devices),0) FROM usage_daily WHERE software_id=$1 AND devices >= $2").bind(&ida).bind(state.k_min).fetch_one(&state.pool).await.unwrap_or(0);
    let dbv: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(devices),0) FROM usage_daily WHERE software_id=$1 AND devices >= $2").bind(&idb).bind(state.k_min).fetch_one(&state.pool).await.unwrap_or(0);
    let pair = sqlx::query("SELECT observed, expected, support, lift, ci_low FROM stack_cooccurrence WHERE context='global' AND ((a=$1 AND b=$2) OR (a=$2 AND b=$1)) LIMIT 1").bind(&ida).bind(&idb).fetch_optional(&state.pool).await.map_err(db_err)?;
    let pair_html = match pair {
        Some(r) => format!("observed {} · expected {} · lift {}× · CI low {} · support {}", r.get::<i64,_>(0), fmt2(r.get::<f64,_>(1)), fmt2(r.get::<f64,_>(3)), fmt2(r.get::<f64,_>(4)), r.get::<i64,_>(2)),
        None => "no co-occurrence cell above k threshold".into(),
    };
    let rels = sqlx::query("SELECT from_id,to_id,kind,weight FROM software_relation WHERE (from_id=$1 AND to_id=$2) OR (from_id=$2 AND to_id=$1)").bind(&ida).bind(&idb).fetch_all(&state.pool).await.map_err(db_err)?;
    let rel_html = if rels.is_empty() { "no curated replacement relation".to_string() } else { rels.iter().map(|r| format!("{} (weight {})", esc(&r.get::<String,_>(2)), fmt2(r.get::<f64,_>(3)))).collect::<Vec<_>>().join(", ") };
    body.push_str(&format!(
        r#"<div class="grid two"><div class="card"><h2><a href="/software/{sa}">{na}</a></h2><p>{sua}</p><div class="stat">{sha}</div><div class="muted small">{da} devices · support n={da} · k≥{k}</div></div>
<div class="card"><h2><a href="/software/{sb}">{nb}</a></h2><p>{sub}</p><div class="stat">{shb}</div><div class="muted small">{db} devices · support n={db} · k≥{k}</div></div></div>
<h2>Pairwise co-adoption</h2><div class="card"><p>{pair}</p><p class="small muted">Lift here measures whether the two tools appear on the same installations more than chance; it is not an explicit preference vote.</p></div>
<h2>Relations</h2><p>{rel}</p>
<h2>Shared stack peers</h2><p class="small muted">See each software page for lift-ranked co-occurrence peers; shared-peer API data is available at <a href="/v1/compare?a={qa}&b={qb}">/v1/compare</a>.</p>
<div class="notice">Adoption share: {sha} vs {shb} of {total} active installations. Cells below k={k} are suppressed; co-adoption is not causation.</div>"#,
        sa = urlenc(&fa.get::<String,_>("slug")), na = esc(&fa.get::<String,_>("name")), sua = esc(&fa.get::<String,_>("summary")), sha = pct(if total > 0 { da as f64 / total as f64 } else { 0.0 }), da = da,
        sb = urlenc(&fb.get::<String,_>("slug")), nb = esc(&fb.get::<String,_>("name")), sub = esc(&fb.get::<String,_>("summary")), shb = pct(if total > 0 { dbv as f64 / total as f64 } else { 0.0 }), db = dbv,
        k = state.k_min, pair = pair_html, rel = rel_html, qa = urlenc(&a), qb = urlenc(&b), total = total
    ));
    Ok(Html(page("Compare — recce", "compare", "Compare adoption and lift between two software tools.", &body)))
}

pub async fn trends(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> AppResult<Html<String>> {
    let window = q.get("window").and_then(|v| v.parse::<i64>().ok()).filter(|v| [7, 30, 90, 365].contains(v)).unwrap_or(30);
    let start = day_offset(window);
    let rows = sqlx::query("SELECT day, COUNT(DISTINCT software_id) AS tools, SUM(devices)::bigint AS device_tool_pairs, SUM(runs_bucket_sum)::bigint AS runs_bucket_sum FROM usage_daily WHERE devices >= $1 AND day >= $2 GROUP BY day ORDER BY day ASC").bind(state.k_min).bind(&start).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut vals = Vec::new();
    let mut table = String::new();
    for r in &rows {
        let day: String = r.get(0); let tools: i64 = r.get(1); let pairs: i64 = r.get(2); let runs: i64 = r.get(3);
        vals.push(tools);
        table.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&day), tools, pairs, runs));
    }
    if table.is_empty() { table = "<tr><td colspan=\"4\">no cells above k</td></tr>".into(); }
    let spark = sparkline(&vals, 520, 56);
    let rising = sqlx::query("SELECT l.context, l.candidate, COALESCE(s.name,l.candidate), l.observed, l.expected, l.support, l.lift, l.ci_low FROM lift_edges l LEFT JOIN software s ON s.id=l.candidate WHERE l.window_days=$1 AND l.support >= $2 ORDER BY (l.ci_low * l.outcome_weight) DESC, l.ci_low DESC, l.lift DESC LIMIT 20").bind(window).bind(state.k_min).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut rrows = String::new();
    for r in rising {
        rrows.push_str(&format!("<tr><td><a href=\"/software/{}\">{}</a></td><td><a href=\"/stacks/{}\">{}</a></td><td>{}</td><td>{}</td><td><span class=\"badge good\">{}×</span></td><td>{}</td><td>{}</td></tr>", urlenc(&r.get::<String,_>(1)), esc(&r.get::<String,_>(2)), urlenc(&r.get::<String,_>(0)), esc(&r.get::<String,_>(0)), r.get::<i64,_>(3), fmt2(r.get::<f64,_>(4)), fmt2(r.get::<f64,_>(6)), fmt2(r.get::<f64,_>(7)), r.get::<i64,_>(5)));
    }
    let mix = sqlx::query("SELECT c.cat, COUNT(DISTINCT u.software_id) FROM usage_daily u JOIN software s ON s.id=u.software_id CROSS JOIN LATERAL jsonb_array_elements_text(s.categories) AS c(cat) WHERE u.devices >= $1 AND u.day >= $2 GROUP BY c.cat ORDER BY 2 DESC, c.cat LIMIT 12").bind(state.k_min).bind(&start).fetch_all(&state.pool).await.map_err(db_err)?;
    let mut mix_html = String::new();
    let max_mix = mix.iter().map(|r| r.get::<i64,_>(1)).max().unwrap_or(1).max(1);
    for r in mix { mix_html.push_str(&format!("<tr><td>{}</td><td>{}</td><td><span class=\"mono\">{}</span></td></tr>", esc(&r.get::<String,_>(0)), r.get::<i64,_>(1), bar(r.get::<i64,_>(1) as f64, max_mix as f64, 24))); }
    let win_links = [7i64,30,90,365].iter().map(|w| format!("<a class=\"pill\" href=\"/trends?window={w}\">{w}d</a>")).collect::<Vec<_>>().join(" ");
    let body = format!(r#"<h1>Trends</h1><p>Daily aggregates only from cells with ≥ k={k} distinct installations. Window: {window} days · {win_links}. No precise timestamps, raw events or installation identifiers are exposed.</p>
<div class="card"><h3>Active tools per day</h3>{spark}</div>
<h2>Daily coverage</h2><table><thead><tr><th>day</th><th>active tools</th><th>device-tool pairs</th><th>runs bucket Σ</th></tr></thead><tbody>{table}</tbody></table>
<h2>Rising by lift</h2><div style="overflow-x:auto"><table><thead><tr><th>candidate</th><th>context</th><th>observed</th><th>expected</th><th>lift</th><th>CI low</th><th>support</th></tr></thead><tbody>{rrows}</tbody></table></div>
<h2>Category mix</h2><table><thead><tr><th>category</th><th>tools</th><th>mix</th></tr></thead><tbody>{mix_html}</tbody></table>
<div class="notice">Trends are observational; adoption can shift because of population changes. Lift ranking uses confidence bounds and support thresholds.</div>"#, k = state.k_min, spark = spark, table = table, rrows = rrows, mix_html = mix_html);
    Ok(Html(page("Trends — recce", "trends", "Daily software usage trends and lift-ranked rising tools.", &body)))
}

pub async fn sources(State(state): State<AppState>) -> AppResult<Html<String>> {
    let cov = sqlx::query("SELECT source, day, installations FROM source_coverage ORDER BY day DESC, source LIMIT 60").fetch_all(&state.pool).await.map_err(db_err)?;
    let mut rows = String::new();
    for r in cov { rows.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&r.get::<String,_>(0)), esc(&r.get::<String,_>(1)), r.get::<i64,_>(2))); }
    if rows.is_empty() { rows = "<tr><td colspan=\"3\">no coverage yet</td></tr>".into(); }
    let body = format!(r#"<h1>Sources &amp; blind spots</h1><p>recce collects approximate program usage locally and optionally uploads minimized buckets. This site also accepts an inventory-only pkgstats compatibility snapshot.</p>
<div class="grid two"><div class="card"><h3>Native recce snapshots</h3><p class="small">Protocol 1; bucketed runs/focus; one snapshot per installation per day; used for usage, stacks, co-occurrence and lift.</p><span class="pill accent">usage + lift</span></div>
<div class="card"><h3>pkgstats-compatible imports</h3><p class="small">Installed package list with optional architecture; mirror ignored; blocklist patterns applied; no usage counts.</p><span class="pill">inventory only</span></div></div>
<h2>Coverage</h2><table><thead><tr><th>source</th><th>day</th><th>installations</th></tr></thead><tbody>{rows}</tbody></table>
<h2>Known blind spots</h2><ul class="small muted"><li>Shell history is off by default; short-lived processes can be missed by polling.</li><li>Wayland focus coverage depends on compositor adapters (sway/Hyprland); GNOME/KDE native Wayland focus is not promised.</li><li>Usage counts are estimates, not a forensic audit trail.</li><li>Small cells (fewer than k={k} installations) are suppressed; absence means insufficient data, not zero.</li><li>Demo installations are synthetic and marked <code>recce-demo</code>; production sites can disable seeding with <code>RECCE_SEED_DEMO=0</code>.</li></ul>"#, rows = rows, k = state.k_min);
    Ok(Html(page("Sources — recce", "sources", "Collector coverage, source quality and blind spots.", &body)))
}

pub async fn api_docs(State(state): State<AppState>) -> Html<String> {
    let base = state.base_url.clone();
    let body = format!(r#"<h1>Open API</h1><p>JSON over HTTPS; no API key required for public reads. Datasets are aggregate and subject to k-anonymity (k={k}). Use ETags with <code>If-None-Match</code>.</p>
<h2>Public read endpoints</h2><ul>
<li><code>GET /v1/health</code> — status, protocols, model, k-min, catalog version</li>
<li><code>GET /v1/software?q=&amp;category=&amp;limit=&amp;offset=</code> — catalog with stable name/category ordering</li>
<li><code>GET /v1/software/:slug</code> — detail, aliases, relations, series, peers by lift</li>
<li><code>GET /v1/stacks</code>, <code>GET /v1/stacks/:slug</code>, <code>GET /v1/tasks/:slug</code> — contexts and lift edges</li>
<li><code>GET /v1/trends</code> — daily coverage, rising lift, category mix</li>
<li><code>GET /v1/compare?a=&amp;b=</code> — adoption, co-occurrence lift, relations, shared peers</li>
<li><code>GET /v1/lift?context=rust-dev</code> — observed/expected/lift/CI low/support</li>
<li><code>GET /v1/catalog?since=</code> — versioned catalog snapshot metadata and items</li>
<li><code>GET /v1/export</code> (JSON) and <code>GET /v1/export?format=csv</code> (CSV aggregates)</li>
</ul>
<h2>Write/ingest endpoints</h2><ul>
<li><code>POST /v1/snapshots</code> — minimized recce payload; idempotent per installation/day; rejects unknown fields</li>
<li><code>POST /v1/pkgstats</code> — inventory-only pkgstats compatibility; blocklist-aware; mirror ignored</li>
<li><code>POST /v1/feedback</code> — shown/accepted/kept/dismissed aggregate outcomes only</li>
<li><code>DELETE /v1/installations/:id</code> or <code>POST /v1/forget</code> — remove evidence and rebuild aggregates</li>
<li><code>GET /v1/suggestions?software_id=&amp;status=</code> — public append-only catalog suggestion history</li>
<li><code>POST /v1/suggestions</code> — source-backed metadata suggestions; objective provenance auto-verifies, subjective edits need community quorum</li>
<li><code>POST /v1/suggestions/:id/endorse</code> — pseudonymous community endorsement toward quorum</li>
</ul>
<h2>Operations admin (Bearer token, non-editorial)</h2><p class="small muted">There is no editorial admin curation. Catalog metadata comes from automated package-registry imports and usage-derived relations; public suggestions live at <a href="/suggestions">/suggestions</a>. The token below is only for operations: rebuilds, abuse blocklists, backup/deploy and automated catalog snapshots.</p><ul><li><code>POST /admin/rebuild</code>, <code>POST /admin/seed-demo</code>, <code>POST /admin/catalog/import</code> (automated registry snapshots), <code>POST /admin/blocklist</code> (abuse/security patterns only), <code>GET /admin/stats</code>, <code>GET /admin/audit</code></li></ul>
<h2>OpenAPI</h2><p>Machine-readable contract: <a href="/openapi.json"><code>/openapi.json</code></a> (OpenAPI 3.1). Supports <code>window=7|30|90|365</code> on <code>/v1/lift</code> and <code>/v1/trends</code>; ordering is <code>ci_low * outcome_weight</code>.</p>
<h2>Examples</h2><pre>curl -s {base}/v1/health | jq
curl -s "{base}/v1/lift?context=rust-dev&amp;limit=10" | jq
curl -s "{base}/v1/software/ripgrep" | jq '.adoption, .peers[:3]'
curl -s -X POST {base}/v1/snapshots -H 'content-type: application/json' -d '{{"protocol":1,"install_id":"example-0001","consent_version":1,"catalog_version":"builtin-2026-12-21","tools":[{{"id":"ripgrep","runs_bucket":3,"focus_bucket":2}}],"stack":["ripgrep"]}}'</pre>
<div class="notice">The exact payload of the local CLI is auditable with <code>recce cloud preview</code>. There are no raw commands, arguments, window titles, paths, env or hostnames in the schema. Aggregates are rebuilt after ingest and deletion.</div>"#, base = esc(&base), k = state.k_min);
    Html(page("API — recce", "api", "Open JSON API for software usage aggregates and lift edges.", &body))
}

pub async fn about() -> Html<String> {
    let body = r#"<h1>About recce</h1><p>recce is a local-first Linux tool and public observatory for software usage. The local CLI estimates which programs you use (never what you were doing), stores minimized evidence in SQLite, and explains recommendations using catalog content, relations and host fit. The optional website adds population-level co-adoption and lift.</p>
<h2>Principles</h2><ul><li>Local-first, explicit opt-in uploads, no accounts required to contribute.</li><li>Lift (excess over expected given baseline popularity) and confidence-bound ordering — never raw popularity rankings.</li><li>k-anonymity suppression, coarse buckets, no third-party analytics, no ads.</li><li>Rust single binary for the CLI/TUI and the Axum + Leptos + PostgreSQL site.</li></ul><h2>Protocol</h2><p>Schema <code>recce.protocol.v1</code>, tool model <code>local-content-relations-v1</code>, site model <code>site-lift-v1</code>. Catalog snapshot versioned and content-hashed.</p>"#;
    Html(page("About — recce", "api", "About the recce local-first software observatory.", body))
}

pub async fn privacy() -> Html<String> {
    let body = r#"<h1>Privacy</h1><p>recce is designed to estimate program use, not monitor activity. The local tool may record normalized program identity, approximate counts/durations, installed inventory and public catalog metadata. It does not store command arguments, environment variables, working directories, full command lines, window titles, screen contents, keystrokes, clipboard, file contents, browser history or network traffic.</p>
<h2>Upload boundary</h2><p>Nothing is uploaded unless you run <code>recce cloud enable</code> and then <code>recce cloud push</code>. The exact body is printed by <code>recce cloud preview</code>: protocol, random installation id, consent version, catalog version, distro family, session type, window days, coarse bucket per tool and stack tool ids. There are no raw events, precise timestamps, paths, hostnames or usernames.</p>
<h2>Site privacy</h2><ul><li>Minimum support k=20 distinct installations for published cells; smaller cells are suppressed.</li><li>Installation IDs are random and rotatable; optional tokens are stored hashed; deletion removes contributions and triggers aggregate rebuild.</li><li>No editorial admin accounts. Public catalog suggestions are append-only; optional contributor pseudonyms are stored only as domain-separated one-way hashes, and source URLs/reasons are intentionally public.</li><li>No third-party analytics, no ads, no cross-site tracking, no JavaScript required for core pages.</li><li>IP addresses are visible to the server/reverse proxy for rate limiting and abuse prevention; do not upload if that risk is unacceptable.</li><li>Aggregate usage can still be sensitive in small populations. Demo data is synthetic and marked.</li></ul>
<h2>Deletion</h2><p>Run <code>recce purge</code> locally or call <code>DELETE /v1/installations/:id</code> / <code>POST /v1/forget</code>. Audit entries record the deletion action without keeping raw evidence.</p>"#;
    Html(page("Privacy — recce", "privacy", "Privacy boundary, upload payload and k-anonymity policy.", body))
}

pub async fn status_page(State(state): State<AppState>) -> AppResult<Html<String>> {
    let total = active_installations(&state.pool).await;
    let snaps: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM snapshots").fetch_one(&state.pool).await.unwrap_or(0);
    let lift: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lift_edges WHERE window_days=30").fetch_one(&state.pool).await.unwrap_or(0);
    let last: Option<String> = sqlx::query_scalar("SELECT MAX(day) FROM snapshots").fetch_one(&state.pool).await.ok().flatten();
    let body = format!(r#"<h1>Status</h1><div class="grid"><div class="card"><div class="stat">{total}</div><div class="stat-label">active installations</div></div><div class="card"><div class="stat">{snaps}</div><div class="stat-label">snapshots</div></div><div class="card"><div class="stat">{lift}</div><div class="stat-label">lift edges</div></div><div class="card"><div class="stat-label">latest data day</div><div class="big">{last}</div></div></div>
<p class="small muted">Catalog {cv} · k_min={k} · model site-lift-v1 · today {today}</p><p><a class="pill" href="/v1/health">health JSON</a><a class="pill" href="/api">API docs</a><a class="pill" href="/sources">coverage</a></p>"#,
        total = total, snaps = snaps, lift = lift, last = esc(&last.unwrap_or_else(|| "none".into())), cv = esc(&catalog_version(&state.pool).await), k = state.k_min, today = today());
    Ok(Html(page("Status — recce", "sources", "Site status and data coverage.", &body)))
}

pub async fn admin_page() -> Html<String> {
    let body = r#"<h1>Operations admin (non-editorial)</h1><p>There is no editorial admin curation. Catalog metadata is automated from package registries and usage-derived relations; public source-backed suggestions live at <a href="/suggestions">/suggestions</a>, where objective facts auto-verify and subjective edits require community quorum. This token is only for operations and security: rebuilds, abuse blocklists, automated catalog snapshots and deployment.</p><p>Operations endpoints require <code>Authorization: Bearer $RECCE_ADMIN_TOKEN</code>; there is no public signup. Configure the token in the service environment before exposing admin routes.</p>
<pre>curl -X POST $BASE/admin/rebuild -H "authorization: Bearer $RECCE_ADMIN_TOKEN"
curl -X POST $BASE/admin/seed-demo -H "authorization: Bearer $RECCE_ADMIN_TOKEN"
curl -X POST $BASE/admin/catalog/import -H "authorization: Bearer $RECCE_ADMIN_TOKEN" -H 'content-type: application/json' --data-binary @catalog.json
curl -X POST $BASE/admin/blocklist -H "authorization: Bearer $RECCE_ADMIN_TOKEN" -H 'content-type: application/json' -d '{"patterns":["linux-firmware*"],"yaml":"packages:\n  - foo*"}'
curl $BASE/admin/stats -H "authorization: Bearer $RECCE_ADMIN_TOKEN"</pre>
<p class="small muted">Audit log records rebuilds, automated catalog imports, blocklist edits, ingest, deletions and community suggestion decisions.</p>"#;
    Html(page("Operations admin — recce", "api", "Non-editorial operations admin API.", body))
}
