-- The last signed resource fetch supersedes any earlier search declaration.
ALTER TABLE installation_value_capabilities ADD COLUMN token_market_search_json TEXT
    CHECK(token_market_search_json IS NULL OR json_valid(token_market_search_json));
ALTER TABLE token_market_keys ADD COLUMN allow_web_search INTEGER NOT NULL DEFAULT 0
    CHECK(allow_web_search IN (0,1));
-- 0 absent, 1 key disabled, 2 unavailable on selected account, 3 sent.
ALTER TABLE token_market_orders ADD COLUMN search_state INTEGER NOT NULL DEFAULT 0
    CHECK(search_state BETWEEN 0 AND 3);
ALTER TABLE token_market_orders ADD COLUMN search_count INTEGER NOT NULL DEFAULT 0
    CHECK(search_count BETWEEN 0 AND 5);
