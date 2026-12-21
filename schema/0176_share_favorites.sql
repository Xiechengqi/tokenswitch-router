-- Shares a signed-in user starred on the dashboard. Keyed by the session
-- email, like the rest of /v1/me. No foreign key to shares: share rows are
-- rebuilt by later migrations, so readers join shares and skip stale ids.
CREATE TABLE user_share_favorites (
    email_normalized TEXT NOT NULL CHECK (length(email_normalized) BETWEEN 3 AND 254),
    share_id TEXT NOT NULL CHECK (length(share_id) BETWEEN 1 AND 128),
    created_at TEXT NOT NULL,
    PRIMARY KEY (email_normalized, share_id)
) WITHOUT ROWID;
