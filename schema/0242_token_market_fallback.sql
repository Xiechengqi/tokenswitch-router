ALTER TABLE token_market_keys ADD COLUMN fallback_model TEXT;
ALTER TABLE token_market_orders ADD COLUMN requested_model TEXT;
