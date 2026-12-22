-- Contract terms survive edits to unoccupied inventory. Existing orders
-- retain the protocol they were sold under.
ALTER TABLE share_market_seats ADD COLUMN plan_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE share_market_subscriptions ADD COLUMN plan_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE share_market_subscriptions ADD COLUMN rental_v2 INTEGER NOT NULL DEFAULT 0;
ALTER TABLE share_market_subscriptions ADD COLUMN quota_anchor TEXT;
ALTER TABLE share_market_subscriptions ADD COLUMN renewal_blocked INTEGER NOT NULL DEFAULT 0;

CREATE TABLE share_plan_changes (
    subscription_id TEXT PRIMARY KEY, seat_id TEXT NOT NULL UNIQUE,
    offer_revision INTEGER NOT NULL, period_id TEXT NOT NULL,
    requested_at TEXT NOT NULL
);
CREATE TABLE share_addon_orders (
    id TEXT PRIMARY KEY,
    subscription_id TEXT NOT NULL, share_id TEXT NOT NULL,
    entitlement_id TEXT NOT NULL, buyer_id TEXT NOT NULL,
    request_key TEXT NOT NULL, contract_id TEXT NOT NULL, period_id TEXT NOT NULL,
    operation_id TEXT NOT NULL UNIQUE, hold_id TEXT NOT NULL, request_json TEXT NOT NULL, debit_journal TEXT,
    price_minor INTEGER NOT NULL CHECK(price_minor>0),
    amount TEXT NOT NULL, unit TEXT NOT NULL CHECK(unit IN ('tokens','picos')),
    used TEXT NOT NULL DEFAULT '0', period_start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','active','failed','settled')),
    applied_ms INTEGER, refunded_units INTEGER, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
    UNIQUE(buyer_id,request_key)
);
CREATE INDEX share_addons_entitlement ON share_addon_orders(share_id, entitlement_id, status);
CREATE INDEX share_addons_period ON share_addon_orders(subscription_id,period_id);
CREATE INDEX share_addons_capacity ON share_addon_orders(share_id,end_ms);
CREATE TABLE share_rental_alerts (
    subscription_id TEXT NOT NULL, window_id TEXT NOT NULL, kind TEXT NOT NULL, sent_at TEXT NOT NULL,
    PRIMARY KEY(subscription_id,window_id,kind)
);

CREATE TRIGGER share_plan_release AFTER DELETE ON share_plan_changes BEGIN
    UPDATE share_market_seats SET status=CASE WHEN EXISTS(SELECT 1 FROM share_market_listings WHERE id=listing_id AND status='active') THEN 'available' ELSE 'disabled' END
    WHERE id=OLD.seat_id AND status='reserved' AND current_subscription_id IS NULL;
END;
CREATE TRIGGER share_plan_cancel AFTER UPDATE OF status,renewal_policy ON market_platform_contracts
WHEN NEW.product_kind='share' AND (NEW.status IN ('ending','ended') OR NEW.renewal_policy='manual') BEGIN
    DELETE FROM share_plan_changes WHERE subscription_id=NEW.product_ref;
END;
CREATE TRIGGER share_plan_revoke AFTER UPDATE OF status ON share_market_subscriptions
WHEN NEW.status IN ('released','revoke_pending','grant_failed') BEGIN
    DELETE FROM share_plan_changes WHERE subscription_id=NEW.id;
END;

-- A pack has its own liability. It must never be reconciled against the
-- period that funds the base subscription.
CREATE VIEW share_addon_finance_mismatches AS
SELECT o.id
FROM share_addon_orders o
LEFT JOIN market_wallet_holds h ON h.id=o.hold_id
LEFT JOIN market_delivery_slices d ON d.source_kind='share_addon' AND d.source_id=o.id
WHERE h.id IS NULL OR h.user_id!=o.buyer_id OR h.source_id!=o.id OR h.source_kind!='share_addon'
  OR h.amount_units!=o.price_minor*86400
  OR h.status!=CASE o.status WHEN 'pending' THEN 'active' WHEN 'failed' THEN 'released' ELSE 'captured' END
  OR h.remaining_units!=CASE o.status WHEN 'pending' THEN h.amount_units ELSE 0 END
  OR (o.debit_journal IS NOT NULL)!=(o.status IN ('active','settled'))
  OR COALESCE((SELECT SUM(signed_units) FROM market_journal_postings
        WHERE account_kind='unfulfilled' AND subject_id=o.id),0)
       !=CASE o.status WHEN 'active' THEN -h.amount_units ELSE 0 END
  OR (o.status='settled' AND (o.refunded_units IS NULL OR o.refunded_units<0
        OR COALESCE(d.amount_units,0)+o.refunded_units!=h.amount_units))
  OR (o.status!='settled' AND (d.id IS NOT NULL OR o.refunded_units IS NOT NULL))
  OR (d.id IS NOT NULL AND (d.contract_id!=o.contract_id OR d.period_id IS NOT o.period_id
        OR d.debit_journal_id IS NOT o.debit_journal));
