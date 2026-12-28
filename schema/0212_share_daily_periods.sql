-- Existing subscriptions keep both their paid period and their renewal at 30 days.
ALTER TABLE share_daily_subscriptions ADD COLUMN period_days INTEGER NOT NULL DEFAULT 30 CHECK (period_days IN (7, 30));
ALTER TABLE share_daily_subscriptions ADD COLUMN next_period_days INTEGER NOT NULL DEFAULT 30 CHECK (next_period_days IN (7, 30));
ALTER TABLE share_daily_offers ADD COLUMN allow_seven_days INTEGER NOT NULL DEFAULT 1 CHECK (allow_seven_days IN (0, 1));
