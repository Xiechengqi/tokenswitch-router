-- Group buying: buyers reserve money for a kind of subscription the seller has
-- not bought yet. Once the target is met the seller has a day to put a real
-- Share behind it. Nothing is ever paid out before that Share serves.
CREATE TABLE share_daily_pools (
    id TEXT PRIMARY KEY,
    provider_user_id TEXT NOT NULL,
    provider_email TEXT NOT NULL,
    plan TEXT NOT NULL,
    total_daily_usd INTEGER NOT NULL CHECK (total_daily_usd BETWEEN 5 AND 100000 AND total_daily_usd % 5 = 0),
    min_daily_usd INTEGER NOT NULL CHECK (min_daily_usd >= 5 AND min_daily_usd % 5 = 0),
    rate_milli INTEGER NOT NULL CHECK (rate_milli BETWEEN 1 AND 1000),
    trial_enabled INTEGER NOT NULL CHECK (trial_enabled IN (0, 1)),
    target_daily_usd INTEGER NOT NULL CHECK (target_daily_usd % 5 = 0),
    status TEXT NOT NULL CHECK (status IN ('open', 'reached', 'bound', 'failed')),
    closes_ms INTEGER NOT NULL,
    reached_ms INTEGER,
    bind_by_ms INTEGER,
    offer_id TEXT UNIQUE REFERENCES share_daily_offers(id),
    end_reason TEXT CHECK (end_reason IS NULL OR end_reason IN ('target_missed', 'cancelled', 'not_delivered', 'gave_up')),
    ended_ms INTEGER,
    created_ms INTEGER NOT NULL,
    CHECK (min_daily_usd <= target_daily_usd AND target_daily_usd <= total_daily_usd),
    CHECK ((bind_by_ms IS NULL) = (reached_ms IS NULL)),
    CHECK (status = 'failed' OR (reached_ms IS NULL) = (status = 'open')),
    CHECK ((offer_id IS NOT NULL) = (status = 'bound')),
    CHECK ((end_reason IS NOT NULL) = (status = 'failed')),
    CHECK ((ended_ms IS NOT NULL) = (status IN ('bound', 'failed')))
) STRICT;
CREATE INDEX idx_share_daily_pool_status ON share_daily_pools(status, closes_ms);
CREATE INDEX idx_share_daily_pool_seller ON share_daily_pools(provider_user_id, status);

-- A member becomes the lot of the same id when the Share arrives, so the money
-- reserved here is never released and reserved again on the way.
CREATE TABLE share_daily_pool_members (
    id TEXT PRIMARY KEY,
    pool_id TEXT NOT NULL REFERENCES share_daily_pools(id),
    buyer_user_id TEXT NOT NULL,
    buyer_email TEXT NOT NULL,
    daily_usd INTEGER NOT NULL CHECK (daily_usd > 0 AND daily_usd % 5 = 0),
    amount_units INTEGER NOT NULL CHECK (amount_units > 0),
    commission_bps INTEGER NOT NULL CHECK (commission_bps BETWEEN 0 AND 10000),
    commission_version INTEGER NOT NULL,
    hold_id TEXT NOT NULL UNIQUE,
    request_key TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('held', 'released', 'bound')),
    subscription_id TEXT UNIQUE REFERENCES share_daily_subscriptions(id),
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    UNIQUE (buyer_user_id, request_key),
    CHECK ((subscription_id IS NOT NULL) = (status = 'bound'))
) STRICT;
CREATE UNIQUE INDEX uq_share_daily_pool_member
    ON share_daily_pool_members(pool_id, buyer_user_id) WHERE status != 'released';
CREATE INDEX idx_share_daily_pool_buyer ON share_daily_pool_members(buyer_user_id, status);

DROP VIEW share_daily_mismatches;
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
         THEN COALESCE(paid.refunded + paid.released, 0) - l.amount_units ELSE 0 END
UNION ALL
SELECT m.id FROM share_daily_pool_members m
JOIN share_daily_pools p ON p.id = m.pool_id
LEFT JOIN market_wallet_holds h ON h.id = m.hold_id
WHERE h.id IS NULL OR h.user_id != m.buyer_user_id
   OR h.source_kind != 'share_daily' OR h.source_id != m.id OR h.amount_units != m.amount_units
   OR (m.status = 'held' AND h.remaining_units != h.amount_units)
   OR (m.status = 'released' AND h.remaining_units != 0)
   OR (m.status = 'held') != (p.status IN ('open', 'reached') AND m.status != 'released')
   OR (m.status = 'bound') != EXISTS (SELECT 1 FROM share_daily_lots l
        WHERE l.id = m.id AND l.hold_id = m.hold_id AND l.subscription_id = m.subscription_id);
