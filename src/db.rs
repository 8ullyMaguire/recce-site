use crate::models::{CatalogFile, CatalogItem};
use crate::util::{sha256_hex, slugify};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(include_str!("../migrations/0001_init.sql")).execute(pool).await?;
    sqlx::raw_sql(include_str!("../migrations/0002_suggestions.sql")).execute(pool).await?;
    sqlx::raw_sql(include_str!("../migrations/0003_ranking_windows.sql")).execute(pool).await?;
    Ok(())
}

pub async fn record_audit(pool: &PgPool, actor: &str, action: &str, detail: Value) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit_log(actor,action,detail_json) VALUES($1,$2,$3)")
        .bind(actor).bind(action).bind(detail).execute(pool).await?;
    Ok(())
}

pub async fn seed_catalog(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let text = include_str!("../assets/catalog.json");
    let cat: CatalogFile = match serde_json::from_str(text) { Ok(c) => c, Err(_) => return Ok(0) };
    apply_catalog(pool, &cat, "builtin").await
}

pub async fn apply_catalog(pool: &PgPool, cat: &CatalogFile, source: &str) -> Result<usize, sqlx::Error> {
    let hash = sha256_hex(serde_json::to_string(cat).unwrap_or_default().as_bytes());
    let mut count = 0;
    for item in &cat.items { upsert_catalog_item(pool, item).await?; count += 1; }
    for rel in &cat.relations {
        if rel.from == rel.to { continue; }
        // Ignore relations to items not present in this snapshot.
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM software WHERE id=$1 OR id=$2")
            .bind(&rel.from).bind(&rel.to).fetch_one(pool).await?;
        if exists < 2 { continue; }
        let kind_weight = match rel.kind.as_str() {
            "recommends" => 1.0,
            "similar_to" | "alternative" => 0.8,
            "suggests" => 0.5,
            "optdepends" => 0.25,
            _ => rel.weight.clamp(0.0, 1.0),
        };
        let weight = if rel.weight > 0.0 { rel.weight.min(kind_weight.max(0.01)) } else { kind_weight };
        sqlx::query("INSERT INTO software_relation(from_id,to_id,kind,weight,provenance) VALUES($1,$2,$3,$4,$5) ON CONFLICT(from_id,to_id,kind) DO UPDATE SET weight=EXCLUDED.weight, provenance=EXCLUDED.provenance")
            .bind(&rel.from).bind(&rel.to).bind(&rel.kind).bind(weight).bind(source).execute(pool).await?;
    }
    sqlx::query("INSERT INTO catalog_snapshots(version,hash,source) VALUES($1,$2,$3) ON CONFLICT(version) DO UPDATE SET hash=EXCLUDED.hash, retrieved_at=now()")
        .bind(&cat.version).bind(hash).bind(source).execute(pool).await?;
    sqlx::query("INSERT INTO site_meta(key,value) VALUES('catalog_version',$1) ON CONFLICT(key) DO UPDATE SET value=EXCLUDED.value")
        .bind(&cat.version).execute(pool).await?;
    Ok(count)
}

async fn upsert_catalog_item(pool: &PgPool, item: &CatalogItem) -> Result<(), sqlx::Error> {
    let slug = if item.id.is_empty() { slugify(&item.name) } else { slugify(&item.id) };
    let install_hint = if item.install_hint.is_empty() || item.install_hint.starts_with('#') {
        if item.package.is_empty() { String::new() } else { format!("sudo pacman -S {}", item.package) }
    } else { item.install_hint.clone() };
    sqlx::query(
        "INSERT INTO software(id,slug,name,summary,description,categories,tags,homepage,kind,install_hint,fit_source,exec_name,package)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
         ON CONFLICT(id) DO UPDATE SET slug=EXCLUDED.slug, name=EXCLUDED.name, summary=EXCLUDED.summary, description=EXCLUDED.description,
           categories=EXCLUDED.categories, tags=EXCLUDED.tags, homepage=EXCLUDED.homepage, kind=EXCLUDED.kind,
           install_hint=EXCLUDED.install_hint, fit_source=EXCLUDED.fit_source, exec_name=EXCLUDED.exec_name, package=EXCLUDED.package"
    )
    .bind(&item.id).bind(&slug).bind(&item.name).bind(&item.summary).bind(&item.description)
    .bind(serde_json::to_value(&item.categories).unwrap_or_else(|_| json!([])))
    .bind(serde_json::to_value(&item.tags).unwrap_or_else(|_| json!([])))
    .bind(&item.homepage).bind(if item.kind.is_empty() { "cli" } else { &item.kind })
    .bind(&install_hint).bind(if item.fit_source.is_empty() { "native" } else { &item.fit_source })
    .bind(&item.exec_name).bind(&item.package)
    .execute(pool).await?;
    for (manager, name) in [("native", item.package.clone()), ("native", item.exec_name.clone()), ("pacman", item.package.clone())] {
        if name.is_empty() { continue; }
        sqlx::query("INSERT INTO software_alias(software_id,manager,package_name) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(&item.id).bind(manager).bind(name).execute(pool).await?;
    }
    Ok(())
}

pub async fn ensure_observed_software(pool: &PgPool, id: &str, manager: Option<&str>) -> Result<String, sqlx::Error> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM software WHERE id=$1").bind(id).fetch_optional(pool).await?;
    if let Some(existing) = existing { return Ok(existing); }
    let alias_hit: Option<String> = if let Some(pkg) = manager {
        sqlx::query_scalar("SELECT software_id FROM software_alias WHERE lower(package_name)=lower($1) LIMIT 1").bind(id).fetch_optional(pool).await?
    } else { None };
    if let Some(hit) = alias_hit { return Ok(hit); }
    let slug = slugify(id);
    let name = id.strip_prefix("pkg:").unwrap_or_else(|| id.strip_prefix("bin:").unwrap_or(id));
    sqlx::query("INSERT INTO software(id,slug,name,summary,categories,tags,kind,fit_source,package) VALUES($1,$2,$3,$4,'[]'::jsonb,'[]'::jsonb,$5,'catalog-only',$6) ON CONFLICT(id) DO NOTHING")
        .bind(id).bind(format!("observed-{}", slug)).bind(name).bind("Observed software without curated catalog metadata")
        .bind(if manager == Some("pkgstats") { "package" } else { "cli" }).bind(name)
        .execute(pool).await?;
    Ok(id.to_string())
}

