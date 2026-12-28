-- Read the paid history for a page of sellers, including retired offers.
CREATE INDEX share_daily_record_seller ON share_daily_subscriptions(provider_user_id, id)
    WHERE kind='paid';
CREATE INDEX share_daily_record_period ON share_daily_lots(subscription_id, first_day+days, period_seq)
    WHERE kind='base' AND status IN ('active','closed');
CREATE INDEX share_daily_record_delivery ON share_daily_settlements(subscription_id, day)
    WHERE service_seconds>down_seconds;
