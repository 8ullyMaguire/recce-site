# recce-site

Public, privacy-minimized software usage observatory at **https://recce.polarisocial.xyz**.
Single Rust binary: **Axum + Leptos SSR + PostgreSQL (sqlx)**, no Node runtime, no third-party analytics.

Repository sibling: the local-first CLI/TUI is `/home/alvaro/code/rust/recce`.

## What it answers

- **What tools are used, and how has usage moved over time?** Daily aggregate series with support thresholds.
- **What over-indexes in a stack or task?** Context cohorts compared with the population baseline via lift = observed / expected, with a pseudocount (a = 20) and Wilson lower confidence bound. Ordering is by `ci_low`, never raw popularity.
- **What goes with what?** Pairwise co-occurrence lift with suppression below `k_min = 20`.
- **How do two tools compare?** Adoption baselines, co-adoption lift, shared peers, curated relations.
- **How do I contribute?** `recce cloud enable https://recce.polarisocial.xyz` after local scanning. `recce cloud preview` prints the exact body first. Inventory-only pkgstats-cli compatibility is accepted at `POST /v1/pkgstats` with blocklists.

## Layout

- `src/main.rs` — startup, migrations, catalog/context seeding, router.
- `src/api.rs` — public JSON API, admin endpoints, ETags, CSV/JSON export.
- `src/ingest.rs` — strict snapshot/feedback/pkgstats ingestion, validation, deletion/forget.
- `src/lift.rs` — `site-lift-v1` aggregates: usage daily, lift edges, co-occurrence, deterministic demo seed.
- `src/pages.rs` — Leptos SSR shell + server-rendered pages (overview, catalog, software, stacks/tasks, compare, trends, sources, API docs, privacy, status, admin).
- `src/db.rs`, `src/state.rs`, `src/models.rs`, `src/util.rs` — schema/catalog helpers, state/rate limiting, types, escaping/chart helpers.
- `migrations/0001_init.sql` — idempotent schema.
- `assets/catalog.json` — 197 catalog items, 69 curated relations (shared with the CLI).
- `assets/style.css` — system-font, no-JS stylesheet with light/dark support.
- `scripts/e2e.sh` — end-to-end HTTP test suite (requires a running instance; optional admin token).
- `scripts/registry_import.py` — automated upstream package-metadata importer (Arch/crates.io/PyPI) emitting catalog JSONL; no editorial prose.
- `src/curation.rs` — public append-only catalog suggestions, provenance auto-verification and community quorum (no editorial admin).
- `deploy/recce-site.service`, `deploy/recce.nginx`, `deploy/recce-site.env.example`, `deploy/recce-backup.{sh,service,timer}` — estate deployment and daily backup timer.
- `.github/workflows/ci.yml` — tests, release build, check.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `DATABASE_URL` | `postgres:///recce?host=/var/run/postgresql` | Postgres connection |
| `RECCE_SITE_ADDR` | `127.0.0.1:8055` | listen address (production uses `127.0.0.1:8102`) |
| `RECCE_SITE_BASE_URL` | `http://127.0.0.1:8055` | public base URL used in docs |
| `RECCE_K_MIN` | `20` | minimum support for published cells and lift edges |
| `RECCE_RATE_PER_MIN` | `120` | per-IP write rate limit |
| `RECCE_SEED_DEMO` | `1` | seed a deterministic synthetic population if no installations exist; set `0` for production-only real data |
| `RECCE_ADMIN_TOKEN` | empty | Bearer token for `/admin/*`; admin endpoints return 503 if unset |

Secrets live only in the deployment env file (mode 0600). Never commit tokens.

## API summary

Public reads: `GET /v1/health`, `/v1/status`, `/v1/software`, `/v1/software/:slug`, `/v1/stacks`, `/v1/stacks/:slug`, `/v1/tasks/:slug`, `/v1/lift?context=`, `/v1/trends`, `/v1/compare?a=&b=`, `/v1/catalog?since=`, `/v1/export` (JSON), `/v1/export?format=csv`.
Writes: `POST /v1/snapshots`, `POST /v1/pkgstats`, `POST /v1/feedback`, `DELETE /v1/installations/:id`, `POST /v1/forget`.
Public suggestions: `GET/POST /v1/suggestions`, `POST /v1/suggestions/:id/endorse`; HTML `/suggestions`.
Operations-only admin (Bearer, non-editorial): `POST /admin/rebuild`, `/admin/seed-demo`, `/admin/catalog/import`, `/admin/blocklist`; `GET /admin/stats`, `/admin/audit`.

