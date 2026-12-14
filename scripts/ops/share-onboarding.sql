-- Read-only report for orders placed in the last seven days. Use after rollout.
-- Browser events are best effort. Successful calls use retained signed request logs.
WITH orders AS (
  SELECT s.id, s.share_id, s.renter_email, unixepoch(s.activated_at) AS activated,
         unixepoch(s.released_at) AS released,
         MAX(e.event='opened') AS opened, MAX(e.event='address_copied') AS address_copied,
         MAX(e.event='key_copied') AS key_copied, MAX(e.event='load_failed') AS load_failed
  FROM share_market_subscriptions s LEFT JOIN share_rental_onboarding e ON e.subscription_id=s.id
  WHERE s.created_at >= strftime('%Y-%m-%dT%H:%M:%S','now','-7 days')
  GROUP BY s.id
), calls AS MATERIALIZED (
  SELECT o.*, (SELECT MIN(l.created_at) FROM share_request_logs l
    WHERE l.share_id=o.share_id AND l.created_at >= o.activated
      AND l.created_at < COALESCE(o.released, unixepoch()+1)
      AND l.user_email=o.renter_email COLLATE NOCASE AND l.is_health_check=0
      AND l.status_code BETWEEN 200 AND 299 AND l.request_kind='text') AS first_call
  FROM orders o
)
SELECT COUNT(*) AS orders, COUNT(activated) AS activated,
       COUNT(*) FILTER (WHERE opened) AS opened,
       COUNT(*) FILTER (WHERE address_copied) AS address_copied,
       COUNT(*) FILTER (WHERE key_copied) AS key_copied,
       COUNT(*) FILTER (WHERE load_failed) AS load_failed,
       COUNT(first_call) AS called, AVG(first_call-activated) AS mean_seconds_to_call,
       COUNT(*) FILTER (WHERE activated <= unixepoch()-86400) AS observed_24h,
       COUNT(*) FILTER (WHERE activated <= unixepoch()-86400
          AND (first_call IS NULL OR first_call >= activated+86400)) AS no_call_24h,
       COUNT(*) FILTER (WHERE released-activated BETWEEN 0 AND 86400) AS released_24h
FROM calls;
