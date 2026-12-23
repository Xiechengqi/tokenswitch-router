-- Observations are separate from strikes. Never feed them to share_protection.
ALTER TABLE request_moderation_settings ADD COLUMN policy_session INTEGER NOT NULL DEFAULT 0 CHECK(policy_session IN (0,1));
ALTER TABLE request_moderation_settings ADD COLUMN guard_images INTEGER NOT NULL DEFAULT 0 CHECK(guard_images IN (0,1));
ALTER TABLE request_moderation_settings ADD COLUMN check_files INTEGER NOT NULL DEFAULT 0 CHECK(check_files IN (0,1));

CREATE TABLE request_moderation_feedback (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id TEXT NOT NULL UNIQUE,
    attempt_id TEXT,
    user_id TEXT NOT NULL,
    share_id TEXT NOT NULL,
    ingress TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('request_policy_rejected','response_content_filtered','model_refusal','ambiguous_rejection')),
    reason TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    session_tag TEXT,
    content_tag TEXT,
    policy_revision INTEGER,
    cooldown_until_ms INTEGER,
    review TEXT NOT NULL DEFAULT 'open' CHECK(review IN ('open','confirmed','dismissed','appealed')),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX moderation_feedback_time ON request_moderation_feedback(created_ms);
CREATE INDEX moderation_feedback_user ON request_moderation_feedback(user_id,created_ms);
CREATE INDEX moderation_feedback_session ON request_moderation_feedback(user_id,session_tag,policy_revision,created_ms);
CREATE INDEX moderation_feedback_repeat ON request_moderation_feedback(user_id,content_tag,created_ms);
