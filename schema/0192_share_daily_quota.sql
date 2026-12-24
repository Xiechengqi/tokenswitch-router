-- Shares sold as a block of daily USD-equivalent quota, prepaid for 30 days.
-- Money is in ledger units (1 cent = 86,400). Days are UTC days since 1970.

-- Both Share products draw from one per-Share sequence, so they share one
-- queue. The queue can no longer point at one product's subscriptions.
CREATE TABLE share_control_operations_v2 (
    id TEXT PRIMARY KEY,
    share_id TEXT NOT NULL,
    share_sequence INTEGER NOT NULL,
    entitlement_id TEXT NOT NULL,
    subscription_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('upsert', 'revoke')),
    email TEXT NOT NULL,
    policy_json TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'dispatched', 'applied', 'rejected')),
    edit_id TEXT UNIQUE,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    applied_at TEXT,
    next_attempt_at TEXT,
    dead_lettered_at TEXT,
    last_attempt_edit_id TEXT,
    last_attempt_config_revision INTEGER
        CHECK (last_attempt_config_revision IS NULL OR last_attempt_config_revision >= 0),
    last_error_code TEXT,
    last_recovery_revision INTEGER
        CHECK (last_recovery_revision IS NULL OR last_recovery_revision >= 0),
    product TEXT NOT NULL DEFAULT 'seat' CHECK (product IN ('seat', 'daily')),
    UNIQUE (share_id, share_sequence)
);
INSERT INTO share_control_operations_v2 (
    id, share_id, share_sequence, entitlement_id, subscription_id, action, email, policy_json,
    status, edit_id, attempts, last_error, created_at, updated_at, applied_at, next_attempt_at,
    dead_lettered_at, last_attempt_edit_id, last_attempt_config_revision, last_error_code,
    last_recovery_revision)
SELECT id, share_id, share_sequence, entitlement_id, subscription_id, action, email, policy_json,
    status, edit_id, attempts, last_error, created_at, updated_at, applied_at, next_attempt_at,
    dead_lettered_at, last_attempt_edit_id, last_attempt_config_revision, last_error_code,
    last_recovery_revision
FROM share_control_operations;
DROP TABLE share_control_operations;
ALTER TABLE share_control_operations_v2 RENAME TO share_control_operations;
CREATE INDEX idx_share_control_dispatch
    ON share_control_operations(status, share_id, share_sequence);
CREATE INDEX idx_share_control_ready
    ON share_control_operations(status, dead_lettered_at, next_attempt_at, share_id, share_sequence);
CREATE INDEX idx_share_control_subscription_action_sequence
    ON share_control_operations(subscription_id, action, share_sequence);
CREATE INDEX idx_share_control_recovery
    ON share_control_operations(share_id, last_attempt_config_revision)
    WHERE action = 'revoke' AND status = 'pending' AND dead_lettered_at IS NULL;

CREATE TABLE share_daily_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    sales_enabled INTEGER NOT NULL CHECK (sales_enabled IN (0, 1)),
    min_daily_usd INTEGER NOT NULL CHECK (min_daily_usd >= 5 AND min_daily_usd % 5 = 0),
    max_buyers INTEGER NOT NULL CHECK (max_buyers BETWEEN 1 AND 100),
    max_parallel INTEGER NOT NULL CHECK (max_parallel BETWEEN 4 AND 10),
    outage_minutes INTEGER NOT NULL CHECK (outage_minutes BETWEEN 1 AND 60),
    outage_failures INTEGER NOT NULL CHECK (outage_failures BETWEEN 1 AND 100),
    trial_usd_micros INTEGER NOT NULL CHECK (trial_usd_micros > 0),
    trial_hours INTEGER NOT NULL CHECK (trial_hours BETWEEN 1 AND 168),
    updated_ms INTEGER NOT NULL
) STRICT;
INSERT INTO share_daily_policy VALUES (1, 1, 0, 15, 10, 10, 5, 3, 1000000, 24, 0);

