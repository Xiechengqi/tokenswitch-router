-- These are private seller instructions. Never put them into public grants,
-- Client descriptors, pool keys or the buyer's order projection.
CREATE TABLE token_market_schedule_versions(
 operation TEXT PRIMARY KEY, share_id TEXT NOT NULL, revision INTEGER NOT NULL,
 installation TEXT NOT NULL, market TEXT NOT NULL, owner TEXT NOT NULL, seller TEXT NOT NULL, pool TEXT NOT NULL,
 plan_json TEXT NOT NULL, tzdb TEXT NOT NULL, rule_version INTEGER NOT NULL,
 fingerprint TEXT NOT NULL, grant_edit INTEGER NOT NULL, created_ms INTEGER NOT NULL,
 applied_ms INTEGER, superseded_ms INTEGER, retired_ms INTEGER,
 UNIQUE(share_id,revision)
);
CREATE TABLE token_market_schedules(
 share_id TEXT PRIMARY KEY, revision INTEGER NOT NULL, digest TEXT NOT NULL
);
CREATE TRIGGER token_market_schedule_retired AFTER DELETE ON shares BEGIN
 UPDATE token_market_schedule_versions SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER)
 WHERE share_id=OLD.share_id AND retired_ms IS NULL;
 DELETE FROM token_market_schedules WHERE share_id=OLD.share_id;
END;
ALTER TABLE token_market_attempts ADD COLUMN schedule_revision INTEGER;
ALTER TABLE token_market_attempts ADD COLUMN window_start_ms INTEGER;
ALTER TABLE token_market_attempts ADD COLUMN window_end_ms INTEGER;
ALTER TABLE token_market_attempts ADD COLUMN permit_deadline_ms INTEGER;
ALTER TABLE token_market_attempts ADD COLUMN order_deadline_ms INTEGER;
CREATE INDEX token_market_seller_in_flight ON token_market_attempts(seller,share_id)
 WHERE finished_ms IS NULL;
