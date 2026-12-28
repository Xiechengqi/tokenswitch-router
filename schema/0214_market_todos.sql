-- Each bell refresh reads one buyer's next week, including paused renewals.
CREATE INDEX share_daily_buyer_due ON share_daily_subscriptions(
    buyer_user_id, period_first_day + period_days, id
) WHERE kind='paid' AND status IN ('active','renewing');

CREATE INDEX voucher_late_seller ON market_voucher_orders(seller, id)
    WHERE late_state='open';
CREATE INDEX voucher_open_cases ON market_voucher_orders(state, seller, buyer)
    WHERE state='disputed' OR late_state='open';

CREATE INDEX client_termination_decisions ON client_market_terminations(provider_user_id, id)
    WHERE dispute_used=1 AND responsibility='undetermined' AND status!='completed';
