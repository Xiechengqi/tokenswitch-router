-- One first occurrence per rental and interaction, never credentials or payloads.
CREATE TABLE share_rental_onboarding (
    subscription_id TEXT NOT NULL REFERENCES share_market_subscriptions(id) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK(event IN ('opened','address_copied','key_copied','load_failed')),
    occurred_at TEXT NOT NULL,
    PRIMARY KEY (subscription_id, event)
) WITHOUT ROWID;
