-- A returned payment closes the original order without posting to the wallet.
ALTER TABLE market_topup_orders ADD COLUMN refund_reference TEXT;
ALTER TABLE market_topup_orders ADD COLUMN refunded_at TEXT CHECK (
    (refund_reference IS NULL AND refunded_at IS NULL)
    OR (refund_reference IS NOT NULL AND refunded_at IS NOT NULL
        AND length(refund_reference) BETWEEN 1 AND 128
        AND refund_reference NOT GLOB '*[^A-Za-z0-9_-]*'
        AND status = 'expired' AND credited_journal_id IS NULL AND corrects_order_id IS NULL)
);
CREATE TRIGGER trg_market_topup_refund_immutable
BEFORE UPDATE OF refund_reference, refunded_at ON market_topup_orders
WHEN OLD.refunded_at IS NOT NULL OR OLD.status = 'credited' OR OLD.credited_journal_id IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'invalid top-up refund change'); END;

-- Keep only the count for the buyer, never the unverified transfer or its amount.
ALTER TABLE market_topup_orders ADD COLUMN gateway_confirmations INTEGER
    CHECK (gateway_confirmations >= 0);

-- As with Binance Pay, reconstruct historical costs only from the quoted version.
ALTER TABLE market_topup_orders ADD COLUMN cost_rate_bps INTEGER
    CHECK (cost_rate_bps BETWEEN 0 AND 10000);
ALTER TABLE market_topup_orders ADD COLUMN fixed_cost_minor INTEGER
    CHECK (fixed_cost_minor >= 0);
UPDATE market_topup_orders AS o SET (cost_rate_bps, fixed_cost_minor) = (
    SELECT s.fee_rate_bps, s.fixed_fee_minor
    FROM market_topup_quotes q JOIN market_payment_channel_settings s
        ON s.channel_id = o.channel_id AND s.version = q.channel_settings_version
    WHERE q.id = o.quote_id
) WHERE channel_id IN (SELECT id FROM market_payment_channels WHERE gateway_kind = 'dujiaopay');
CREATE TRIGGER trg_market_topup_cost_immutable
BEFORE UPDATE OF cost_rate_bps, fixed_cost_minor ON market_topup_orders
BEGIN SELECT RAISE(ABORT, 'top-up cost settings are immutable'); END;
