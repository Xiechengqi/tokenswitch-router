-- Opt in per subscription. The Key owns the spending policy and its lifecycle.
ALTER TABLE share_daily_subscriptions ADD COLUMN overflow_key_id TEXT REFERENCES token_market_keys(id);
CREATE UNIQUE INDEX share_daily_overflow_key ON share_daily_subscriptions(overflow_key_id)
    WHERE overflow_key_id IS NOT NULL;

-- A replacement after revocation must still count today's earlier orders.
CREATE INDEX token_market_overflow_history ON token_market_audit(json_extract(details_json,'$.subscriptionId'))
    WHERE action='share_daily_overflow';
