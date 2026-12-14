-- First observed milestone per rental. Never store addresses or credentials.
CREATE TABLE client_rental_onboarding (
    lease_id TEXT NOT NULL REFERENCES online_client_leases(id) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK(event IN ('ready','provider','load_failed')),
    occurred_at INTEGER NOT NULL,
    PRIMARY KEY (lease_id, event)
) WITHOUT ROWID;
