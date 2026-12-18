-- A successful request through a Share can stand in for the half-hour model
-- probe. The observation keeps the slot's epoch target (so existing epoch
-- joins keep working) and records what actually proved the Share healthy.
ALTER TABLE share_model_probe_observations
    ADD COLUMN evidence_kind TEXT NOT NULL DEFAULT 'probe'
        CHECK (evidence_kind IN ('probe', 'request'));

ALTER TABLE share_model_probe_observations
    ADD COLUMN evidence_source TEXT
        CHECK (evidence_source IS NULL OR evidence_source IN ('router_proxy', 'server_log'));

ALTER TABLE share_model_probe_observations
    ADD COLUMN evidence_request_id TEXT;

ALTER TABLE share_model_probe_observations
    ADD COLUMN evidence_app_type TEXT;

ALTER TABLE share_model_probe_observations
    ADD COLUMN evidence_model TEXT;

-- The probe observation a request-verified slot displaced: a failed probe the
-- request overrode, or a probe that finished after the request closed the
-- slot. Retention keeps it as history; it still marks the epoch as probed.
ALTER TABLE share_model_health_slots
    ADD COLUMN superseded_observation_id TEXT;

-- Latest successes per Share for the cold-start display (1–2 yellow, 3 green
-- within 65 minutes). scope_key is the open probe epoch, or the Share config
-- revision when the Share has no executable probe; a new scope resets it.
CREATE TABLE share_request_health_evidence (
    share_id TEXT PRIMARY KEY REFERENCES shares(share_id) ON DELETE CASCADE,
    scope_key TEXT NOT NULL CHECK (scope_key != ''),
    success_times_json TEXT NOT NULL DEFAULT '[]',
    last_success_at INTEGER NOT NULL CHECK (last_success_at >= 0),
    last_request_id TEXT NOT NULL,
    last_app_type TEXT,
    last_model TEXT,
    last_source TEXT NOT NULL CHECK (last_source IN ('router_proxy', 'server_log')),
    warmed_at INTEGER CHECK (warmed_at IS NULL OR warmed_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= 0)
);
