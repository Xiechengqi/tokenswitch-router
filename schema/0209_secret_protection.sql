-- Absence means notify. No request content or recoverable key is stored.
CREATE TABLE secret_protection (
    user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    block INTEGER NOT NULL CHECK(block IN (0,1))
);

CREATE TABLE secret_exposures (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    masked TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    recipient TEXT NOT NULL,
    seller_id TEXT NOT NULL,
    seller TEXT NOT NULL,
    target TEXT NOT NULL,
    first_ms INTEGER NOT NULL,
    last_ms INTEGER NOT NULL,
    hits INTEGER NOT NULL DEFAULT 1,
    resolved INTEGER NOT NULL DEFAULT 0,
    UNIQUE(user_id, fingerprint, recipient, seller_id)
);
