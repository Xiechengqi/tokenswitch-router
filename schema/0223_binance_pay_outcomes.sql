-- A correction has its own frozen amounts, receipt and manual credit journal.
-- It never reserves a Binance payment slot.
ALTER TABLE market_topup_orders ADD COLUMN corrects_order_id TEXT
    REFERENCES market_topup_orders(id) CHECK (corrects_order_id != id);
CREATE UNIQUE INDEX uq_market_topup_correction ON market_topup_orders(corrects_order_id)
    WHERE corrects_order_id IS NOT NULL;
CREATE TRIGGER trg_market_topup_correction_immutable
BEFORE UPDATE OF corrects_order_id ON market_topup_orders
WHEN NEW.corrects_order_id IS NOT OLD.corrects_order_id
BEGIN SELECT RAISE(ABORT, 'top-up correction link is immutable'); END;

-- Gateway cost is separate from the buyer's maintenance fee. Only a matching
-- quote version can identify the original cost settings on a legacy order.
ALTER TABLE market_binance_pay_orders ADD COLUMN cost_rate_bps INTEGER
    CHECK (cost_rate_bps BETWEEN 0 AND 10000);
ALTER TABLE market_binance_pay_orders ADD COLUMN fixed_cost_minor INTEGER
    CHECK (fixed_cost_minor >= 0);
UPDATE market_binance_pay_orders AS b SET (cost_rate_bps, fixed_cost_minor) = (
    SELECT s.fee_rate_bps, s.fixed_fee_minor
    FROM market_topup_orders o JOIN market_topup_quotes q ON q.id = o.quote_id
    JOIN market_payment_channel_settings s ON s.channel_id = o.channel_id
        AND s.version = q.channel_settings_version
    WHERE o.id = b.order_id
);
CREATE TRIGGER trg_market_binance_cost_immutable
BEFORE UPDATE OF cost_rate_bps, fixed_cost_minor ON market_binance_pay_orders
BEGIN SELECT RAISE(ABORT, 'Binance cost settings are immutable'); END;

ALTER TABLE market_binance_pay_transfers ADD COLUMN outcome TEXT
    CHECK (outcome IN ('credited_received', 'refunded'));
ALTER TABLE market_binance_pay_transfers ADD COLUMN outcome_reference TEXT;
ALTER TABLE market_binance_pay_transfers ADD COLUMN outcome_at TEXT CHECK (
    (outcome IS NULL AND outcome_reference IS NULL AND outcome_at IS NULL)
    OR (outcome IS NOT NULL AND outcome_at IS NOT NULL AND order_id IS NOT NULL
        AND outcome_reference IS NOT NULL AND (
            (outcome = 'credited_received' AND status = 'matched' AND outcome_reference = order_id)
            OR (outcome = 'refunded' AND status = 'ignored'
                AND length(outcome_reference) BETWEEN 1 AND 64
                AND outcome_reference NOT GLOB '*[^A-Za-z0-9-]*')
        ))
);
CREATE TRIGGER trg_market_binance_outcome_immutable
BEFORE UPDATE ON market_binance_pay_transfers WHEN OLD.outcome IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'Binance transfer outcome is immutable'); END;
CREATE INDEX idx_market_binance_transfer_order ON market_binance_pay_transfers(order_id, status);
