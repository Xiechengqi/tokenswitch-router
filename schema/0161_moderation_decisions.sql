-- A rule hit can supply context without deciding a block. Preserve the
-- original decision and the active revision even when a draft is running.
ALTER TABLE request_moderation_events ADD COLUMN decision_rule_id INTEGER;
ALTER TABLE request_moderation_events ADD COLUMN decision_rule_revision INTEGER;
ALTER TABLE request_moderation_events ADD COLUMN decision_reason TEXT NOT NULL DEFAULT 'legacy';
ALTER TABLE request_moderation_events ADD COLUMN app_type TEXT;
ALTER TABLE request_moderation_events ADD COLUMN category_name_snapshot TEXT;
ALTER TABLE request_moderation_events ADD COLUMN policy_json TEXT;
ALTER TABLE request_moderation_events ADD COLUMN count_status TEXT NOT NULL DEFAULT 'legacy';
ALTER TABLE request_moderation_events ADD COLUMN duplicate_of_event_id INTEGER;
ALTER TABLE request_moderation_events ADD COLUMN evidence_state TEXT NOT NULL DEFAULT 'legacy';
-- A live and a trial revision of the same rule can both match the request.
CREATE TABLE moderation_hits_v2 (
    event_id INTEGER NOT NULL REFERENCES request_moderation_events(id) ON DELETE CASCADE,
    rule_id INTEGER NOT NULL, rule_revision INTEGER NOT NULL,
    tier TEXT NOT NULL, rule_status TEXT NOT NULL, created_ms INTEGER NOT NULL,
    role TEXT NOT NULL DEFAULT 'legacy', effective_mode TEXT, rule_name TEXT,
    PRIMARY KEY(event_id, rule_id, rule_revision)
);
INSERT INTO moderation_hits_v2(event_id,rule_id,rule_revision,tier,rule_status,created_ms)
SELECT event_id,rule_id,rule_revision,tier,rule_status,created_ms FROM request_moderation_event_hits;
DROP TABLE request_moderation_event_hits;
ALTER TABLE moderation_hits_v2 RENAME TO request_moderation_event_hits;
CREATE INDEX request_moderation_event_hits_rule ON request_moderation_event_hits(rule_id,created_ms);

-- Old events did not capture per-hit category overrides. Only an unambiguous
-- single active strict hit can be attributed to a local rule.
UPDATE request_moderation_events AS e
SET decision_rule_id = h.rule_id, decision_rule_revision = h.rule_revision,
    decision_reason = 'strict'
FROM (
    SELECT event_id, MIN(rule_id) AS rule_id, MIN(rule_revision) AS rule_revision
    FROM request_moderation_event_hits
    WHERE tier = 'strict' AND rule_status = 'active'
    GROUP BY event_id HAVING COUNT(*) = 1
) AS h
WHERE e.id = h.event_id AND e.action = 'blocked' AND e.source = 'rule';
UPDATE request_moderation_events SET decision_reason = 'model' WHERE source = 'model';
UPDATE request_moderation_events SET count_status = CASE
    WHEN action = 'observed' THEN 'observed'
    WHEN counted = 1 THEN 'counted'
    WHEN user_id IS NULL OR ingress = 'gateway' THEN 'exempt'
    ELSE 'legacy' END;
CREATE INDEX moderation_decisions ON request_moderation_events(decision_rule_id,decision_rule_revision,created_ms);
CREATE INDEX moderation_observations ON request_moderation_events(decision_rule_id,created_ms) WHERE action='observed';
CREATE INDEX moderation_pending ON request_moderation_events(user_id,content_tag,created_ms)
    WHERE count_status = 'pending' AND revoked_ms IS NULL;

ALTER TABLE request_moderation_settings ADD COLUMN force_observe INTEGER NOT NULL DEFAULT 0 CHECK(force_observe IN (0,1));
ALTER TABLE request_moderation_categories ADD COLUMN rule_count_policy TEXT NOT NULL DEFAULT 'auto' CHECK(rule_count_policy IN ('auto','manual','none'));
ALTER TABLE request_moderation_categories ADD COLUMN model_count_policy TEXT NOT NULL DEFAULT 'auto' CHECK(model_count_policy IN ('auto','manual','none'));
ALTER TABLE request_moderation_rules ADD COLUMN live_revision INTEGER;
ALTER TABLE request_moderation_rules ADD COLUMN trial_json TEXT;

CREATE TABLE request_moderation_trial_stats (
    rule_id INTEGER NOT NULL, revision INTEGER NOT NULL, day TEXT NOT NULL,
    added INTEGER NOT NULL, lost INTEGER NOT NULL, same INTEGER NOT NULL,
    PRIMARY KEY (rule_id, revision, day)
);
CREATE TABLE request_moderation_metrics (
    hour_ms INTEGER NOT NULL, ingress TEXT NOT NULL, app_type TEXT NOT NULL, metric TEXT NOT NULL,
    amount INTEGER NOT NULL, PRIMARY KEY (hour_ms, ingress, app_type, metric)
);
CREATE TABLE request_moderation_previews (
    token TEXT PRIMARY KEY, actor TEXT NOT NULL, expires_ms INTEGER NOT NULL,
    rule_id INTEGER NOT NULL, revision INTEGER NOT NULL, from_ms INTEGER NOT NULL, to_ms INTEGER NOT NULL,
    digest TEXT NOT NULL, used_ms INTEGER, revoked INTEGER
);
CREATE INDEX moderation_preview_expiry ON request_moderation_previews(expires_ms);