-- Clients that enforce a daily grant and report signed daily statements.
CREATE TABLE share_daily_clients (
    installation_id TEXT PRIMARY KEY,
    seen_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE share_daily_offers (
    id TEXT PRIMARY KEY,
    share_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    provider_email TEXT NOT NULL,
    app_type TEXT NOT NULL,
    provider_type TEXT NOT NULL,
    total_daily_usd INTEGER NOT NULL CHECK (total_daily_usd BETWEEN 5 AND 100000 AND total_daily_usd % 5 = 0),
    min_daily_usd INTEGER NOT NULL CHECK (min_daily_usd >= 5 AND min_daily_usd % 5 = 0),
    rate_milli INTEGER NOT NULL CHECK (rate_milli BETWEEN 1 AND 1000),
    trial_enabled INTEGER NOT NULL DEFAULT 1 CHECK (trial_enabled IN (0, 1)),
    status TEXT NOT NULL CHECK (status IN ('active', 'paused', 'closed')),
    revision INTEGER NOT NULL DEFAULT 1,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    CHECK (min_daily_usd <= total_daily_usd)
) STRICT;
CREATE UNIQUE INDEX uq_share_daily_offer_share ON share_daily_offers(share_id) WHERE status != 'closed';
CREATE INDEX idx_share_daily_offer_seller ON share_daily_offers(provider_user_id, status);

CREATE TABLE share_daily_subscriptions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('trial', 'paid')),
    offer_id TEXT NOT NULL REFERENCES share_daily_offers(id),
    share_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    buyer_user_id TEXT NOT NULL,
    buyer_email TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    entitlement_id TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('pending', 'active', 'renewal_due', 'closing', 'ended')),
    -- Quota of the current period. It never falls inside a period.
    current_daily_usd INTEGER NOT NULL DEFAULT 0 CHECK (current_daily_usd >= 0),
    -- NULL follows the current quota, 0 cancels.
    next_daily_usd INTEGER CHECK (next_daily_usd IS NULL OR next_daily_usd >= 0),
    locked_rate_milli INTEGER,
    period_min_usd INTEGER,
    period_seq INTEGER NOT NULL DEFAULT 0,
    period_first_day INTEGER,
    renewal_rate_milli INTEGER,
    renewal_confirmed INTEGER NOT NULL DEFAULT 0 CHECK (renewal_confirmed IN (0, 1)),
    renewal_deadline_ms INTEGER,
    seller_declined INTEGER NOT NULL DEFAULT 0 CHECK (seller_declined IN (0, 1)),
    trial_ends_ms INTEGER,
    exit_notice_ms INTEGER,
    end_reason TEXT,
    ended_ms INTEGER,
    revision INTEGER NOT NULL DEFAULT 1,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX uq_share_daily_live
    ON share_daily_subscriptions(buyer_user_id, share_id, kind) WHERE status != 'ended';
CREATE INDEX idx_share_daily_sub_share ON share_daily_subscriptions(share_id, status);
CREATE INDEX idx_share_daily_sub_work ON share_daily_subscriptions(status, period_first_day);

CREATE TABLE share_daily_quotes (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('base', 'expand')),
    buyer_user_id TEXT NOT NULL,
    offer_id TEXT NOT NULL REFERENCES share_daily_offers(id),
    offer_revision INTEGER NOT NULL,
    subscription_id TEXT,
    subscription_revision INTEGER,
    daily_usd INTEGER NOT NULL CHECK (daily_usd > 0),
    rate_milli INTEGER NOT NULL,
    first_day INTEGER NOT NULL,
    days INTEGER NOT NULL,
    amount_units INTEGER NOT NULL,
    commission_bps INTEGER NOT NULL,
    commission_version INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    created_ms INTEGER NOT NULL
) STRICT;

-- One prepaid sum. A renewal and an expansion are each their own lot, so a
-- refund always returns the money that was paid for that quota and day.
CREATE TABLE share_daily_lots (
    id TEXT PRIMARY KEY,
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    buyer_user_id TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    period_seq INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('base', 'expand')),
    daily_usd INTEGER NOT NULL CHECK (daily_usd > 0),
    rate_milli INTEGER NOT NULL CHECK (rate_milli BETWEEN 1 AND 1000),
    first_day INTEGER NOT NULL,
    days INTEGER NOT NULL CHECK (days BETWEEN 1 AND 30),
    amount_units INTEGER NOT NULL CHECK (amount_units = daily_usd * rate_milli * 8640 * days),
    commission_bps INTEGER NOT NULL CHECK (commission_bps BETWEEN 0 AND 10000),
    commission_version INTEGER NOT NULL,
    request_key TEXT NOT NULL,
    quote_id TEXT UNIQUE REFERENCES share_daily_quotes(id),
    -- NULL when an unsuspended renewal was debited directly.
    hold_id TEXT UNIQUE,
    debit_journal_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('scheduled', 'pending', 'active', 'failed', 'closed')),
    deadline_ms INTEGER,
    applied_ms INTEGER,
    failure TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    UNIQUE (buyer_user_id, request_key),
    CHECK ((debit_journal_id IS NOT NULL) = (status IN ('active', 'closed'))),
    CHECK ((applied_ms IS NOT NULL) = (status IN ('active', 'closed')))
) STRICT;
CREATE UNIQUE INDEX uq_share_daily_open_lot
    ON share_daily_lots(subscription_id) WHERE status IN ('scheduled', 'pending');
