-- Seven-day cohort. Login and Provider events are best-effort observations
-- from compatible embedded Clients. Historical Share bindings survive cleanup.
WITH rentals AS MATERIALIZED (
  SELECT r.id, r.created_at, r.activated_at,
         MIN(e.occurred_at) FILTER (WHERE e.event='ready') AS ready,
         MAX(e.event='provider') AS provider, MAX(e.event='load_failed') AS failed,
         EXISTS (SELECT 1 FROM online_client_share_bindings b WHERE b.lease_id=r.id) AS shared,
         (SELECT MIN(l.created_at) FROM online_client_share_bindings b
          JOIN share_request_logs l ON l.share_id=b.share_id
          WHERE b.lease_id=r.id AND l.created_at>=r.activated_at
            AND l.created_at<COALESCE(r.cutoff_at,r.released_at,unixepoch()+1)
            AND l.user_email=r.tenant_email COLLATE NOCASE AND l.is_health_check=0
            AND l.status_code BETWEEN 200 AND 299 AND l.request_kind='text') AS first_call
    FROM online_client_leases r LEFT JOIN client_rental_onboarding e ON e.lease_id=r.id
   WHERE r.created_at>=unixepoch()-604800 GROUP BY r.id
)
SELECT COUNT(*) AS orders, COUNT(activated_at) AS activated,
       AVG(activated_at-created_at) AS mean_activation_seconds,
       COUNT(ready) AS entered, AVG(ready-activated_at) AS mean_entry_seconds,
       COUNT(*) FILTER (WHERE failed) AS rentals_with_login_failure,
       COUNT(*) FILTER (WHERE provider) AS configured_provider,
       COUNT(*) FILTER (WHERE shared) AS created_share, COUNT(first_call) AS successful_call,
       COUNT(*) FILTER (WHERE activated_at<=unixepoch()-86400 AND (ready IS NULL OR ready>=activated_at+86400)) AS no_observed_entry_24h
  FROM rentals;
