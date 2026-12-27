-- The same live buyers block a new listing and a rental of an existing listing.
-- Keep this independent of Client listings so it also works before publication.
CREATE VIEW online_client_share_buyers AS
SELECT installation_id, share_id, buyer_user_id AS buyer_id, id AS daily_id
FROM share_daily_subscriptions WHERE status != 'ended'
UNION ALL
SELECT l.installation_id, l.share_id, s.renter_user_id, NULL
FROM share_market_listings l JOIN share_market_subscriptions s ON s.listing_id = l.id
WHERE s.released_at IS NULL;

-- Preserve 0134's probe and maintenance precedence. Only idle supply can change.
DROP VIEW online_client_supply;
CREATE VIEW online_client_supply AS
WITH snapshot AS (
    SELECT l.*,
           (r.id IS NOT NULL OR EXISTS (
               SELECT 1 FROM client_market_terminations t
               JOIN online_client_leases prior ON prior.id = t.installation_id
               WHERE t.host_id = l.installation_id AND t.status = 'finance_pending'
                 AND prior.installation_id = l.installation_id
           )) AS occupied,
           coalesce(l.observed_at BETWEEN unixepoch() - 600 AND unixepoch(), 0) AS probe_fresh,
           (i.market_lease_v1 = 1) AS lease_capable
    FROM online_client_listings l JOIN installations i ON i.id = l.installation_id
    LEFT JOIN online_client_leases r ON r.installation_id = l.installation_id AND r.released_at IS NULL
), probes AS (
    SELECT snapshot.*, (lease_capable AND probe_fresh AND healthy = 1) AS probe_healthy
    FROM snapshot
), inventory AS (
    SELECT probes.*,
           CASE WHEN state != 'listed' THEN state
                WHEN occupied THEN 'occupied'
                WHEN paused_at IS NOT NULL THEN 'paused'
                WHEN probe_fresh AND probe_error = 'tunnel_offline' THEN 'offline'
                WHEN probe_fresh AND probe_error = 'upgrading' THEN 'upgrading'
                WHEN probe_fresh AND probe_error = 'switching' THEN 'switching'
                WHEN NOT lease_capable OR NOT exclusive_management THEN 'upgrade_required'
                WHEN probe_healthy AND installation_id IN (
                    SELECT installation_id FROM online_client_share_buyers
                ) THEN 'share_in_use'
                WHEN probe_healthy THEN 'available'
                ELSE 'unavailable' END AS availability
    FROM probes
)
SELECT inventory.*,
       CASE availability WHEN 'available' THEN 'idle' WHEN 'occupied' THEN 'allocated'
            ELSE 'maintaining' END AS supply_status
FROM inventory;
