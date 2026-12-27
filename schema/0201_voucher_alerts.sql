-- Vouchers join the existing stock alerts as the fourth market. Rebuild the
-- table only to widen the market CHECK; every waiting buyer and scan state is
-- copied unchanged.
CREATE TABLE market_alerts_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    market TEXT NOT NULL CHECK (market IN ('token', 'share', 'client', 'voucher')),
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

INSERT INTO market_alerts_new (
    id, user_id, market, criteria_json, criteria_key, status,
    matched_ms, created_ms, expires_ms, notified_ms
)
SELECT id, user_id, market, criteria_json, criteria_key, status,
       matched_ms, created_ms, expires_ms, notified_ms
FROM market_alerts;

DROP TABLE market_alerts;
ALTER TABLE market_alerts_new RENAME TO market_alerts;

-- One active alert per user, market and condition. Ended states never block
-- a fresh one, so "remind me again" is a new row with the same key.
CREATE UNIQUE INDEX market_alerts_active_unique
    ON market_alerts(user_id, market, criteria_key) WHERE status = 'active';

-- The scanner's only standing query: is there anything active at all.
CREATE INDEX market_alerts_scan ON market_alerts(status, expires_ms);
