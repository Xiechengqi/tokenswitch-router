-- A replacement waits beside the listing it replaces. The Client's answer
-- decides which one stays, so a refused edit never ends a sale.
DROP INDEX token_market_listing_head;
CREATE UNIQUE INDEX token_market_listing_head ON token_market_listings(share_id)
 WHERE retired_ms IS NULL AND applied_ms IS NOT NULL;
CREATE UNIQUE INDEX token_market_listing_draft ON token_market_listings(share_id)
 WHERE retired_ms IS NULL AND applied_ms IS NULL;
-- Offers the seller saw and left out. "Follow new models" never adds them.
ALTER TABLE token_market_listings ADD COLUMN declined TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(declined));
-- Why a listing ended, for the seller.
ALTER TABLE token_market_listings ADD COLUMN reason TEXT;
CREATE INDEX token_market_listing_history ON token_market_listings(share_id,created_ms DESC);
-- A source verification no longer depends on when a listing expires.
DROP INDEX token_market_listing_expiries;
CREATE TRIGGER token_market_listing_refused AFTER UPDATE OF status ON share_edit_requests
 WHEN NEW.status IN ('rejected','cancelled') BEGIN
 UPDATE token_market_listings SET retired_ms=cast(unixepoch('subsec')*1000 AS INTEGER),reason='rejected'
 WHERE operation=NEW.id AND retired_ms IS NULL AND applied_ms IS NULL;
END;
