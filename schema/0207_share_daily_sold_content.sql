-- NULL marks a quote or period from before the snapshot was introduced.
ALTER TABLE share_daily_quotes ADD COLUMN sold_json TEXT;
ALTER TABLE share_daily_subscriptions ADD COLUMN sold_json TEXT;
ALTER TABLE share_daily_subscriptions ADD COLUMN content_state_json TEXT;
ALTER TABLE share_daily_subscriptions ADD COLUMN confirmed_changes_json TEXT;
-- Whole rentals already remember their plan: keep the right to leave after a downgrade.
UPDATE share_daily_subscriptions SET sold_json=json_object('plan',plan)
 WHERE whole=1 AND plan IS NOT NULL AND status IN ('active','renewing');
