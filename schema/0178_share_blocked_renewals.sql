-- Older monthly contracts could keep automatic renewal on terms that never
-- renew: a finite lifetime allowance, or a rental whose seller stopped
-- renewals. They ended at the month boundary anyway, while being shown as
-- renewing and reserving the buyer's balance. State the real outcome instead.
UPDATE market_platform_contracts SET renewal_policy = 'manual'
WHERE product_kind = 'share' AND billing_model = 'calendar_month'
  AND renewal_policy = 'automatic' AND status NOT IN ('ended', 'activation_failed')
  AND product_ref IN (
    SELECT id FROM share_market_subscriptions
    WHERE renewal_blocked = 1
       OR (json_extract(token_period_json, '$') = 'lifetime'
           AND (token_limit IS NOT NULL OR value_limit_usd_micros IS NOT NULL))
  );
