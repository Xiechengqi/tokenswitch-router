-- Runtime GC also retires Shares. A pending offline unlist may outlive
-- the Client listing while its seller still has paying Share subscribers.
-- Host sync alone must never pin an otherwise idle installation.
CREATE VIEW client_runtime_gc_protection AS
SELECT installation_id FROM online_client_protection
UNION ALL
SELECT l.installation_id FROM online_client_listings l
 WHERE l.unlist_pending=1
   AND l.installation_id IN (SELECT installation_id FROM online_client_share_buyers);
