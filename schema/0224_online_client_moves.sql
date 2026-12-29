-- Retain receipts after lease cleanup. No portable data, capability tokens or error text.
CREATE TABLE online_client_moves (
    id TEXT PRIMARY KEY,
    buyer_id TEXT NOT NULL,
    old_lease_id TEXT REFERENCES online_client_leases(id),
    new_lease_id TEXT NOT NULL REFERENCES online_client_leases(id),
    from_backup INTEGER NOT NULL CHECK(from_backup IN (0,1)),
    state TEXT NOT NULL CHECK(state IN ('holding','importing','retrying','activating','syncing',
        'restoring','cleanup','completed','cancelled','failed')),
    receipt_json TEXT,
    error_code TEXT,
    created_at INTEGER NOT NULL,
    held_at INTEGER,
    imported_at INTEGER,
    activated_at INTEGER,
    restored_at INTEGER,
    finished_at INTEGER,
    next_attempt INTEGER NOT NULL DEFAULT 0,
    CHECK(old_lease_id IS NULL OR old_lease_id <> new_lease_id)
);
CREATE UNIQUE INDEX online_client_moves_old ON online_client_moves(old_lease_id) WHERE finished_at IS NULL;
CREATE UNIQUE INDEX online_client_moves_new ON online_client_moves(new_lease_id) WHERE finished_at IS NULL;
CREATE INDEX online_client_moves_due ON online_client_moves(next_attempt) WHERE finished_at IS NULL;
CREATE INDEX online_client_moves_buyer ON online_client_moves(buyer_id,created_at DESC);