Snapshot payloads are strict (`deny_unknown_fields`): protocol 1, install_id, consent_version 1, catalog_version, optional distro_family/session/window_days/snapshot_id/client_version, tools with id and buckets 0..6, and optional stack ids. One snapshot per installation per day; duplicates are idempotent. Unknown fields return 400. Cells below `k_min` are never stored in public aggregates.

## Ranking, windows and API contract

- `site-lift-v1` computes lift edges for four windows: **7, 30, 90 and 365 days** (`lift_edges.window_days`; daily usage/coverage retained for 365 days). Pass `?window=7|30|90|365` to `GET /v1/lift` and `GET /v1/trends`; HTML `/trends?window=...` has window links. Invalid windows return `400 invalid_window`; pages default to 30 days.
- **Outcome-weighted ranking**: aggregated `recommendation_events` (shown vs accepted, 365-day horizon) give each software an `outcome_lift` versus its baseline adoption share. `outcome_weight = sqrt(outcome_lift).clamp(0.6, 1.6)` only once there are at least 10 impressions (otherwise 1.0). Lift edges are ordered by `score = ci_low * outcome_weight`, never raw popularity; API edges expose `outcome_weight`, `outcome_lift` and `score` alongside observed/expected/lift/`ci_low`.
- **OpenAPI 3.1**: `GET /openapi.json` (served from `assets/openapi.json`) documents public reads, ingestion, suggestions and non-editorial operations endpoints.

## Curation model: automated metadata + public suggestions (no editorial admin)

There is no editorial admin curation workflow. Catalog breadth comes from:

- **Automated registry metadata**: `scripts/registry_import.py --manager arch|crates|pypi <packages...>` emits JSONL catalog items from upstream package metadata (no hand-written prose); catalog snapshots are loaded as automated imports.
- **Usage-derived relations**: `site-lift-v1` co-occurrence/lift edges computed from real submissions.
- **Public source-backed suggestions**: `/suggestions` (HTML form, no JS/account required) and `GET/POST /v1/suggestions`, `POST /v1/suggestions/:id/endorse`. Suggestions are append-only and publicly visible with their source URL and reason. Objective fields with verifiable provenance (homepage from same host; package id backed by a trusted registry; summary from the software's own homepage host) apply automatically. Subjective edits (tags, categories, relations, unattributed summaries) require 3 distinct pseudonymous contributor endorsements; optional pseudonyms are stored only as domain-separated hashes.
- **Operations-only `/admin` token**: rebuilds, demo seeding, automated catalog snapshot imports, abuse/security blocklists, stats and audit. No editorial override, no account system, no admin editing UI.

## Backups

`deploy/recce-backup.sh` + `deploy/recce-backup.service` + `deploy/recce-backup.timer` run a daily `pg_dump --format=custom`, validate the archive with `pg_restore --list`, keep 14 days in `/home/alvaro/services/recce-site/backups` (0700 dir, 0600 files). Install on thinkcentre with systemd and test restore on a scratch DB.

## Privacy model

No raw commands/arguments/titles/paths/env or hostnames are accepted. Only coarse bucket counts, tool ids, distro family, session type and random installation IDs are stored. Installation deletion cascades snapshots and triggers aggregate rebuild. pkgstats imports are inventory-only and excluded from usage/lift evidence; a package blocklist applies before storage and mirrors are ignored. IPs are used transiently for rate limiting; no analytics scripts or cookies.

## Run / test locally

```bash
export DATABASE_URL='postgres:///recce_test?host=/var/run/postgresql'
export RECCE_SEED_DEMO=1 RECCE_SITE_ADDR=127.0.0.1:8055
cargo test
cargo run --release
BASE=http://127.0.0.1:8055 RECCE_ADMIN_TOKEN=... ./scripts/e2e.sh
```

For the thinkcentre estate: build locally with `CARGO_TARGET_DIR` on local disk, `scp` the binary to `/home/alvaro/services/recce-site/recce-site`, install `deploy/recce-site.service` and `deploy/recce.nginx`, seed `/home/alvaro/services/recce-site/recce-site.env`, `systemctl enable --now recce-site`, and add a cloudflared ingress rule `recce.polarisocial.xyz -> http://localhost:8101` plus the proxied CNAME to the tunnel. External DNS/tunnel changes require a Cloudflare API token with DNS + tunnel config permissions.

## License

GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later). See `LICENSE`.
