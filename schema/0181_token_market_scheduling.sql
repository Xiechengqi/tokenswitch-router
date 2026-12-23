-- Keep the original order ceiling across a replacement, even if a Key is edited.
ALTER TABLE token_market_keys ADD COLUMN max_coefficient_ppm INTEGER
    CHECK(max_coefficient_ppm BETWEEN 1 AND 100000000);
ALTER TABLE token_market_orders ADD COLUMN max_coefficient_ppm INTEGER
    CHECK(max_coefficient_ppm BETWEEN 1 AND 100000000);
CREATE TRIGGER token_market_preserve_ceiling BEFORE UPDATE OF max_coefficient_ppm ON token_market_orders
BEGIN SELECT RAISE(ABORT,'order price ceiling is immutable'); END;

-- Existing bindings predate delivery confirmation. They cannot vouch for
-- the origin of encrypted reasoning.

ALTER TABLE token_market_sessions ADD COLUMN confirmed_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE token_market_sessions ADD COLUMN input_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE token_market_sessions ADD COLUMN input_hash TEXT NOT NULL DEFAULT '';

ALTER TABLE token_market_attempts ADD COLUMN decision_json TEXT CHECK(json_valid(decision_json) OR decision_json IS NULL);
ALTER TABLE token_market_attempts ADD COLUMN effect TEXT;
ALTER TABLE token_market_attempts ADD COLUMN retry_at_ms INTEGER;
ALTER TABLE token_market_attempts ADD COLUMN retry_safe INTEGER;
CREATE INDEX token_market_recent_quality ON token_market_attempts(pool,model,seq DESC);
CREATE INDEX token_market_attempts_recent ON token_market_attempts(started_ms);
CREATE INDEX token_market_active_rests ON token_market_circuits(until_ms) WHERE failures=0 AND until_ms>0;

-- These short-lived hints never grant a slot or identify the upstream account.
CREATE TABLE token_market_capacity (
    pool TEXT NOT NULL, installation TEXT NOT NULL, share_id TEXT NOT NULL,
    revision INTEGER NOT NULL, observed_ms INTEGER NOT NULL,
    occupied INTEGER NOT NULL CHECK(occupied>=0), slots INTEGER NOT NULL CHECK(slots>0),
    PRIMARY KEY(pool,installation,share_id)
);
CREATE INDEX token_market_capacity_expiry ON token_market_capacity(observed_ms);

-- Pre-admission failures have no order. Keep only anonymous minute counters.
CREATE TABLE token_market_refusals (
    minute INTEGER NOT NULL, model TEXT NOT NULL, reason TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY(minute,model,reason)
);
