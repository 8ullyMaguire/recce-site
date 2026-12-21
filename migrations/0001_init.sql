-- recce site schema (Postgres). Idempotent; applied at boot.
CREATE TABLE IF NOT EXISTS installations (
    id TEXT PRIMARY KEY,
    token_hash TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen TIMESTAMPTZ NOT NULL DEFAULT now(),
    consent_version INT NOT NULL DEFAULT 1,
    client_version TEXT,
    distro_family TEXT,
    session TEXT,
    revoked_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS snapshots (
    id TEXT PRIMARY KEY,
    installation_id TEXT NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
    snapshot_id TEXT NOT NULL,
    day TEXT NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    window_start TEXT,
    window_end TEXT,
    catalog_version TEXT,
    coverage_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    client_version TEXT,
    source TEXT NOT NULL DEFAULT 'recce',
    UNIQUE(installation_id, snapshot_id)
);
CREATE INDEX IF NOT EXISTS idx_snapshots_inst_day ON snapshots(installation_id, day);
CREATE INDEX IF NOT EXISTS idx_snapshots_day ON snapshots(day);
CREATE INDEX IF NOT EXISTS idx_snapshots_source_day ON snapshots(source, day);

CREATE TABLE IF NOT EXISTS snapshot_tools (
    snapshot_id TEXT NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
    software_id TEXT NOT NULL,
    runs_bucket INT NOT NULL DEFAULT 0,
    focus_bucket INT NOT NULL DEFAULT 0,
    manager TEXT,
    source TEXT NOT NULL DEFAULT 'recce',
    PRIMARY KEY(snapshot_id, software_id)
);
CREATE INDEX IF NOT EXISTS idx_snapshot_tools_sw ON snapshot_tools(software_id);

CREATE TABLE IF NOT EXISTS software (
    id TEXT PRIMARY KEY,
    slug TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    categories JSONB NOT NULL DEFAULT '[]'::jsonb,
    tags JSONB NOT NULL DEFAULT '[]'::jsonb,
    homepage TEXT NOT NULL DEFAULT '',
    license TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL DEFAULT 'cli',
    status TEXT NOT NULL DEFAULT 'active',
    install_hint TEXT NOT NULL DEFAULT '',
    fit_source TEXT NOT NULL DEFAULT 'native',
    exec_name TEXT NOT NULL DEFAULT '',
    package TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS software_alias (
    software_id TEXT NOT NULL REFERENCES software(id) ON DELETE CASCADE,
    manager TEXT NOT NULL DEFAULT '',
    package_name TEXT NOT NULL DEFAULT '',
    desktop_id TEXT NOT NULL DEFAULT '',
    external_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(software_id, manager, package_name)
);

CREATE TABLE IF NOT EXISTS software_relation (
    from_id TEXT NOT NULL REFERENCES software(id) ON DELETE CASCADE,
    to_id TEXT NOT NULL REFERENCES software(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    weight DOUBLE PRECISION NOT NULL DEFAULT 1.0,
    provenance TEXT NOT NULL DEFAULT 'builtin',
    PRIMARY KEY(from_id, to_id, kind)
);

CREATE TABLE IF NOT EXISTS usage_daily (
    day TEXT NOT NULL,
    software_id TEXT NOT NULL REFERENCES software(id) ON DELETE CASCADE,
    devices BIGINT NOT NULL DEFAULT 0,
    runs_bucket_sum BIGINT NOT NULL DEFAULT 0,
    focus_bucket_sum BIGINT NOT NULL DEFAULT 0,
    stack_count BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY(day, software_id)
);

CREATE TABLE IF NOT EXISTS stack_cooccurrence (
    context TEXT NOT NULL,
    a TEXT NOT NULL,
    b TEXT NOT NULL,
    observed BIGINT NOT NULL,
    expected DOUBLE PRECISION NOT NULL,
    support BIGINT NOT NULL,
    lift DOUBLE PRECISION NOT NULL,
    ci_low DOUBLE PRECISION NOT NULL,
    computed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY(context, a, b)
);

CREATE TABLE IF NOT EXISTS lift_edges (
    context TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '*',
    candidate TEXT NOT NULL,
    observed BIGINT NOT NULL,
    expected DOUBLE PRECISION NOT NULL,
    support BIGINT NOT NULL,
    lift DOUBLE PRECISION NOT NULL,
    ci_low DOUBLE PRECISION NOT NULL,
    algorithm TEXT NOT NULL DEFAULT 'site-lift-v1',
    computed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY(context, subject, candidate)
);

CREATE TABLE IF NOT EXISTS recommendation_events (
    day TEXT NOT NULL,
    software_id TEXT NOT NULL,
    cohort_hash TEXT NOT NULL DEFAULT '',
    impressions INT NOT NULL DEFAULT 0,
    accepted INT NOT NULL DEFAULT 0,
    dismissed INT NOT NULL DEFAULT 0,
    kept INT NOT NULL DEFAULT 0,
    PRIMARY KEY(day, software_id, cohort_hash)
);

CREATE TABLE IF NOT EXISTS feedback_events (
    id BIGSERIAL PRIMARY KEY,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    day TEXT NOT NULL,
    installation_hash TEXT NOT NULL,
    software_id TEXT NOT NULL,
    outcome TEXT NOT NULL,
    context TEXT,
    position INT,
    algorithm_version TEXT,
    payload_json JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE TABLE IF NOT EXISTS catalog_snapshots (
    version TEXT PRIMARY KEY,
    retrieved_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    hash TEXT NOT NULL,
    source TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS source_coverage (
    source TEXT NOT NULL,
    day TEXT NOT NULL,
    installations BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY(source, day)
);

CREATE TABLE IF NOT EXISTS pkgstats_blocklist (
    pattern TEXT PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS contexts (
    slug TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    description TEXT NOT NULL,
    definition_json JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE TABLE IF NOT EXISTS audit_log (
    id BIGSERIAL PRIMARY KEY,
    ts TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor TEXT NOT NULL DEFAULT 'system',
    action TEXT NOT NULL,
    detail_json JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE TABLE IF NOT EXISTS site_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
