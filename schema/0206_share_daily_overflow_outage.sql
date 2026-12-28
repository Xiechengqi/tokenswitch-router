-- Existing quota-only grants do not authorize purchases during an outage.
ALTER TABLE share_daily_subscriptions ADD COLUMN overflow_outage INTEGER NOT NULL DEFAULT 0 CHECK(overflow_outage IN (0,1));
