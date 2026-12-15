-- The old last-three snapshots belong to the Share present at migration.
-- New Shares, including a reuse of a deleted ID, start in a fresh scope.
ALTER TABLE shares ADD COLUMN error_history_scope INTEGER NOT NULL DEFAULT 0;
ALTER TABLE share_request_error_snapshots ADD COLUMN history_scope INTEGER NOT NULL DEFAULT 0;

CREATE TRIGGER share_error_scope_insert AFTER INSERT ON shares
BEGIN
    UPDATE shares SET error_history_scope = random()
    WHERE share_id = NEW.share_id;
END;
CREATE TRIGGER share_error_scope_rebind AFTER UPDATE OF owner_email, installation_id ON shares
WHEN lower(trim(coalesce(OLD.owner_email, ''))) <> lower(trim(coalesce(NEW.owner_email, '')))
  OR OLD.installation_id IS NOT NEW.installation_id
BEGIN
    UPDATE shares SET error_history_scope = random()
    WHERE share_id = NEW.share_id;
END;

CREATE INDEX idx_share_error_status_time ON share_request_error_snapshots
    (share_id, status_code, captured_at DESC, id DESC);
-- A newly transferred Share can have no visible rows and millions of older
-- errors. Scope must lead the time range on the public and tenant reads.
CREATE INDEX idx_share_error_scope_time ON share_request_error_snapshots
    (share_id, history_scope, captured_at DESC, id DESC);
CREATE INDEX idx_share_error_scope_status_time ON share_request_error_snapshots
    (share_id, history_scope, status_code, captured_at DESC, id DESC);
CREATE INDEX idx_share_error_expiry ON share_request_error_snapshots(captured_at);
