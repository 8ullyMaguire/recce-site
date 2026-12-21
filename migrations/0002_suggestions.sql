-- Public, non-editorial collaborative catalog suggestions.
-- No admin editorial workflow: objective facts with verifiable provenance are
-- applied automatically; subjective facts become accepted only through public
-- community endorsement quorum. Every decision is recorded in audit_log.
CREATE TABLE IF NOT EXISTS catalog_suggestion (
    id BIGSERIAL PRIMARY KEY,
    software_id TEXT NOT NULL REFERENCES software(id) ON DELETE CASCADE,
    field TEXT NOT NULL CHECK (field IN ('summary','homepage','category','tag','package','relation')),
    value TEXT NOT NULL,
    source_url TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    contributor_hash TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','accepted','rejected')),
    provenance TEXT NOT NULL DEFAULT 'community',
    endorsement_count INTEGER NOT NULL DEFAULT 0,
    public_note TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_at TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS catalog_suggestion_software_idx ON catalog_suggestion(software_id, created_at DESC);
CREATE INDEX IF NOT EXISTS catalog_suggestion_status_idx ON catalog_suggestion(status, created_at DESC);

CREATE TABLE IF NOT EXISTS catalog_suggestion_endorsement (
    suggestion_id BIGINT NOT NULL REFERENCES catalog_suggestion(id) ON DELETE CASCADE,
    contributor_hash TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (suggestion_id, contributor_hash)
);
