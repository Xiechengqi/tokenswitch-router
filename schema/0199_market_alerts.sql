-- Stock alerts across the three markets. A buyer records what they are
-- waiting for; the scanner watches the catalogs and notifies exactly once
-- after two consecutive matching rounds. Nothing is reserved or queued.
CREATE TABLE market_alerts (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    market TEXT NOT NULL CHECK (market IN ('token', 'share', 'client')),
    -- Canonical criteria JSON and its stable dedupe key. `criteria_key` folds
    -- away meaningless differences (a country makes a continent redundant).
    criteria_json TEXT NOT NULL,
    criteria_key TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('active', 'notified', 'cancelled', 'expired')),
    -- First matching scan; a second consecutive match fires the notification.
    matched_ms INTEGER,
    created_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    notified_ms INTEGER
) STRICT, WITHOUT ROWID;

-- One active alert per user, market and condition. Ended states never block
-- a fresh one, so "remind me again" is a new row with the same key.
CREATE UNIQUE INDEX market_alerts_active_unique
    ON market_alerts(user_id, market, criteria_key) WHERE status = 'active';

-- The scanner's only standing query: is there anything active at all.
CREATE INDEX market_alerts_scan ON market_alerts(status, expires_ms);
