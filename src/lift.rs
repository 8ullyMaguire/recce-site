use crate::db::{ensure_observed_software, record_audit};
use crate::util::{day_offset, today};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};

const PSEUDO: f64 = 20.0;
pub const WINDOWS: [i64; 4] = [7, 30, 90, 365];

fn wilson_low(k: f64, n: f64, z: f64) -> f64 {
    if n <= 0.0 { return 0.0; }
    let p = (k / n).clamp(0.0, 1.0);
    let denom = 1.0 + z * z / n;
    let center = p + z * z / (2.0 * n);
    let margin = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
    ((center - margin) / denom).clamp(0.0, 1.0)
}

fn lift_value(observed: f64, n_s: f64, p: f64) -> f64 {
    if p <= 0.0 || n_s <= 0.0 { return 0.0; }
    (observed + PSEUDO * p) / (p * (n_s + PSEUDO))
}

fn lower_ci(observed: f64, n_s: f64, p: f64) -> f64 {
    if p <= 0.0 || n_s <= 0.0 { return 0.0; }
    // Wilson bound on the raw proportion, capped by the pseudo-count lift estimate.
    (wilson_low(observed, n_s, 1.96) / p).min(lift_value(observed, n_s, p))
}

pub fn outcome_weight(impressions: i64, accepted: i64, baseline_share: f64) -> (f64, f64) {
    if impressions <= 0 || baseline_share <= 0.0 { return (1.0, 1.0); }
    let rate = (accepted as f64 + 1.0) / (impressions as f64 + 2.0);
    let outcome_lift = (rate / baseline_share).clamp(0.25, 4.0);
    // Dampen feedback influence and ignore tiny samples until >= 10 impressions.
    let weight = if impressions >= 10 { outcome_lift.sqrt().clamp(0.6, 1.6) } else { 1.0 };
    (weight, outcome_lift)
}

