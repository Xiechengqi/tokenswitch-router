-- Sparse, buyer-scoped evidence. Ordinary receipts do not touch this table.
CREATE TABLE share_daily_answers (
    request_id TEXT PRIMARY KEY,
    share_id TEXT NOT NULL,
    buyer_email TEXT NOT NULL COLLATE NOCASE,
    subscription_id TEXT NOT NULL,
    sent_model TEXT NOT NULL,
    reported_model TEXT NOT NULL,
    started_ms INTEGER NOT NULL,
    usage_revision INTEGER NOT NULL
) STRICT;
CREATE INDEX share_daily_answers_buyer ON share_daily_answers(share_id, buyer_email, started_ms);
CREATE INDEX share_daily_answers_expiry ON share_daily_answers(started_ms);
CREATE INDEX share_daily_paid_buyer ON share_daily_subscriptions(share_id, buyer_email COLLATE NOCASE, created_ms)
    WHERE kind='paid';
