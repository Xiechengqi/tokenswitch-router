CREATE TABLE token_market_avoided_sellers (
    buyer TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    seller TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (buyer, seller)
) WITHOUT ROWID;