CREATE UNIQUE INDEX uq_share_daily_base_lot
    ON share_daily_lots(subscription_id, period_seq) WHERE kind = 'base' AND status != 'failed';
CREATE INDEX idx_share_daily_lot_work ON share_daily_lots(status, first_day);

-- Why an operation was queued. `handled` flips once its outcome took effect.
CREATE TABLE share_daily_operations (
    operation_id TEXT PRIMARY KEY,
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    purpose TEXT NOT NULL CHECK (purpose IN ('activate', 'expand', 'trial', 'restore', 'resize', 'revoke')),
    lot_id TEXT REFERENCES share_daily_lots(id),
    duration_seconds INTEGER,
    handled INTEGER NOT NULL DEFAULT 0 CHECK (handled IN (0, 1)),
    created_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_share_daily_operation_open ON share_daily_operations(subscription_id) WHERE handled = 0;

-- Unavailability is a fact about a Share. Each subscription intersects it
-- with the time it was actually being served.
CREATE TABLE share_daily_outages (
    share_id TEXT NOT NULL,
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER,
    reason TEXT NOT NULL,
    PRIMARY KEY (share_id, started_ms),
    CHECK (ended_ms IS NULL OR ended_ms >= started_ms)
) STRICT;
CREATE UNIQUE INDEX uq_share_daily_open_outage ON share_daily_outages(share_id) WHERE ended_ms IS NULL;

-- How far availability has been judged. A gap means the Router was down.
CREATE TABLE share_daily_watch (
    share_id TEXT PRIMARY KEY,
    evaluated_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE share_daily_usage (
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    day INTEGER NOT NULL,
    used_picos TEXT NOT NULL,
    watermark INTEGER NOT NULL,
    final INTEGER NOT NULL CHECK (final IN (0, 1)),
    unpriced_requests INTEGER NOT NULL DEFAULT 0,
    received_ms INTEGER NOT NULL,
    PRIMARY KEY (subscription_id, day)
) STRICT;

CREATE TABLE share_daily_settlements (
    lot_id TEXT NOT NULL REFERENCES share_daily_lots(id),
    day INTEGER NOT NULL,
    subscription_id TEXT NOT NULL,
    fee_units INTEGER NOT NULL CHECK (fee_units > 0),
    service_seconds INTEGER NOT NULL CHECK (service_seconds BETWEEN 0 AND 86400),
    down_seconds INTEGER NOT NULL CHECK (down_seconds BETWEEN 0 AND service_seconds),
    quota_usd INTEGER NOT NULL,
    used_picos TEXT,
    usage_source TEXT NOT NULL CHECK (usage_source IN ('not_needed', 'final', 'snapshot', 'none')),
    refund_units INTEGER NOT NULL CHECK (refund_units BETWEEN 0 AND fee_units),
    commission_units INTEGER NOT NULL CHECK (commission_units BETWEEN 0 AND fee_units - refund_units),
    payout TEXT NOT NULL CHECK (payout IN ('none', 'pending', 'disputed', 'credited', 'refunded')),
    unlock_ms INTEGER NOT NULL,
    settled_ms INTEGER NOT NULL,
    paid_ms INTEGER,
    retry_ms INTEGER,
    PRIMARY KEY (lot_id, day),
    CHECK ((payout = 'none') = (refund_units = fee_units))
) STRICT;
CREATE INDEX idx_share_daily_unlock ON share_daily_settlements(payout, unlock_ms);
CREATE INDEX idx_share_daily_settled_day ON share_daily_settlements(subscription_id, day);
CREATE TRIGGER share_daily_settlement_terms BEFORE UPDATE OF lot_id, day, subscription_id, fee_units,
    service_seconds, down_seconds, quota_usd, used_picos, usage_source, refund_units, commission_units,
    settled_ms ON share_daily_settlements
BEGIN SELECT RAISE(ABORT, 'a settled day is final'); END;
CREATE TRIGGER share_daily_settlement_keep BEFORE DELETE ON share_daily_settlements
BEGIN SELECT RAISE(ABORT, 'a settled day is final'); END;

CREATE TABLE share_daily_claims (
    id TEXT PRIMARY KEY,
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    buyer_user_id TEXT NOT NULL,
    day INTEGER NOT NULL,
    reason TEXT NOT NULL,
    opened_ms INTEGER NOT NULL,
    resolved_ms INTEGER,
    resolution TEXT CHECK (resolution IS NULL OR resolution IN ('refund', 'reject')),
    resolved_by TEXT,
    note TEXT,
    UNIQUE (subscription_id, day)
) STRICT;

CREATE TABLE share_daily_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    subject TEXT NOT NULL,
    actor TEXT NOT NULL,
    kind TEXT NOT NULL,
    detail_json TEXT NOT NULL CHECK (json_valid(detail_json)),
    created_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_share_daily_event_subject ON share_daily_events(subject, seq);
CREATE TRIGGER share_daily_event_no_update BEFORE UPDATE ON share_daily_events
BEGIN SELECT RAISE(ABORT, 'daily quota history is immutable'); END;
CREATE TRIGGER share_daily_event_no_delete BEFORE DELETE ON share_daily_events
BEGIN SELECT RAISE(ABORT, 'daily quota history is immutable'); END;

-- What each lot must still hold in escrow, next to what the ledger says.
CREATE VIEW share_daily_mismatches AS
WITH paid AS (
    SELECT lot_id, COUNT(*) AS days, SUM(fee_units) AS fees,
        SUM(refund_units) AS refunded,
        SUM(CASE WHEN payout IN ('credited', 'refunded') THEN fee_units - refund_units ELSE 0 END) AS released
    FROM share_daily_settlements GROUP BY lot_id
)
SELECT l.id FROM share_daily_lots l
LEFT JOIN market_wallet_holds h ON h.id = l.hold_id
LEFT JOIN paid ON paid.lot_id = l.id
WHERE (l.hold_id IS NOT NULL AND (h.id IS NULL OR h.user_id != l.buyer_user_id
        OR h.source_kind != 'share_daily' OR h.source_id != l.id
        OR h.amount_units < l.amount_units
        OR h.remaining_units != CASE WHEN l.status IN ('scheduled', 'pending') THEN h.amount_units ELSE 0 END))
   OR (l.hold_id IS NULL AND l.status NOT IN ('active', 'closed', 'failed'))
   OR COALESCE(paid.fees, 0) > l.amount_units
   OR EXISTS (SELECT 1 FROM share_daily_settlements s WHERE s.lot_id = l.id
        AND (s.fee_units != l.amount_units / l.days
          OR s.day NOT BETWEEN l.first_day AND l.first_day + l.days - 1))
   OR (l.status IN ('scheduled', 'pending', 'failed') AND paid.lot_id IS NOT NULL)
   OR (l.status = 'closed' AND (COALESCE(paid.days, 0) != l.days
        OR paid.refunded + paid.released != l.amount_units))
   OR COALESCE((SELECT SUM(p.signed_units) FROM market_journal_postings p
        WHERE p.account_kind = 'unfulfilled' AND p.subject_id = l.id), 0)
      != CASE WHEN l.status IN ('active', 'closed')
         THEN COALESCE(paid.refunded + paid.released, 0) - l.amount_units ELSE 0 END;

CREATE VIEW share_daily_commission_evidence AS
SELECT j.id AS journal_id, s.lot_id AS subject_id
FROM share_daily_settlements s
JOIN market_journal_transactions j ON j.source_kind = 'share_daily_day'
    AND j.source_id = s.lot_id || ':' || s.day AND j.action = 'commission'
JOIN market_journal_postings p ON p.journal_id = j.id AND p.account_kind = 'platform_commission_revenue'
    AND p.subject_id = s.lot_id AND p.signed_units = -s.commission_units
WHERE s.payout = 'credited' AND s.commission_units > 0;
