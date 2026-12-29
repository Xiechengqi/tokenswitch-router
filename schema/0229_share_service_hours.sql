CREATE TABLE share_service_hours (
    share_id TEXT NOT NULL,
    hour_ms INTEGER NOT NULL,
    caller TEXT NOT NULL CHECK (caller <> '' AND caller = lower(trim(caller))),
    served INTEGER NOT NULL DEFAULT 0 CHECK (served >= 0),
    limited INTEGER NOT NULL DEFAULT 0 CHECK (limited >= 0),
    failed INTEGER NOT NULL DEFAULT 0 CHECK (failed >= 0),
    skipped INTEGER NOT NULL DEFAULT 0 CHECK (skipped >= 0),
    PRIMARY KEY (share_id, hour_ms, caller)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_share_service_hours_hour ON share_service_hours(hour_ms);
