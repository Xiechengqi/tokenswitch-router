-- Only the outstanding offer lives here. Its history stays in online_client_events.
CREATE TABLE online_client_price_changes (
    lease_id TEXT PRIMARY KEY NOT NULL REFERENCES online_client_leases(id),
    price_minor INTEGER NOT NULL CHECK (price_minor BETWEEN 1 AND 100000000),
    proposed_at INTEGER NOT NULL,
    effective_sequence INTEGER NOT NULL CHECK (effective_sequence >= 2),
    version TEXT NOT NULL,
    agreed_at INTEGER
);
CREATE UNIQUE INDEX online_client_price_version ON online_client_price_changes(version);
