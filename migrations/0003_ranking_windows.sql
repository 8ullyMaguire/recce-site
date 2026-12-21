-- Multi-window lift edges and outcome-weighted ranking.
ALTER TABLE lift_edges ADD COLUMN IF NOT EXISTS window_days INTEGER NOT NULL DEFAULT 30;
ALTER TABLE lift_edges ADD COLUMN IF NOT EXISTS outcome_weight DOUBLE PRECISION NOT NULL DEFAULT 1.0;
ALTER TABLE lift_edges ADD COLUMN IF NOT EXISTS outcome_lift DOUBLE PRECISION NOT NULL DEFAULT 1.0;
ALTER TABLE lift_edges DROP CONSTRAINT IF EXISTS lift_edges_pkey;
ALTER TABLE lift_edges ADD CONSTRAINT lift_edges_pkey PRIMARY KEY (context, subject, candidate, window_days);
CREATE INDEX IF NOT EXISTS lift_edges_window_idx ON lift_edges(window_days, context, ci_low DESC);
