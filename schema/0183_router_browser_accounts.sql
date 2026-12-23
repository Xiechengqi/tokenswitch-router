-- A saved login belongs to one browser cookie and one signing device. Only the
-- active row has usable session tokens. No token plaintext is stored here.
CREATE TABLE router_browser_accounts (
    browser_hash TEXT NOT NULL,
    device_id TEXT NOT NULL REFERENCES auth_devices(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL UNIQUE REFERENCES user_sessions(id) ON DELETE CASCADE,
    active INTEGER NOT NULL CHECK(active IN (0,1)),
    revision TEXT NOT NULL,
    last_used_at INTEGER NOT NULL,
    PRIMARY KEY(browser_hash, user_id)
);
CREATE UNIQUE INDEX router_browser_one_active ON router_browser_accounts(browser_hash) WHERE active=1;
CREATE INDEX router_browser_account_age ON router_browser_accounts(last_used_at);
CREATE INDEX user_sessions_login_event ON user_sessions(login_event_id);