pub const CONTEXTS: &[(&str, &str, &str, &str, &str)] = &[
    ("all", "All reporting installations", "site", "Every active installation; baseline context for comparison.", r#"{"all":true}"#),
    ("search-text", "Search text in repositories", "task", "Find matches in code, logs and documents with modern CLI search tools.", r#"{"tags":["search","grep","find"]}"#),
    ("edit-code", "Edit code and config", "task", "Terminal and GUI editors for day-to-day code and configuration work.", r#"{"categories":["editor","editors"],"tags":["editor","ide"]}"#),
    ("git-workflow", "Git workflow", "task", "Inspect history, review diffs and visualise branches from the terminal.", r#"{"tags":["git","vcs"]}"#),
    ("http-api", "HTTP and API work", "task", "Make HTTP requests, inspect APIs and debug network responses.", r#"{"tags":["http","api","network"]}"#),
    ("containers", "Containers and orchestration", "task", "Build, run and inspect containers and local clusters.", r#"{"tags":["container","containers","docker","kubernetes","podman"]}"#),
    ("databases", "Databases and SQL", "task", "Query, inspect and migrate relational and document databases.", r#"{"tags":["database","sql","postgres","sqlite"]}"#),
    ("security", "Security and privacy", "task", "Audit systems, manage secrets and inspect network traffic.", r#"{"tags":["security","secrets","encryption","audit"]}"#),
    ("monitoring", "Monitoring and observability", "task", "Metrics, logs, dashboards and alerting for self-hosted services.", r#"{"tags":["monitoring","metrics","observability","logging"]}"#),
    ("media", "Media and files", "task", "Organise, convert and serve video, audio and images.", r#"{"tags":["media","video","audio","image","files"]}"#),
    ("notes", "Notes and knowledge", "task", "Capture, search and link personal notes and bookmarks.", r#"{"tags":["notes","markdown","knowledge","bookmark","rss"]}"#),
    ("terminal-core", "Terminal core stack", "stack", "A daily-driver shell, search, multiplexer and HTTP toolkit.", r#"{"tools":["bash","zsh","git","ripgrep","fd","jq","fzf","tmux","curl","less"]}"#),
    ("rust-dev", "Rust development stack", "stack", "Rust toolchain users and their overlapping CLI helpers.", r#"{"tags":["rust","cargo","compiler"],"tools":["rustup","cargo","rust-analyzer","clippy","rustfmt","just"]}"#),
    ("selfhosted-stack", "Self-hosted services stack", "stack", "People running their own web services, databases and dashboards.", r#"{"tools":["docker","podman","nginx","caddy","postgresql","redis","grafana","prometheus","minio","traefik"]}"#),
    ("media-stack", "Media library stack", "stack", "Media servers, converters and archive tools used together.", r#"{"tags":["media","video","audio","image"]}"#),
];

pub async fn seed_contexts(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut n = 0;
    for (slug, name, kind, desc, def) in CONTEXTS {
        let defv: Value = serde_json::from_str(def).unwrap_or_else(|_| json!({}));
        sqlx::query("INSERT INTO contexts(slug,name,kind,description,definition_json) VALUES($1,$2,$3,$4,$5)
                     ON CONFLICT(slug) DO UPDATE SET name=EXCLUDED.name, kind=EXCLUDED.kind, description=EXCLUDED.description, definition_json=EXCLUDED.definition_json")
            .bind(slug).bind(name).bind(kind).bind(desc).bind(defv).execute(pool).await?;
        n += 1;
    }
    Ok(n)
}

pub async fn catalog_version(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT value FROM site_meta WHERE key='catalog_version'").fetch_optional(pool).await.ok().flatten()
        .unwrap_or_else(|| "none".into())
}

pub async fn software_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM software").fetch_one(pool).await.unwrap_or(0)
}

pub async fn blocklist_matches(pool: &PgPool, name: &str) -> bool {
    let patterns: Vec<String> = sqlx::query_scalar("SELECT pattern FROM pkgstats_blocklist").fetch_all(pool).await.unwrap_or_default();
    patterns.iter().any(|p| glob_match(p, name))
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) { pi += 1; ti += 1; }
        else if pi < p.len() && p[pi] == '*' { star = Some(pi); mark = ti; pi += 1; }
        else if let Some(s) = star { pi = s + 1; mark += 1; ti = mark; }
        else { return false; }
    }
    while pi < p.len() && p[pi] == '*' { pi += 1; }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_blocklist_matches_pkgstats_patterns() {
        assert!(glob_match("linux-firmware*", "linux-firmware"));
        assert!(glob_match("linux-firmware*", "linux-firmware-nvidia"));
        assert!(glob_match("*-git", "ripgrep-git"));
        assert!(!glob_match("foo*", "barfoo"));
        assert!(glob_match("pkg-?-test", "pkg-1-test"));
    }

    #[test]
    fn slugify_is_stable() {
        assert_eq!(slugify("RipGrep (rg)"), "ripgrep-rg");
        assert_eq!(slugify("pkg:some-tool"), "pkg-some-tool");
    }
}
