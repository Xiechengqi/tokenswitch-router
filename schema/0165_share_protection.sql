-- Router-local controls. Client descriptor upserts never replace these records.
CREATE TABLE share_protection (
    share_id TEXT PRIMARY KEY REFERENCES shares(share_id) ON DELETE CASCADE,
    policy TEXT NOT NULL,
    revision INTEGER NOT NULL,
    since_ms INTEGER NOT NULL,
    enabled INTEGER NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 0,
    checked_ms INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE share_user_blocks (
    id TEXT PRIMARY KEY,
    share_id TEXT NOT NULL REFERENCES shares(share_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    reason TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    evidence TEXT NOT NULL DEFAULT '{}',
    created_ms INTEGER NOT NULL,
    released_ms INTEGER,
    review INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX active_share_user_block ON share_user_blocks(share_id,user_id) WHERE released_ms IS NULL;
CREATE INDEX viewer_share_blocks ON share_user_blocks(user_id,share_id,released_ms);
CREATE INDEX share_block_history ON share_user_blocks(share_id,created_ms DESC);
CREATE TABLE share_protection_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    share_id TEXT NOT NULL REFERENCES shares(share_id) ON DELETE CASCADE,
    user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    detail TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE INDEX share_protection_history ON share_protection_events(share_id,created_ms DESC);
CREATE INDEX share_moderation_count ON request_moderation_events(share_id,user_id,created_ms) WHERE counted=1;

-- Do not inherit another seller's public accusations or private notes.
CREATE TRIGGER reset_share_protection AFTER UPDATE OF owner_email ON shares
WHEN lower(coalesce(OLD.owner_email,'')) <> lower(coalesce(NEW.owner_email,''))
BEGIN
    DELETE FROM share_user_blocks WHERE share_id=NEW.share_id;
    DELETE FROM share_protection WHERE share_id=NEW.share_id;
    DELETE FROM share_protection_events WHERE share_id=NEW.share_id;
END;
CREATE TRIGGER resume_share_protection AFTER UPDATE OF free_access ON shares
WHEN OLD.free_access=0 AND NEW.free_access=1
BEGIN
    UPDATE share_protection SET since_ms=unixepoch()*1000+999, dirty=0 WHERE share_id=NEW.share_id;
END;
CREATE TRIGGER review_share_block AFTER UPDATE OF revoked_ms ON request_moderation_events
WHEN OLD.revoked_ms IS NULL AND NEW.revoked_ms IS NOT NULL AND OLD.counted=1
BEGIN
    UPDATE share_user_blocks SET review=1
    WHERE share_id=NEW.share_id AND user_id=NEW.user_id AND released_ms IS NULL
      AND reason='moderation' AND NEW.created_ms BETWEEN json_extract(evidence,'$.fromMs') AND created_ms;
END;
CREATE TRIGGER queue_share_moderation AFTER UPDATE OF counted ON request_moderation_events
WHEN NEW.counted=1 AND OLD.counted=0
BEGIN
    UPDATE share_protection SET dirty=1 WHERE share_id=NEW.share_id AND enabled=1;
END;
CREATE TRIGGER queue_share_usage AFTER INSERT ON share_request_logs
WHEN NEW.is_health_check=0 AND NEW.user_email IS NOT NULL
BEGIN
    UPDATE share_protection SET dirty=1 WHERE share_id=NEW.share_id AND enabled=1 AND dirty=0;
END;
CREATE TRIGGER queue_share_usage_revision AFTER UPDATE ON share_request_logs
WHEN NEW.is_health_check=0 AND NEW.user_email IS NOT NULL
BEGIN
    UPDATE share_protection SET dirty=1 WHERE share_id=NEW.share_id AND enabled=1 AND dirty=0;
END;
