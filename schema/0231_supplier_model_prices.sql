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
  bindings INTEGER NOT NULL DEFAULT 0, published INTEGER NOT NULL DEFAULT -1
) STRICT;
INSERT INTO supplier_price_state(id) VALUES(1);
-- The overlay is input to both v1 and v2 publication and to Share owner edits.
CREATE TABLE supplier_price_overlays (
  installation_id TEXT PRIMARY KEY REFERENCES installations(id) ON DELETE CASCADE,
  prices_json TEXT NOT NULL
) STRICT;

CREATE TRIGGER supplier_binding_added AFTER INSERT ON shares BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_binding_removed AFTER DELETE ON shares BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_binding_changed AFTER UPDATE OF bindings_json,app_providers_json,market_source_json,app_type,provider_id ON shares
WHEN OLD.bindings_json IS NOT NEW.bindings_json OR OLD.app_providers_json IS NOT NEW.app_providers_json
     OR OLD.market_source_json IS NOT NEW.market_source_json OR OLD.app_type IS NOT NEW.app_type
     OR OLD.provider_id IS NOT NEW.provider_id
BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;

-- Only membership changes can affect a global name. A hot model should
-- never cause a publication on every receipt, or even on every new day.
CREATE TRIGGER supplier_usage_added AFTER INSERT ON supplier_model_usage
WHEN NOT EXISTS (SELECT 1 FROM supplier_model_usage
                 WHERE supplier=NEW.supplier AND model=NEW.model AND day<>NEW.day)
BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_usage_removed AFTER DELETE ON supplier_model_usage
WHEN NOT EXISTS (SELECT 1 FROM supplier_model_usage
                 WHERE supplier=OLD.supplier AND model=OLD.model)
BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_product_added AFTER INSERT ON token_market_products WHEN NEW.enabled BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_product_removed AFTER DELETE ON token_market_products WHEN OLD.enabled BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
CREATE TRIGGER supplier_product_changed AFTER UPDATE OF sources_json,enabled,model ON token_market_products
WHEN OLD.enabled<>NEW.enabled OR OLD.model<>NEW.model OR OLD.sources_json<>NEW.sources_json
BEGIN
  UPDATE supplier_price_state SET bindings=bindings+1;
END;
