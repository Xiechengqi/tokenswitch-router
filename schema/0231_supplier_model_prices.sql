-- Account-independent, exact supplier/model choices. Deleting a choice leaves
-- both its revision and its tariff readable for historical windows.
CREATE TABLE supplier_model_prices (
  supplier TEXT NOT NULL, model TEXT NOT NULL CHECK(model=lower(trim(model)) AND model<>''),
  kind TEXT NOT NULL CHECK(kind IN ('anchor','manual')), price_key TEXT NOT NULL,
  revision INTEGER NOT NULL, updated_ms INTEGER NOT NULL, updated_by TEXT NOT NULL,
  PRIMARY KEY(supplier,model)
) STRICT;
CREATE TABLE supplier_price_history (
  supplier TEXT NOT NULL, model TEXT NOT NULL, revision INTEGER NOT NULL,
  from_sec INTEGER NOT NULL, until_sec INTEGER, tariff_key TEXT NOT NULL,
  anchor TEXT, updated_by TEXT NOT NULL,
  PRIMARY KEY(supplier,model,revision)
) STRICT;
CREATE TABLE supplier_models (
  installation_id TEXT NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
  supplier TEXT NOT NULL, model TEXT NOT NULL, display_name TEXT,
  family_id TEXT NOT NULL, provider_type TEXT, fetched_ms INTEGER, stale INTEGER NOT NULL,
  PRIMARY KEY(installation_id,supplier,model)
) STRICT;
CREATE TABLE supplier_model_usage (
  supplier TEXT NOT NULL, model TEXT NOT NULL, day INTEGER NOT NULL, requests INTEGER NOT NULL,
  PRIMARY KEY(supplier,model,day)
) STRICT;
CREATE INDEX supplier_usage_day ON supplier_model_usage(day);
ALTER TABLE share_request_logs ADD COLUMN price_supplier TEXT;
ALTER TABLE share_usage_hours ADD COLUMN price_supplier TEXT;
CREATE TABLE supplier_price_state (
  id INTEGER PRIMARY KEY CHECK(id=1), backfilled INTEGER NOT NULL DEFAULT 0,
  published TEXT
) STRICT;
INSERT INTO supplier_price_state(id) VALUES(1);
-- The overlay is input to both v1 and v2 publication and to Share owner edits.
CREATE TABLE supplier_price_overlays (
  installation_id TEXT PRIMARY KEY REFERENCES installations(id) ON DELETE CASCADE,
  prices_json TEXT NOT NULL
) STRICT;

-- Only the supplier tariff can change on allocation. Keep the order's
-- commission, resource prices and all other admission terms frozen.
DROP TRIGGER token_market_supplier_terms;
CREATE TRIGGER token_market_supplier_terms BEFORE UPDATE OF terms_json ON token_market_orders
WHEN NEW.terms_json IS NOT OLD.terms_json AND (
    OLD.status='active' AND NEW.supplier IS NOT NULL AND NEW.supplier IS NOT OLD.supplier
    AND json_extract(NEW.terms_json,'$.price.resources') IS json_extract(OLD.terms_json,'$.price.resources')
    AND json_remove(NEW.terms_json,'$.coefficientPpm','$.priceKey','$.priceRevision','$.price')
      = json_remove(OLD.terms_json,'$.coefficientPpm','$.priceKey','$.priceRevision','$.price')
) IS NOT TRUE
BEGIN SELECT RAISE(ABORT,'admission terms are immutable'); END;
