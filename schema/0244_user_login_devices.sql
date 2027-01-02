CREATE TABLE user_login_devices (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL,
    source_id TEXT NOT NULL,
    label TEXT,
    country TEXT,
    method TEXT NOT NULL,
    first_login_at TEXT NOT NULL,
    last_login_at TEXT NOT NULL,
    PRIMARY KEY (user_id, source_kind, source_id)
);

-- A parked account also has an unrevoked, refreshable parent session.
WITH live AS (
    SELECT s.user_id, s.auth_source_kind, s.auth_source_id,
           COALESCE(s.authenticated_at, s.created_at) AS login_at,
           CASE WHEN s.auth_method <> 'account_switch' THEN s.auth_method
                WHEN s.email_authenticated_at IS NOT NULL THEN 'email'
                WHEN s.login_event_id IS NOT NULL THEN 'password'
                ELSE 'legacy' END AS method
    FROM user_sessions s JOIN users u ON u.id = s.user_id
    WHERE s.revoked_at IS NULL AND s.auth_version = u.auth_version
      AND u.status = 'active' AND julianday(s.refresh_expires_at) > julianday('now')
)
INSERT INTO user_login_devices(user_id, source_kind, source_id, method, first_login_at, last_login_at)
SELECT user_id, auth_source_kind, auth_source_id, method, first_login, login_at
FROM (
    SELECT *, MIN(login_at) OVER device AS first_login,
           ROW_NUMBER() OVER (device ORDER BY login_at DESC) AS position
    FROM live WINDOW device AS (PARTITION BY user_id, auth_source_kind, auth_source_id)
) WHERE position = 1;
