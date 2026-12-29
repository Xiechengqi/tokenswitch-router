-- Keep the closed order and its sealed inventory intact.
ALTER TABLE market_voucher_orders ADD COLUMN reopened_from TEXT REFERENCES market_voucher_orders(id);
CREATE UNIQUE INDEX market_voucher_reopened_once ON market_voucher_orders(reopened_from)
    WHERE reopened_from IS NOT NULL;

DROP TRIGGER market_voucher_order_terms;
CREATE TRIGGER market_voucher_order_terms BEFORE UPDATE OF id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,qr,created_at,deadline,created_ip,reopened_from ON market_voucher_orders
BEGIN SELECT RAISE(ABORT,'immutable voucher order terms'); END;
