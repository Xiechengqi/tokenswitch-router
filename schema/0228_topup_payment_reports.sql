-- Buyer-supplied references are hints, never gateway receipts.
ALTER TABLE market_topup_orders ADD COLUMN payment_report_reference TEXT;
ALTER TABLE market_topup_orders ADD COLUMN payment_reported_at TEXT;
ALTER TABLE market_topup_orders ADD COLUMN payment_report_count INTEGER
    CHECK (payment_report_count BETWEEN 1 AND 3);
ALTER TABLE market_topup_orders ADD COLUMN payment_report_ended_at TEXT;
ALTER TABLE market_topup_orders ADD COLUMN payment_report_result TEXT
    CHECK (payment_report_result IN ('credited', 'refunded', 'not_found'));
