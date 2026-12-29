-- Existing listings and paid periods keep their original permissions.
ALTER TABLE share_daily_offers ADD COLUMN allow_web_search INTEGER NOT NULL DEFAULT 0 CHECK (allow_web_search IN (0, 1));
ALTER TABLE share_daily_subscriptions ADD COLUMN allow_web_search INTEGER NOT NULL DEFAULT 0 CHECK (allow_web_search IN (0, 1));
ALTER TABLE share_daily_quotes ADD COLUMN web_search_price_picos TEXT;
-- NULL means the Client did not negotiate dailyWebSearchV1.
ALTER TABLE share_daily_clients ADD COLUMN web_search_json TEXT;
