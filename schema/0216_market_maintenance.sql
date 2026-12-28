CREATE TABLE market_maintenance (
    id TEXT PRIMARY KEY,
    installation_id TEXT NOT NULL,
    seller TEXT NOT NULL,
    request_key TEXT NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL CHECK (end_ms >= start_ms AND end_ms - start_ms <= 28800000),
    reason TEXT NOT NULL CHECK (reason IN ('upgrade','network','move','other')),
    status TEXT NOT NULL CHECK (status IN ('open','finished','cancelled','void')),
    extended INTEGER NOT NULL DEFAULT 0 CHECK (extended IN (0,1)),
    revision INTEGER NOT NULL DEFAULT 1,
    last_change_day INTEGER,
    remind_ms INTEGER,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    UNIQUE(seller, request_key)
);
CREATE UNIQUE INDEX maintenance_open ON market_maintenance(installation_id) WHERE status='open';
CREATE INDEX maintenance_history ON market_maintenance(installation_id,end_ms DESC)
    WHERE status IN ('open','finished');
CREATE INDEX maintenance_requests ON share_request_logs(installation_id,created_at)
    WHERE is_health_check=0;

-- Keep invalidations atomic with ownership changes, including offline removal.
CREATE TRIGGER maintenance_owner AFTER UPDATE OF owner_email,owner_verified_at,lifecycle ON installations
WHEN lower(trim(NEW.owner_email)) IS NOT lower(trim(OLD.owner_email))
    OR NEW.owner_verified_at IS NULL OR NEW.lifecycle!='active'
BEGIN
    UPDATE market_maintenance SET status='void', revision=revision+1, updated_ms=unixepoch()*1000
    WHERE installation_id=OLD.id AND status='open';
END;
CREATE TRIGGER maintenance_deleted AFTER DELETE ON installations BEGIN
    UPDATE market_maintenance SET status='void', revision=revision+1, updated_ms=unixepoch()*1000
    WHERE installation_id=OLD.id AND status='open';
END;
CREATE TRIGGER maintenance_uninstalled AFTER UPDATE OF applied_at ON client_lifecycle_operations
WHEN NEW.action='uninstall' AND OLD.applied_at IS NULL AND NEW.applied_at IS NOT NULL
BEGIN
    UPDATE market_maintenance SET status='void', revision=revision+1, updated_ms=unixepoch()*1000
    WHERE installation_id=NEW.installation_id AND status='open';
END;
