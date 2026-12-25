-- A whole Share rented to one buyer. Its money is that of any other daily
-- subscription: one part of a nominal $10 a day, where a rate of one
-- thousandth is one cent a day. Nothing limits the buyer to those $10.
ALTER TABLE share_daily_offers ADD COLUMN whole INTEGER NOT NULL DEFAULT 0 CHECK (whole IN (0, 1));
ALTER TABLE share_daily_subscriptions ADD COLUMN whole INTEGER NOT NULL DEFAULT 0 CHECK (whole IN (0, 1));
-- The plan behind the Share when the current period began, if it is known.
ALTER TABLE share_daily_subscriptions ADD COLUMN plan TEXT;
CREATE INDEX idx_share_daily_whole ON share_daily_subscriptions(status, share_id) WHERE whole = 1;
-- The Client reports what else runs on an account that is rented out.
ALTER TABLE share_daily_clients ADD COLUMN whole INTEGER NOT NULL DEFAULT 0 CHECK (whole IN (0, 1));

-- What the seller's side and the renter used of the account on one UTC day.
-- `counted_picos` leaves out what the seller needed while the Share was down.
CREATE TABLE share_daily_self_use (
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    day INTEGER NOT NULL,
    seen_picos TEXT NOT NULL,
    counted_picos TEXT NOT NULL,
    requests INTEGER NOT NULL,
    renter_picos TEXT NOT NULL,
    renter_requests INTEGER NOT NULL,
    windows_json TEXT NOT NULL CHECK (json_valid(windows_json)),
    warned_ms INTEGER,
    received_ms INTEGER NOT NULL,
    PRIMARY KEY (subscription_id, day)
) STRICT;

-- Days on which the seller used the rented account for themselves. What the
-- Client metered stands at once; what only the provider's own percentage
-- suggests counts after an administrator has confirmed it.
CREATE TABLE share_daily_private_use (
    id TEXT PRIMARY KEY,
    subscription_id TEXT NOT NULL REFERENCES share_daily_subscriptions(id),
    share_id TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    day INTEGER NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('metered', 'official')),
    gap_milli INTEGER CHECK ((gap_milli IS NOT NULL) = (source = 'official')),
    status TEXT NOT NULL CHECK (status IN ('suspected', 'confirmed', 'dismissed')),
    note TEXT,
    decided_by TEXT,
    decided_ms INTEGER,
    created_ms INTEGER NOT NULL,
    UNIQUE (subscription_id, day, source)
) STRICT;
CREATE INDEX idx_share_daily_private_seller ON share_daily_private_use(provider_user_id, status, created_ms);

-- The provider's percentage next to the metered usage, to notice use that
-- never passed through the Client. `best_picos` is the most one thousandth of
-- the window was ever worth.
CREATE TABLE share_daily_readings (
    share_id TEXT PRIMARY KEY,
    subscription_id TEXT,
    best_picos TEXT NOT NULL,
    from_milli INTEGER NOT NULL,
    from_picos TEXT NOT NULL,
    used_milli INTEGER NOT NULL,
    metered_picos TEXT NOT NULL,
    observed_ms INTEGER NOT NULL
) STRICT;
