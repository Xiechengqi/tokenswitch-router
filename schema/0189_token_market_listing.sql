-- Explicit seller scope. No grant, legacy marker or heartbeat can create a listing.
CREATE TABLE token_market_listings (
    operation TEXT PRIMARY KEY, share_id TEXT NOT NULL, installation TEXT NOT NULL,
    owner TEXT NOT NULL, seller TEXT NOT NULL, market TEXT NOT NULL, pool TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(json_valid(scope)), created_ms INTEGER NOT NULL,
    grant_revision INTEGER, consent TEXT, expires_ms INTEGER, applied_ms INTEGER, retired_ms INTEGER
);
CREATE UNIQUE INDEX token_market_listing_head ON token_market_listings(share_id) WHERE retired_ms IS NULL;
-- A replacement confirmed by the seller before expiry is continuous.
-- Keep actual expiry events, including after a later listing replaces the row.
CREATE INDEX token_market_listing_expiries ON token_market_listings(share_id,expires_ms)
 WHERE applied_ms IS NOT NULL AND expires_ms IS NOT NULL AND (retired_ms IS NULL OR retired_ms>=expires_ms);
CREATE TRIGGER token_market_listing_deleted AFTER DELETE ON shares BEGIN
 UPDATE token_market_listings SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER) WHERE share_id=OLD.share_id AND retired_ms IS NULL;
END;
-- Keep supplier and product price storage independent of API permissions.
CREATE TABLE token_market_api_rules (
    model TEXT PRIMARY KEY, rules TEXT NOT NULL CHECK(json_valid(rules))
);
ALTER TABLE token_market_orders ADD COLUMN api TEXT NOT NULL DEFAULT 'responses' CHECK(api IN ('responses','messages','chat','gemini'));
CREATE TRIGGER token_market_order_api_immutable BEFORE UPDATE OF api ON token_market_orders
BEGIN SELECT RAISE(ABORT,'order API is immutable'); END;
ALTER TABLE token_market_availability RENAME TO token_market_availability_v1;
CREATE TABLE token_market_availability (
    minute INTEGER NOT NULL, model TEXT NOT NULL, supplier TEXT NOT NULL,
    pools INTEGER NOT NULL, busy INTEGER NOT NULL, api TEXT NOT NULL,
    PRIMARY KEY(minute,model,supplier,api)
);
INSERT INTO token_market_availability SELECT *, 'responses' FROM token_market_availability_v1;
DROP TABLE token_market_availability_v1;
CREATE INDEX token_market_availability_model ON token_market_availability(model,supplier,api,minute);
-- Owner designations precede consent. Keep old verification records and
-- proof fields for audit, but never activate a previous approval on upgrade.
DROP TRIGGER token_market_verification_deleted;
ALTER TABLE token_market_verifications RENAME TO token_market_verifications_v1;
CREATE TABLE token_market_verifications(
 id INTEGER PRIMARY KEY, share_id TEXT NOT NULL, installation TEXT NOT NULL,
 market TEXT NOT NULL, identity TEXT NOT NULL, owner TEXT NOT NULL,
 binding TEXT NOT NULL, consent TEXT, models TEXT NOT NULL CHECK(json_valid(models)),
 explanation TEXT NOT NULL, private_note TEXT NOT NULL, actor TEXT NOT NULL,
 operation TEXT NOT NULL, created_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL,
 retired_ms INTEGER, reason TEXT, apis TEXT NOT NULL DEFAULT '["responses"]' CHECK(json_valid(apis)), UNIQUE(operation,share_id)
);
INSERT INTO token_market_verifications SELECT *, '["responses"]' FROM token_market_verifications_v1;
DROP TABLE token_market_verifications_v1;
UPDATE token_market_verifications SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER),reason='listing_required' WHERE retired_ms IS NULL;
CREATE UNIQUE INDEX token_market_verification_head ON token_market_verifications(share_id) WHERE retired_ms IS NULL;
CREATE INDEX token_market_verification_history ON token_market_verifications(share_id,id DESC);
CREATE TRIGGER token_market_verification_deleted AFTER DELETE ON shares BEGIN
 UPDATE token_market_verifications SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER),reason='deleted'
 WHERE share_id=OLD.share_id AND retired_ms IS NULL;
END;
