ALTER TABLE user_api_tokens ADD COLUMN share_ids_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE user_api_tokens ADD COLUMN daily_limit_picos TEXT;
ALTER TABLE user_api_tokens ADD COLUMN expires_ms INTEGER;
ALTER TABLE user_api_tokens ADD COLUMN client_binding TEXT;
CREATE INDEX user_api_tokens_owner ON user_api_tokens(user_id, revoked_at, expires_ms);

-- The Router assigns the key before forwarding. A receipt can arrive much later.
CREATE TABLE share_key_requests (
    request_id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    share_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    accepted_at INTEGER NOT NULL,
    day INTEGER,
    usage_picos TEXT
);
CREATE INDEX share_key_pending ON share_key_requests(accepted_at) WHERE day IS NULL;
CREATE TRIGGER share_key_log_cleanup AFTER DELETE ON share_request_logs
BEGIN
    DELETE FROM share_key_requests WHERE request_id = OLD.request_id;
END;

CREATE TABLE share_key_days (
    key_id TEXT NOT NULL,
    day INTEGER NOT NULL,
    requests INTEGER NOT NULL,
    usage_picos TEXT NOT NULL,
    PRIMARY KEY(key_id, day)
) WITHOUT ROWID;

-- Preserve Client keys issued before a management key was converted.
CREATE TABLE share_key_aliases (
    bound_hash TEXT PRIMARY KEY,
    key_id TEXT NOT NULL REFERENCES user_api_tokens(id) ON DELETE CASCADE,
    share_id TEXT NOT NULL REFERENCES shares(share_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX share_key_aliases_key ON share_key_aliases(key_id);
CREATE INDEX share_key_aliases_share ON share_key_aliases(share_id);
