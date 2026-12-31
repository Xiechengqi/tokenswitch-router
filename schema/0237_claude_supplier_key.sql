-- A billing key change must not queue another Share protection check.
-- Restore the 0165 trigger in the same migration transaction.
DROP TRIGGER queue_share_usage_revision;
UPDATE share_request_logs INDEXED BY idx_share_request_logs_created_at
SET price_supplier='claude_oauth'
WHERE created_at>=unixepoch()-60*86400 AND price_supplier='official_oauth';
CREATE TRIGGER queue_share_usage_revision AFTER UPDATE ON share_request_logs
WHEN NEW.is_health_check=0 AND NEW.user_email IS NOT NULL
BEGIN
    UPDATE share_protection SET dirty=1 WHERE share_id=NEW.share_id AND enabled=1 AND dirty=0;
END;

UPDATE share_usage_hours SET price_supplier='claude_oauth' WHERE price_supplier='official_oauth';

INSERT INTO supplier_model_usage(supplier,model,day,requests)
SELECT 'claude_oauth',model,day,requests FROM supplier_model_usage WHERE supplier='official_oauth'
ON CONFLICT(supplier,model,day) DO UPDATE SET requests=requests+excluded.requests;
DELETE FROM supplier_model_usage WHERE supplier='official_oauth';

-- Keep the canonical discovery row when both keys listed the same model.
UPDATE OR IGNORE supplier_models SET supplier='claude_oauth' WHERE supplier='official_oauth';
DELETE FROM supplier_models WHERE supplier='official_oauth';
-- The picker prefers this display ID to the supplier key.
UPDATE supplier_models SET provider_type='claude_oauth'
WHERE supplier='claude_oauth' AND provider_type='official_oauth';

-- Decide ownership by the entire history, including settings restored to auto.
UPDATE OR IGNORE supplier_model_prices SET supplier='claude_oauth'
WHERE supplier='official_oauth'
  AND model NOT IN (SELECT model FROM supplier_price_history WHERE supplier='claude_oauth');
DELETE FROM supplier_model_prices WHERE supplier='official_oauth';
UPDATE supplier_price_history SET supplier='claude_oauth'
WHERE supplier='official_oauth'
  AND model NOT IN (SELECT model FROM supplier_price_history WHERE supplier='claude_oauth');

-- Only conflicts remain. As in supplier::edit, a tariff must span at least one second.
UPDATE supplier_price_history SET until_sec=unixepoch()
WHERE supplier='official_oauth' AND until_sec IS NULL;
UPDATE model_price_catalog AS c SET effective_to=max(h.until_sec,c.effective_from+1)
FROM supplier_price_history AS h
WHERE h.supplier='official_oauth' AND h.tariff_key=c.price_key AND c.effective_to IS NULL;
