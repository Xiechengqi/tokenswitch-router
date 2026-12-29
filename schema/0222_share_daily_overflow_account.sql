-- Consent to continue offline never authorizes spending at an account limit.
ALTER TABLE share_daily_subscriptions ADD COLUMN overflow_account INTEGER NOT NULL DEFAULT 0 CHECK(overflow_account IN (0,1));
