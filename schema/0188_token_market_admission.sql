-- Signed static evidence never comes from runtime presentation updates.
ALTER TABLE shares ADD COLUMN market_source_json TEXT;
CREATE TABLE token_market_verifications(
 id INTEGER PRIMARY KEY, share_id TEXT NOT NULL, installation TEXT NOT NULL,
 market TEXT NOT NULL, identity TEXT NOT NULL, owner TEXT NOT NULL,
 binding TEXT NOT NULL, consent TEXT NOT NULL, models TEXT NOT NULL CHECK(json_valid(models)),
 explanation TEXT NOT NULL, private_note TEXT NOT NULL, actor TEXT NOT NULL,
 operation TEXT NOT NULL, created_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL,
 retired_ms INTEGER, reason TEXT, UNIQUE(operation,share_id)
);
CREATE UNIQUE INDEX token_market_verification_head ON token_market_verifications(share_id)
 WHERE retired_ms IS NULL;
CREATE INDEX token_market_verification_history ON token_market_verifications(share_id,id DESC);
CREATE TABLE token_market_admission_changes(
 operation TEXT PRIMARY KEY, actor TEXT NOT NULL, digest TEXT NOT NULL,
 revision INTEGER NOT NULL, created_ms INTEGER NOT NULL
);
CREATE TRIGGER token_market_verification_deleted AFTER DELETE ON shares BEGIN
 UPDATE token_market_verifications SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER),reason='deleted'
 WHERE share_id=OLD.share_id AND retired_ms IS NULL;
END;
-- Keep legacy statistics separate from exact-source observations.
ALTER TABLE token_market_attempts ADD COLUMN admission_version INTEGER;
CREATE TABLE token_market_source_epoch(id INTEGER PRIMARY KEY CHECK(id=1), started_ms INTEGER NOT NULL);
INSERT INTO token_market_source_epoch VALUES(1,cast(unixepoch('subsec')*1000 AS INTEGER));
-- Only the first attempt holds the buyer's initial scope. Every signed
-- permission carries the rechecked subset at the instant of issue.
ALTER TABLE token_market_attempts ADD COLUMN initial_sources TEXT;
ALTER TABLE token_market_attempts ADD COLUMN permit_source TEXT;
