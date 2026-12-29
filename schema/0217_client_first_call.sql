CREATE TABLE client_rental_onboarding_new (
    lease_id TEXT NOT NULL REFERENCES online_client_leases(id) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK(event IN ('ready','provider','load_failed','connected','called')),
    occurred_at INTEGER NOT NULL,
    PRIMARY KEY (lease_id, event)
) WITHOUT ROWID;
INSERT INTO client_rental_onboarding_new SELECT * FROM client_rental_onboarding;
DROP TABLE client_rental_onboarding;
ALTER TABLE client_rental_onboarding_new RENAME TO client_rental_onboarding;

-- Each bound Share needs only one seek, even after a long run of failed calls.
CREATE INDEX client_first_call ON share_request_logs(share_id,user_email COLLATE NOCASE,created_at)
    WHERE is_health_check=0 AND status_code BETWEEN 200 AND 299;
