-- Keep the existing share/paid permission and pending-request scope.
CREATE TABLE market_access_requests_new (
    id TEXT PRIMARY KEY,
    supplier_user_id TEXT NOT NULL,
    supplier_email TEXT NOT NULL,
    buyer_user_id TEXT NOT NULL,
    buyer_email TEXT NOT NULL,
    product_kind TEXT NOT NULL CHECK (product_kind IN ('share', 'client_host')),
    pricing_kind TEXT NOT NULL CHECK (pricing_kind IN ('free', 'paid')),
    target_kind TEXT NOT NULL CHECK (target_kind IN ('share_seat', 'client_host', 'share_daily_offer', 'share_daily_pool')),
    target_id TEXT NOT NULL,
    target_label TEXT NOT NULL,
    daily_rate_minor INTEGER,
    currency TEXT,
    status TEXT NOT NULL CHECK (status IN ('requested', 'approved', 'rejected', 'cancelled')),
    revision INTEGER NOT NULL DEFAULT 1,
    requested_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by_user_id TEXT,
    resolution_reason TEXT,
    resolution_note TEXT,
    pricing_model TEXT NOT NULL DEFAULT 'free'
        CHECK (pricing_model IN ('free', 'legacy_metered_daily', 'prepaid_calendar_month', 'daily_quota')),
    cycle_price_minor INTEGER CHECK (cycle_price_minor IS NULL OR cycle_price_minor > 0),
    billing_interval TEXT CHECK (billing_interval IS NULL OR billing_interval = 'calendar_month')
);

INSERT INTO market_access_requests_new (
    id, supplier_user_id, supplier_email, buyer_user_id, buyer_email, product_kind, pricing_kind,
    target_kind, target_id, target_label, daily_rate_minor, currency, status, revision, requested_at,
    resolved_at, resolved_by_user_id, resolution_reason, resolution_note,
    pricing_model, cycle_price_minor, billing_interval
)
SELECT id, supplier_user_id, supplier_email, buyer_user_id, buyer_email, product_kind, pricing_kind,
    target_kind, target_id, target_label, daily_rate_minor, currency, status, revision, requested_at,
    resolved_at, resolved_by_user_id, resolution_reason, resolution_note,
    pricing_model, cycle_price_minor, billing_interval
FROM market_access_requests;

DROP TABLE market_access_requests;
ALTER TABLE market_access_requests_new RENAME TO market_access_requests;
CREATE UNIQUE INDEX uq_market_access_request_requested
    ON market_access_requests(supplier_user_id, buyer_user_id, product_kind, pricing_kind)
    WHERE status = 'requested';
CREATE INDEX idx_market_access_requests_supplier
    ON market_access_requests(supplier_user_id, status, requested_at DESC);
CREATE INDEX idx_market_access_requests_buyer
    ON market_access_requests(buyer_user_id, status, requested_at DESC);