pub async fn rebuild_aggregates(pool: &PgPool) -> Result<(), sqlx::Error> {
    let k_min = std::env::var("RECCE_K_MIN").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(20);
    let long_start = day_offset(365);

    let sw_rows = sqlx::query("SELECT id, categories, tags FROM software").fetch_all(pool).await?;
    let mut sw_tags: HashMap<String, HashSet<String>> = HashMap::new();
    for row in sw_rows {
        let id: String = row.get("id");
        let mut set = HashSet::new();
        for col in ["categories", "tags"] {
            if let Ok(v) = row.try_get::<Value, _>(col) {
                if let Some(arr) = v.as_array() {
                    for x in arr { if let Some(s) = x.as_str() { set.insert(s.to_lowercase()); } }
                }
            }
        }
        sw_tags.insert(id, set);
    }
    let contexts = sqlx::query("SELECT slug, definition_json FROM contexts ORDER BY slug").fetch_all(pool).await?;

    // Outcome feedback weights from recent explicit recommendation events (365d).
    let mut outcome_stats: HashMap<String, (i64, i64)> = HashMap::new();
    let frows = sqlx::query(
        "SELECT software_id, COALESCE(SUM(impressions),0)::bigint, COALESCE(SUM(accepted),0)::bigint
         FROM recommendation_events WHERE day >= $1 GROUP BY software_id"
    ).bind(day_offset(365)).fetch_all(pool).await?;
    for r in frows {
        outcome_stats.insert(r.get::<String,_>(0), (r.get::<i64,_>(1), r.get::<i64,_>(2)));
    }

    // Daily usage, coverage and co-occurrence are retained for the full 365-day horizon;
    // trend endpoints filter by the requested window.
    sqlx::query("DELETE FROM usage_daily").execute(pool).await?;
    sqlx::query(
        "INSERT INTO usage_daily(day,software_id,devices,runs_bucket_sum,focus_bucket_sum,stack_count)
         SELECT s.day, st.software_id, COUNT(DISTINCT s.installation_id), SUM(st.runs_bucket), SUM(st.focus_bucket), COUNT(DISTINCT s.installation_id)
         FROM snapshots s
         JOIN snapshot_tools st ON st.snapshot_id=s.id
         WHERE s.source='recce' AND s.day >= $1
           AND NOT EXISTS (SELECT 1 FROM installations i WHERE i.id=s.installation_id AND i.revoked_at IS NOT NULL)
         GROUP BY s.day, st.software_id
         HAVING COUNT(DISTINCT s.installation_id) >= $2"
    ).bind(&long_start).bind(k_min).execute(pool).await?;

    sqlx::query("DELETE FROM source_coverage").execute(pool).await?;
    sqlx::query(
        "INSERT INTO source_coverage(source,day,installations)
         SELECT s.source, s.day, COUNT(DISTINCT s.installation_id)
         FROM snapshots s JOIN installations i ON i.id=s.installation_id
         WHERE i.revoked_at IS NULL AND s.day >= $1
         GROUP BY s.source, s.day"
    ).bind(&long_start).execute(pool).await?;

    sqlx::query("DELETE FROM lift_edges").execute(pool).await?;
    sqlx::query("DELETE FROM stack_cooccurrence").execute(pool).await?;
    let mut install_tools_30: Option<(HashMap<String, HashSet<String>>, HashMap<String, i64>, f64)> = None;

    for window in WINDOWS {
        let start = day_offset(window);
        let rows = sqlx::query(
            "SELECT DISTINCT s.installation_id, st.software_id
             FROM snapshots s
             JOIN snapshot_tools st ON st.snapshot_id=s.id
             JOIN installations i ON i.id=s.installation_id
             WHERE s.source='recce' AND s.day >= $1 AND i.revoked_at IS NULL"
        ).bind(&start).fetch_all(pool).await?;
        let mut install_tools: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows {
            install_tools.entry(row.get::<String,_>(0)).or_default().insert(row.get::<String,_>(1));
        }
        let total_installations = install_tools.len() as f64;
        let mut pop_counts: HashMap<String, i64> = HashMap::new();
        for tools in install_tools.values() {
            for t in tools { *pop_counts.entry(t.clone()).or_insert(0) += 1; }
        }
        if total_installations >= k_min as f64 {
            let mut edges: Vec<(String, String, i64, f64, f64, f64, f64, f64)> = Vec::new();
            for row in &contexts {
                let slug: String = row.get("slug");
                let def: Value = row.try_get("definition_json").unwrap_or_else(|_| json!({}));
                let cohort: Vec<&HashSet<String>> = if def.get("all").and_then(|v| v.as_bool()).unwrap_or(false) {
                    install_tools.values().collect()
                } else {
                    let want_tools: HashSet<String> = def.get("tools").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_lowercase())).collect()).unwrap_or_default();
                    let want_tags: HashSet<String> = ["tags", "categories"].iter().flat_map(|k| {
                        def.get(*k).and_then(|v| v.as_array()).map(|a| {
                            a.iter().filter_map(|x| x.as_str().map(|s| s.to_lowercase())).collect::<Vec<_>>()
                        }).unwrap_or_default()
                    }).collect();
                    install_tools.values().filter(|tools| {
                        tools.iter().any(|t| {
                            want_tools.contains(&t.to_lowercase()) || sw_tags.get(t).map(|s| s.iter().any(|x| want_tags.contains(x))).unwrap_or(false)
                        })
                    }).collect()
                };
                let n_s = cohort.len() as f64;
                if n_s < k_min as f64 { continue; }
                let mut observed: HashMap<String, i64> = HashMap::new();
                for tools in &cohort { for t in *tools { *observed.entry(t.clone()).or_insert(0) += 1; } }
                for (cand, obs) in observed {
                    if obs < k_min { continue; }
                    let pop = *pop_counts.get(&cand).unwrap_or(&0);
                    if pop <= 0 { continue; }
                    let p = pop as f64 / total_installations;
                    let expected = p * n_s;
                    let lift = lift_value(obs as f64, n_s, p);
                    let ci_low = lower_ci(obs as f64, n_s, p);
                    let (imp, acc) = outcome_stats.get(&cand).copied().unwrap_or((0, 0));
                    let (ow, ol) = outcome_weight(imp, acc, p);
                    edges.push((slug.clone(), cand, obs, expected, lift, ci_low, ow, ol));
                }
            }
            let mut tx = pool.begin().await?;
            for (ctx, cand, obs, expected, lift, ci_low, ow, ol) in edges {
                sqlx::query(
                    "INSERT INTO lift_edges(context,subject,candidate,observed,expected,support,lift,ci_low,algorithm,window_days,outcome_weight,outcome_lift)
                     VALUES($1,'*',$2,$3,$4,$5,$6,$7,'site-lift-v1',$8,$9,$10)
                     ON CONFLICT(context,subject,candidate,window_days) DO UPDATE SET observed=EXCLUDED.observed, expected=EXCLUDED.expected,
                       support=EXCLUDED.support, lift=EXCLUDED.lift, ci_low=EXCLUDED.ci_low, outcome_weight=EXCLUDED.outcome_weight,
                       outcome_lift=EXCLUDED.outcome_lift, computed_at=now()"
                ).bind(ctx).bind(cand).bind(obs).bind(expected).bind(obs).bind(lift).bind(ci_low).bind(window).bind(ow).bind(ol).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
        if window == 30 { install_tools_30 = Some((install_tools, pop_counts, total_installations)); }
    }

    // Pairwise co-occurrence across all active 30-day installations.
    if let Some((install_tools, pop_counts, total_installations)) = install_tools_30 {
        if total_installations >= k_min as f64 {
            let mut pair_counts: HashMap<(String, String), i64> = HashMap::new();
            for tools in install_tools.values() {
                let mut v: Vec<&String> = tools.iter().collect();
                v.sort();
                for i in 0..v.len() {
                    for j in (i + 1)..v.len() {
                        *pair_counts.entry((v[i].clone(), v[j].clone())).or_insert(0) += 1;
                    }
                }
            }
            let mut pairs: Vec<(String, String, i64, f64, f64, f64)> = Vec::new();
            for ((a, b), obs) in pair_counts {
                if obs < k_min { continue; }
                let pa = *pop_counts.get(&a).unwrap_or(&0) as f64 / total_installations;
                let pb = *pop_counts.get(&b).unwrap_or(&0) as f64 / total_installations;
                let pab = pa * pb;
                if pab <= 0.0 { continue; }
                let expected = pab * total_installations;
                let lift = lift_value(obs as f64, total_installations, pab);
                let ci_low = lower_ci(obs as f64, total_installations, pab);
                pairs.push((a, b, obs, expected, lift, ci_low));
            }
            pairs.sort_by(|x, y| y.5.partial_cmp(&x.5).unwrap_or(std::cmp::Ordering::Equal));
            pairs.truncate(2000);
            let mut tx = pool.begin().await?;
            for (a, b, obs, expected, lift, ci_low) in pairs {
                sqlx::query(
                    "INSERT INTO stack_cooccurrence(context,a,b,observed,expected,support,lift,ci_low)
                     VALUES('global',$1,$2,$3,$4,$5,$6,$7)
                     ON CONFLICT(context,a,b) DO UPDATE SET observed=EXCLUDED.observed, expected=EXCLUDED.expected, support=EXCLUDED.support,
                       lift=EXCLUDED.lift, ci_low=EXCLUDED.ci_low, computed_at=now()"
                ).bind(a).bind(b).bind(obs).bind(expected).bind(obs).bind(lift).bind(ci_low).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
    }
    Ok(())
}

pub async fn seed_demo_if_empty(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM installations").fetch_one(pool).await?;
    if n > 0 { return Ok(false); }
    seed_demo(pool, 240, 10).await?;
    Ok(true)
}

/// Deterministic synthetic demo population for an immediately useful public site.
/// Real deployments can set RECCE_SEED_DEMO=0 and ingest only genuine recce snapshots.
pub async fn seed_demo(pool: &PgPool, installs: usize, days: i64) -> Result<(), sqlx::Error> {
    let terminal = ["zsh", "bash", "git", "ripgrep", "fd", "jq", "fzf", "tmux", "curl", "bat", "eza"];
    let editors = ["neovim", "vim", "helix", "alacritty", "kitty", "foot"];
    let rust_tools = ["cargo", "rustup", "just", "rust-analyzer", "delta", "lazygit"];
    let selfhosted = ["docker", "podman", "nginx", "caddy", "postgresql", "redis", "grafana", "prometheus", "minio", "traefik", "syncthing", "forgejo", "restic"];
    let media = ["mpv", "ffmpeg", "yt-dlp", "jellyfin", "immich"];
    let notes = ["obsidian", "zettlr", "logseq", "hugo", "zola"];
    let databases = ["postgresql", "redis", "sqlite3", "sqlite-utils"];
    let search_alt = ["ast-grep", "choose", "xh", "httpie", "duf", "procs", "bottom", "k9s", "kubectl"];
    let all_lists: Vec<&[&str]> = vec![&terminal, &editors, &rust_tools, &selfhosted, &media, &notes, &databases, &search_alt];
    for list in &all_lists {
        for id in list.iter() {
            let _ = ensure_observed_software(pool, id, None).await?;
        }
    }

    let mut seed: u64 = 0x9e3779b97f4a7c15;
    let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); ((seed >> 33) as u32) };
    let today_str = today();
    let mut tx = pool.begin().await?;
    for i in 0..installs {
        let inst_id = format!("demo-{:04}", i + 1);
        let distro = ["arch", "debian", "fedora", "arch", "arch"][i % 5];
        let session = if i % 6 == 0 { "x11" } else { "wayland" };
        sqlx::query("INSERT INTO installations(id,consent_version,client_version,distro_family,session) VALUES($1,1,'recce-demo',$2,$3) ON CONFLICT(id) DO NOTHING")
            .bind(&inst_id).bind(distro).bind(session).execute(&mut *tx).await?;

        let mut stack: HashSet<&str> = HashSet::new();
        stack.insert("zsh"); stack.insert("git"); stack.insert("curl");
        if i % 5 != 0 { stack.insert("ripgrep"); stack.insert("fd"); stack.insert("fzf"); }
        if i % 9 == 0 { stack.insert("grep"); stack.insert("find"); } else { stack.insert("jq"); }
        if i % 3 != 0 { stack.insert("tmux"); }
        if i % 4 != 0 { stack.insert(editors[i % editors.len()]); }
        if i % 3 == 0 { stack.insert("neovim"); }
        // Rust-heavy cohort: over-indexes on rust tools.
        if i % 4 == 0 {
            for t in rust_tools { stack.insert(t); }
        }
        // Self-hosted cohort distinct from rust cohort mostly.
        if i % 3 == 1 {
            stack.insert("docker"); stack.insert("nginx"); stack.insert("postgresql");
            for t in &selfhosted[..6] { if next() % 3 != 0 { stack.insert(t); } }
        }
        if i % 5 == 2 {
            stack.insert("podman"); stack.insert("caddy"); stack.insert("redis"); stack.insert("grafana"); stack.insert("prometheus");
        }
        if i % 6 == 4 {
            stack.insert("media-flag"); // ignored below if not a real tool
            for t in media { if next() % 4 != 0 { stack.insert(t); } }
        }
        if i % 4 == 2 {
            stack.insert("obsidian");
            if next() % 2 == 0 { stack.insert("zettlr"); }
            if next() % 5 == 0 { stack.insert("logseq"); }
        }
        if i % 8 == 0 { stack.insert("hugo"); }
        if i % 7 == 0 { stack.insert("zola"); }
        if i % 6 == 5 { for t in databases { if next() % 2 == 0 { stack.insert(t); } } }
        if i % 9 == 3 { stack.insert("ast-grep"); stack.insert("xh"); }
        if i % 11 == 4 { stack.insert("k9s"); stack.insert("kubectl"); }
        if i % 10 == 1 { stack.insert("restic"); stack.insert("syncthing"); }
        if i % 8 == 3 { stack.insert("forgejo"); }
        stack.remove("media-flag");
        let tools: Vec<&str> = stack.into_iter().collect();
        let stack_json = serde_json::to_value(&tools).unwrap_or_else(|_| json!([]));
        for day_off in 0..days {
            let day = day_offset(day_off);
            let snap_id = format!("{inst_id}-{day}-day");
            let payload_hash = format!("brief-{}", day);
            sqlx::query(
                "INSERT INTO snapshots(id,installation_id,snapshot_id,day,window_start,window_end,catalog_version,coverage_json,client_version,source)
                 VALUES($1,$2,$3,$4,$5,$6,'builtin-2026-12-21',$7,'recce-demo','recce')
                 ON CONFLICT(installation_id,snapshot_id) DO NOTHING"
            )
            .bind(format!("{inst_id}:{}", day)).bind(&inst_id).bind(&snap_id).bind(&day).bind(day_offset(day_off + 30)).bind(&day)
            .bind(json!({"stack": stack_json.clone(), "window_days": 30, "demo": true, "payload": payload_hash}))
            .execute(&mut *tx).await?;
            let snapshot_pk = format!("{inst_id}:{}", day);
            for t in &tools {
                let runs = 1 + ((i as i64 + day_off + t.len() as i64) % 5);
                let focus = 1 + ((i as i64 + day_off) % 4);
                sqlx::query("INSERT INTO snapshot_tools(snapshot_id,software_id,runs_bucket,focus_bucket,source) VALUES($1,$2,$3,$4,'recce') ON CONFLICT(snapshot_id,software_id) DO UPDATE SET runs_bucket=EXCLUDED.runs_bucket, focus_bucket=EXCLUDED.focus_bucket")
                    .bind(&snapshot_pk).bind(*t).bind(runs as i32).bind(focus as i32).execute(&mut *tx).await?;
            }
        }
    }
    tx.commit().await?;
    record_audit(pool, "system", "seed_demo", json!({"installs": installs, "days": days, "today": today_str})).await?;
    rebuild_aggregates(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lift_rewards_excess_not_raw_count() {
        // Popular tool: 80/100 observed, baseline p=0.80 -> lift barely above 1.
        let popular = lift_value(80.0, 100.0, 0.80);
        // Niche tool: 15/100 observed, baseline p=0.05 -> large lift despite smaller count.
        let niche = lift_value(15.0, 100.0, 0.05);
        assert!(popular < 1.1, "popular lift was {popular}");
        assert!(niche > 2.0, "niche lift was {niche}");
        assert!(niche > popular);
    }

    #[test]
    fn lift_handles_small_samples_with_pseudo_count() {
        let tiny = lift_value(2.0, 5.0, 0.04);
        let ci = lower_ci(2.0, 5.0, 0.04);
        assert!(tiny.is_finite());
        assert!(ci >= 0.0 && ci <= tiny);
    }

    #[test]
    fn wilson_lower_bound_is_conservative() {
        let low = wilson_low(12.0, 20.0, 1.96);
        assert!(low < 0.6 && low > 0.3, "wilson low {low}");
        assert_eq!(wilson_low(0.0, 0.0, 1.96), 0.0);
    }

    #[test]
    fn outcome_weight_dampens_and_ignores_small_samples() {
        assert_eq!(outcome_weight(3, 3, 0.2), (1.0, outcome_weight(3, 3, 0.2).1));
        let (w, ol) = outcome_weight(100, 60, 0.2);
        assert!(w > 1.0 && w <= 1.6, "weight {w}");
        assert!(ol > 1.0);
        let (w2, ol2) = outcome_weight(100, 2, 0.6);
        assert!(w2 < 1.0 && w2 >= 0.6, "weight {w2}");
        assert!(ol2 < 1.0);
    }

    #[test]
    fn lower_ci_never_exceeds_point_estimate() {
        for obs in [20.0, 35.0, 80.0, 210.0] {
            let n = 240.0;
            let p = 0.3;
            let point = lift_value(obs, n, p);
            let low = lower_ci(obs, n, p);
            assert!(low <= point + 1e-9, "obs {obs}: low {low} > point {point}");
        }
    }
}
