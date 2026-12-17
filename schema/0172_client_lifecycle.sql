-- Survives installation GC and explicit delisting. Never persist bearer receipts.
CREATE TABLE client_lifecycle_operations (
    id TEXT PRIMARY KEY,
    installation_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK(action IN ('uninstall','delist')),
    actor_email TEXT NOT NULL,
    forced INTEGER NOT NULL,
    reason TEXT,
    label TEXT NOT NULL,
    revision INTEGER NOT NULL,
    key_hash TEXT NOT NULL,
    removal TEXT NOT NULL CHECK(removal IN ('pending','completed','retained')),
    cleanup TEXT NOT NULL CHECK(cleanup IN ('requested','accepted','completed','failed','offline','not_requested','unknown')),
    receipt_hash TEXT,
    poll_hash TEXT,
    accepted_at INTEGER,
    applied_at INTEGER,
    superseded_at INTEGER,
    unlist_sequence INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
-- A signed ACK or a valid cleanup receipt proves acceptance. The outcome of
-- local deletion is independent of whether the Router has released the name.
CREATE INDEX client_lifecycle_awaiting ON client_lifecycle_operations(created_at)
    WHERE applied_at IS NULL AND accepted_at IS NOT NULL AND superseded_at IS NULL;
CREATE INDEX client_lifecycle_by_target ON client_lifecycle_operations(installation_id,updated_at);
CREATE VIEW client_cleanup_busy AS
SELECT installation_id FROM client_lifecycle_operations
 WHERE superseded_at IS NULL AND (
    (cleanup IN ('requested','accepted','unknown') AND updated_at>unixepoch()-300)
    OR (accepted_at IS NOT NULL AND applied_at IS NULL));
CREATE VIEW client_lifecycle_busy AS
SELECT installation_id FROM client_cleanup_busy
UNION ALL SELECT installation_id FROM installation_process_operations
 WHERE kind='shutdown' AND status IN ('requested','accepted') AND julianday(created_at)>julianday('now','-120 seconds');
-- A checkout may race the signed RPC. Guard the write, including old quotes.
CREATE TRIGGER lifecycle_lease_lock BEFORE INSERT ON online_client_leases
WHEN EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_subscription_lock BEFORE INSERT ON share_market_subscriptions
WHEN EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_process_lock BEFORE INSERT ON installation_process_operations
WHEN EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_upgrade_lock BEFORE INSERT ON installation_upgrade_tasks
WHEN NEW.status='running' AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_upgrade_start_lock BEFORE UPDATE OF status ON installation_upgrade_tasks
WHEN NEW.status='running' AND OLD.status!='running'
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_owner_lock
BEFORE UPDATE OF owner_email,owner_verified_at,client_activated_at ON installations
WHEN (lower(OLD.owner_email) IS NOT lower(NEW.owner_email)
   OR (OLD.owner_verified_at IS NULL) != (NEW.owner_verified_at IS NULL)
   OR (OLD.client_activated_at IS NULL) != (NEW.client_activated_at IS NULL))
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_listing_lock BEFORE INSERT ON online_client_listings
WHEN NEW.state IN ('locking','listed')
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_relist_lock BEFORE UPDATE OF state ON online_client_listings
WHEN NEW.state IN ('locking','listed') AND OLD.state!=NEW.state
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_share_listing_lock BEFORE INSERT ON share_market_listings
WHEN NEW.status='active'
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;
CREATE TRIGGER lifecycle_share_relist_lock BEFORE UPDATE OF status,installation_id ON share_market_listings
WHEN NEW.status='active' AND (OLD.status!='active' OR OLD.installation_id!=NEW.installation_id)
 AND EXISTS(SELECT 1 FROM client_lifecycle_busy WHERE installation_id=NEW.installation_id)
BEGIN SELECT RAISE(ABORT,'Client is stopping'); END;

CREATE TABLE client_lifecycle_files (
    installation_id TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    PRIMARY KEY(installation_id,storage_key)
);
CREATE INDEX installation_fences_by_installation ON installation_fences(installation_id,reason);
