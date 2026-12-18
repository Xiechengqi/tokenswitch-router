-- Add the FreeHand Agent key (ruleset 2026-12-18.1) to the routing and audit
-- key sets. Same rebuild as 0167: preserve children before replacing parents.
CREATE TEMP TABLE user_model_route_candidates_backup AS
SELECT id, route_id, target_share_id, priority, created_at, updated_at
FROM user_model_route_candidates;

DROP TABLE user_model_route_candidates;

CREATE TABLE user_model_routes_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    agent_key TEXT NOT NULL DEFAULT '' CHECK (
        agent_key IN ('', 'claude-code', 'codex', 'grok', 'agy', 'opencode', 'pi', 'codebuddy', 'workbuddy', 'freehand')
    ),
    app_type TEXT NOT NULL CHECK (app_type IN ('claude','codex','gemini')),
    requested_model TEXT NOT NULL CHECK (
        requested_model = trim(requested_model)
        AND length(requested_model) BETWEEN 1 AND 200
        AND (requested_model = '*' OR instr(requested_model, '*') = 0)
    ),
    -- Intentionally not a foreign key. A removed Share must leave a visible,
    -- unavailable route instead of silently changing into "not configured".
    target_share_id TEXT NOT NULL CHECK (target_share_id != ''),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (user_id, agent_key, app_type, requested_model)
);

INSERT INTO user_model_routes_new (
    id, user_id, agent_key, app_type, requested_model, target_share_id, created_at, updated_at
)
SELECT id, user_id, agent_key, app_type, requested_model, target_share_id, created_at, updated_at
FROM user_model_routes;

DROP TABLE user_model_routes;

ALTER TABLE user_model_routes_new RENAME TO user_model_routes;

CREATE INDEX idx_user_model_routes_target
    ON user_model_routes(target_share_id, app_type);

CREATE TABLE user_model_route_candidates (
    id              TEXT PRIMARY KEY,
    route_id        TEXT NOT NULL REFERENCES user_model_routes(id) ON DELETE CASCADE,
    target_share_id TEXT NOT NULL CHECK (target_share_id != ''),
    priority        INTEGER NOT NULL CHECK (priority >= 1),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    UNIQUE (route_id, target_share_id),
    UNIQUE (route_id, priority)
);

INSERT INTO user_model_route_candidates (
    id, route_id, target_share_id, priority, created_at, updated_at
)
SELECT id, route_id, target_share_id, priority, created_at, updated_at
FROM user_model_route_candidates_backup;

DROP TABLE user_model_route_candidates_backup;

CREATE INDEX idx_user_model_route_candidates_route
    ON user_model_route_candidates(route_id, priority);

-- Retain the legacy settings table for existing databases.
ALTER TABLE user_model_routing_agents RENAME TO old_routing_agents;
CREATE TABLE user_model_routing_agents (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    agent_key TEXT NOT NULL CHECK (
        agent_key IN ('claude-code', 'codex', 'grok', 'agy', 'opencode', 'pi', 'codebuddy', 'workbuddy', 'freehand')
    ),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    strict INTEGER NOT NULL DEFAULT 0 CHECK (strict IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (user_id, agent_key)
);

INSERT INTO user_model_routing_agents SELECT * FROM old_routing_agents;
DROP TABLE old_routing_agents;

ALTER TABLE agent_capture_signature_users RENAME TO old_signature_users;
ALTER TABLE agent_capture_signatures RENAME TO old_signatures;
DROP INDEX idx_agent_capture_signatures_seen;
DROP INDEX idx_agent_capture_signatures_label;
CREATE TABLE agent_capture_signatures (
    session_id TEXT NOT NULL REFERENCES agent_capture_sessions(id) ON DELETE CASCADE,
    -- SHA-256（十六进制）over 协议、方法、路径模板、路径前缀 key、查询参数名和排序后的脱敏头列表。
    signature TEXT NOT NULL CHECK (length(signature) = 64),
    app_type TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL,
    path_template TEXT NOT NULL,
    path_agent_key TEXT NOT NULL DEFAULT '',
    query_names TEXT NOT NULL DEFAULT '',
    headers_json TEXT NOT NULL,
    truncated INTEGER NOT NULL DEFAULT 0 CHECK (truncated IN (0, 1)),
    detected_agent TEXT CHECK (detected_agent IN ('claude-code', 'codex', 'grok', 'agy', 'opencode', 'pi', 'codebuddy', 'workbuddy', 'freehand')),
    detection_source TEXT NOT NULL CHECK (detection_source IN ('path', 'header', 'fingerprint', 'none')),
    variant TEXT,
    conflict INTEGER NOT NULL DEFAULT 0 CHECK (conflict IN (0, 1)),
    signals_json TEXT NOT NULL DEFAULT '[]',
    ruleset TEXT NOT NULL,
    hit_count INTEGER NOT NULL DEFAULT 1 CHECK (hit_count >= 1),
    user_count INTEGER NOT NULL DEFAULT 0 CHECK (user_count BETWEEN 0 AND 200),
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    label TEXT CHECK (label IN ('claude-code', 'codex', 'grok', 'agy', 'opencode', 'pi', 'codebuddy', 'workbuddy', 'freehand', 'other', 'unknown')),
    label_note TEXT CHECK (label_note IS NULL OR length(label_note) <= 500),
    label_revision INTEGER NOT NULL DEFAULT 0 CHECK (label_revision >= 0),
    -- 管理员用户 ID，不加外键。
    labeled_by TEXT,
    labeled_at TEXT,
    PRIMARY KEY (session_id, signature)
);

CREATE INDEX idx_agent_capture_signatures_seen
    ON agent_capture_signatures(session_id, last_seen_at);
CREATE INDEX idx_agent_capture_signatures_label
    ON agent_capture_signatures(session_id, label);

CREATE TABLE agent_capture_signature_users (
    session_id TEXT NOT NULL,
    signature TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (session_id, signature, user_id),
    FOREIGN KEY (session_id, signature)
        REFERENCES agent_capture_signatures(session_id, signature) ON DELETE CASCADE
);

INSERT INTO agent_capture_signatures SELECT * FROM old_signatures;
INSERT INTO agent_capture_signature_users SELECT * FROM old_signature_users;
DROP TABLE old_signature_users;
DROP TABLE old_signatures;
