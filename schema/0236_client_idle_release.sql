-- Existing offers opt in for future orders only. Accepted quotes stay unchanged.
ALTER TABLE online_client_listings ADD COLUMN idle_release INTEGER NOT NULL DEFAULT 1
    CHECK (idle_release IN (0,1));
ALTER TABLE online_client_quotes ADD COLUMN idle_release INTEGER NOT NULL DEFAULT 0
    CHECK (idle_release IN (0,1) AND (idle_release=0 OR cycle_price_minor=0));
ALTER TABLE online_client_leases ADD COLUMN last_used_at INTEGER;
ALTER TABLE online_client_leases ADD COLUMN idle_days INTEGER CHECK (idle_days IN (3,7));

-- Replace just the two column checks from 0131, preserving leases and their FKs.
DROP TRIGGER online_client_reclaim_rules;
ALTER TABLE online_client_leases ADD COLUMN new_mode TEXT
    CHECK (new_mode IN ('notice','immediate','idle'));
ALTER TABLE online_client_leases ADD COLUMN new_reason TEXT
    CHECK (new_reason IN ('need_machine','tenant_violation','other','idle'));
UPDATE online_client_leases SET new_mode=reclaim_mode,new_reason=reclaim_reason;
ALTER TABLE online_client_leases DROP COLUMN reclaim_mode;
ALTER TABLE online_client_leases DROP COLUMN reclaim_reason;
ALTER TABLE online_client_leases RENAME COLUMN new_mode TO reclaim_mode;
ALTER TABLE online_client_leases RENAME COLUMN new_reason TO reclaim_reason;

CREATE TRIGGER online_client_reclaim_rules
BEFORE UPDATE OF reclaim_effective_at,reclaim_mode,reclaim_reason,reclaim_note,reclaim_cancelled_at,
                 reclaim_deny_buyer,reclaim_unlist_after,idle_days
ON online_client_leases
WHEN NEW.reclaim_effective_at IS NOT NULL AND NEW.reclaim_cancelled_at IS NULL
 AND (OLD.state NOT IN ('starting','active') OR NEW.reclaim_requested_at IS NULL
      OR NEW.reclaim_mode IS NULL OR NEW.reclaim_reason IS NULL
      OR (NEW.reclaim_mode='immediate' AND NEW.reclaim_reason!='idle'
          AND (NEW.reclaim_reason!='tenant_violation' OR trim(NEW.reclaim_note)=''))
      OR (NEW.reclaim_mode='idle' AND (NEW.reclaim_reason!='idle' OR NEW.reclaim_unlist_after!=0
          OR NEW.idle_days IS NULL OR NEW.reclaim_effective_at<NEW.reclaim_requested_at+86400))
      OR (NEW.reclaim_reason='idle' AND (NEW.reclaim_mode='notice' OR NEW.reclaim_deny_buyer!=0
          OR NEW.buyer_id=NEW.seller_id OR OLD.state!='active' OR NOT EXISTS (
              SELECT 1 FROM online_client_quotes WHERE id=NEW.quote_id AND idle_release=1 AND cycle_price_minor=0))))
BEGIN SELECT RAISE(ABORT,'invalid Client reclaim'); END;
