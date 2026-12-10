-- A Client about to open public free access reserves the Share first. While
-- the reservation is unexpired, Share Market cannot list or reopen the Share,
-- and nothing is published until the Client syncs its committed descriptor.
CREATE TABLE share_free_access_intents (
    share_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    intent_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (share_id, installation_id)
);

CREATE INDEX share_free_access_intents_expiry ON share_free_access_intents(expires_at);

CREATE TABLE share_subdomain_intents (
    share_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    label TEXT NOT NULL UNIQUE,
    intent_id TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (share_id, installation_id)
);

CREATE INDEX share_subdomain_intents_expiry ON share_subdomain_intents(expires_at);

-- A settings operationId the Dashboard gave up on. A later PATCH that carries
-- the same operationId is refused instead of landing after "not saved".
CREATE TABLE share_settings_edit_tombstones (
    edit_id TEXT NOT NULL,
    share_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (share_id, edit_id)
);
