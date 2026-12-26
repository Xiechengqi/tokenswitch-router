-- Native v1 Alipay. Rebuild the channel CHECK as in 0151, preserving all ids and triggers.
PRAGMA defer_foreign_keys = ON;

CREATE TEMP TABLE market_payment_channels_0198 AS
SELECT id, gateway_kind, display_name, enabled, sort_order, current_revision,
       created_at, updated_at, version, api_reverify_required, archived_at,
       webhook_verified_at, webhook_verified_revision, previous_webhook_revision,
       previous_webhook_valid_until, rollout_state, promoted_at
FROM market_payment_channels;

DELETE FROM market_payment_channels;
DROP TABLE market_payment_channels;

CREATE TABLE market_payment_channels (
    id TEXT PRIMARY KEY,
    gateway_kind TEXT NOT NULL CHECK (gateway_kind IN ('dujiaopay', 'binance_pay', 'perpay')),
    display_name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    sort_order INTEGER NOT NULL DEFAULT 0,
    current_revision INTEGER NOT NULL DEFAULT 0 CHECK (current_revision >= 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    api_reverify_required INTEGER NOT NULL DEFAULT 0
        CHECK (api_reverify_required IN (0, 1)),
    archived_at TEXT,
    webhook_verified_at TEXT,
    webhook_verified_revision INTEGER,
    previous_webhook_revision INTEGER,
    previous_webhook_valid_until TEXT,
    rollout_state TEXT NOT NULL DEFAULT 'off'
        CHECK (rollout_state IN ('off', 'canary', 'live')),
    promoted_at TEXT
);

INSERT INTO market_payment_channels (
    id, gateway_kind, display_name, enabled, sort_order, current_revision,
    created_at, updated_at, version, api_reverify_required, archived_at,
    webhook_verified_at, webhook_verified_revision, previous_webhook_revision,
    previous_webhook_valid_until, rollout_state, promoted_at
)
SELECT id, gateway_kind, display_name, enabled, sort_order, current_revision,
       created_at, updated_at, version, api_reverify_required, archived_at,
       webhook_verified_at, webhook_verified_revision, previous_webhook_revision,
       previous_webhook_valid_until, rollout_state, promoted_at
FROM market_payment_channels_0198;

DROP TABLE market_payment_channels_0198;

CREATE INDEX idx_market_payment_channels_archived
    ON market_payment_channels(archived_at, sort_order, id);

-- Triggers from 0070 and 0100, recreated verbatim (they are created after the
-- reinsert so it neither re-runs rollout projection nor the default settings).
CREATE TRIGGER trg_market_payment_channel_disable_rollout
AFTER UPDATE OF enabled ON market_payment_channels
WHEN NEW.enabled = 0 AND NEW.rollout_state != 'off'
BEGIN
    UPDATE market_payment_channels SET rollout_state = 'off' WHERE id = NEW.id;
END;

CREATE TRIGGER trg_market_payment_channel_enable_legacy
AFTER UPDATE OF enabled ON market_payment_channels
WHEN NEW.enabled = 1 AND NEW.rollout_state = 'off'
BEGIN
    UPDATE market_payment_channels SET rollout_state = 'live' WHERE id = NEW.id;
END;

CREATE TRIGGER trg_market_payment_channel_insert_rollout
AFTER INSERT ON market_payment_channels
WHEN NEW.enabled = 1 AND NEW.rollout_state = 'off'
BEGIN
    UPDATE market_payment_channels SET rollout_state = 'live' WHERE id = NEW.id;
END;

CREATE TRIGGER trg_market_payment_channel_rollout_projection
AFTER UPDATE OF rollout_state ON market_payment_channels
WHEN (NEW.rollout_state = 'off') != (NEW.enabled = 0)
BEGIN
    UPDATE market_payment_channels
    SET enabled = CASE WHEN NEW.rollout_state = 'off' THEN 0 ELSE 1 END
    WHERE id = NEW.id;
END;

CREATE TRIGGER trg_market_payment_channel_default_settings
AFTER INSERT ON market_payment_channels
BEGIN
    INSERT OR IGNORE INTO market_payment_channel_settings (channel_id, updated_at)
    VALUES (NEW.id, NEW.created_at);
END;

CREATE TRIGGER trg_market_payment_channel_single_active_method
BEFORE UPDATE OF rollout_state, gateway_kind, archived_at ON market_payment_channels
WHEN NEW.rollout_state != 'off' AND NEW.archived_at IS NULL
 AND (OLD.rollout_state = 'off' OR OLD.archived_at IS NOT NULL OR OLD.gateway_kind != NEW.gateway_kind)
 AND EXISTS (SELECT 1 FROM market_payment_channels other
             WHERE other.id != NEW.id AND other.gateway_kind = NEW.gateway_kind
               AND other.rollout_state != 'off' AND other.archived_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'top-up method already has an active channel'); END;

CREATE TRIGGER trg_market_payment_channel_single_active_method_insert
BEFORE INSERT ON market_payment_channels
WHEN (NEW.rollout_state != 'off' OR NEW.enabled = 1) AND NEW.archived_at IS NULL
 AND EXISTS (SELECT 1 FROM market_payment_channels other
             WHERE other.gateway_kind = NEW.gateway_kind
               AND other.rollout_state != 'off' AND other.archived_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'top-up method already has an active channel'); END;

-- A gateway kind never changes after creation: orders, receipts and
-- revisions are interpreted by the kind they were created under.
CREATE TRIGGER trg_market_payment_channel_kind_immutable
BEFORE UPDATE OF gateway_kind ON market_payment_channels
WHEN NEW.gateway_kind != OLD.gateway_kind
BEGIN SELECT RAISE(ABORT, 'payment channel gateway kind is immutable'); END;


CREATE TABLE market_perpay_revisions (
    channel_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    origin TEXT NOT NULL,
    site_id TEXT NOT NULL,
    client_id TEXT NOT NULL,
    webhook_key_id TEXT NOT NULL,
    credit_paused INTEGER NOT NULL DEFAULT 0 CHECK(credit_paused IN (0,1)),
    PRIMARY KEY(channel_id,revision),
    FOREIGN KEY(channel_id,revision) REFERENCES market_payment_channel_revisions(channel_id,revision)
);
CREATE TABLE market_perpay_quotes (
    quote_id TEXT PRIMARY KEY REFERENCES market_topup_quotes(id) ON DELETE CASCADE,
    cny_fen INTEGER NOT NULL CHECK (cny_fen BETWEEN 1 AND 9999999998),
    rate_micros INTEGER NOT NULL CHECK (rate_micros BETWEEN 1000000 AND 20000000),
    source TEXT NOT NULL,
    source_timestamp INTEGER NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE TRIGGER trg_perpay_quote_immutable BEFORE UPDATE ON market_perpay_quotes
BEGIN SELECT RAISE(ABORT, 'immutable PerPay quote'); END;

-- Currency, identity and USD terms come from the immutable quote and parent order.
-- A notification can arrive during creation. Its version is a lower bound for
-- lookup, never evidence of a verified payment.
CREATE TABLE market_perpay_orders (
    order_id TEXT PRIMARY KEY REFERENCES market_topup_orders(id),
    payable_fen INTEGER,
    received_fen INTEGER,
    checkout_status TEXT,
    payment_status TEXT,
    basis TEXT,
    refund_status TEXT,
    notified_version INTEGER NOT NULL DEFAULT 0,
    verified_version INTEGER NOT NULL DEFAULT 0,
    snapshot_hash TEXT,
    review_reason TEXT,
    retry_after INTEGER,
    checked_at TEXT,
    next_check INTEGER,
    lease_until INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    resolved_version INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_market_perpay_due ON market_perpay_orders(next_check,lease_until);

-- The event table requires a parent top-up. Retain even orphan deliveries here.
CREATE TABLE market_perpay_deliveries (
    channel_id TEXT NOT NULL REFERENCES market_payment_channels(id),
    delivery_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    key_revision INTEGER NOT NULL,
    payment_basis TEXT,
    received_fen INTEGER,
    order_id TEXT REFERENCES market_topup_orders(id),
    merchant_order_no TEXT NOT NULL,
    gateway_id TEXT NOT NULL,
    order_version INTEGER NOT NULL,
    digest TEXT NOT NULL,
    outcome TEXT NOT NULL,
    received_at TEXT NOT NULL,
    -- Keep the conflicting digest if a signed delivery id is reused.
    PRIMARY KEY(channel_id,delivery_id,digest)
);
CREATE INDEX idx_market_perpay_delivery_event ON market_perpay_deliveries(channel_id,event_id);
CREATE INDEX idx_market_perpay_delivery_order ON market_perpay_deliveries(order_id,order_version);

CREATE INDEX idx_market_perpay_delivery_exception ON market_perpay_deliveries(event_id)
    WHERE outcome IN ('orphan','conflict');

CREATE TABLE market_perpay_receipts (
    order_id TEXT PRIMARY KEY REFERENCES market_perpay_orders(order_id),
    merchant_fingerprint TEXT NOT NULL,
    gateway_id TEXT NOT NULL,
    cny_fen INTEGER NOT NULL CHECK (cny_fen > 0),
    received_fen INTEGER NOT NULL CHECK (received_fen > 0),
    basis TEXT NOT NULL CHECK (basis IN ('INFERRED','MANUAL')),
    manual INTEGER NOT NULL CHECK (manual IN (0,1)),
    order_version INTEGER NOT NULL CHECK (order_version>0),
    receipt_fingerprint TEXT NOT NULL UNIQUE,
    observed_at TEXT NOT NULL,
    UNIQUE(merchant_fingerprint,gateway_id),
    CHECK (manual = 1 OR (basis='INFERRED' AND received_fen=cny_fen))
);
CREATE TRIGGER trg_perpay_receipt_immutable BEFORE UPDATE ON market_perpay_receipts
BEGIN SELECT RAISE(ABORT, 'immutable PerPay receipt'); END;
CREATE TRIGGER trg_perpay_receipt_keep BEFORE DELETE ON market_perpay_receipts
BEGIN SELECT RAISE(ABORT, 'immutable PerPay receipt'); END;
CREATE TABLE market_perpay_decisions (
    order_id TEXT NOT NULL REFERENCES market_perpay_orders(order_id),
    action TEXT NOT NULL CHECK(action IN ('credit','resolve','refund','reverse')),
    amount_minor INTEGER CHECK(amount_minor IS NULL OR amount_minor>0),
    order_version INTEGER NOT NULL,
    actor TEXT NOT NULL,
    evidence TEXT NOT NULL,
    reason TEXT NOT NULL,
    related_order_id TEXT REFERENCES market_topup_orders(id),
    created_at TEXT NOT NULL,
    PRIMARY KEY(order_id,action,evidence)
);
CREATE UNIQUE INDEX idx_perpay_manual_evidence ON market_perpay_decisions(action,evidence) WHERE action IN ('credit','refund','reverse');
CREATE UNIQUE INDEX idx_perpay_reassigned ON market_perpay_decisions(related_order_id) WHERE action='credit' AND related_order_id IS NOT NULL;
CREATE TRIGGER trg_perpay_decision_immutable BEFORE UPDATE ON market_perpay_decisions
BEGIN SELECT RAISE(ABORT, 'immutable PerPay decision'); END;
CREATE TRIGGER trg_perpay_decision_keep BEFORE DELETE ON market_perpay_decisions
BEGIN SELECT RAISE(ABORT, 'immutable PerPay decision'); END;

-- A recorded external refund is evidence, never an automatic debit.
CREATE VIEW market_perpay_pending_refunds AS
SELECT d.order_id,d.evidence,d.amount_minor FROM market_perpay_decisions d
JOIN market_topup_orders t ON t.id=d.order_id AND t.status='credited'
WHERE d.action='refund' AND NOT EXISTS (
    SELECT 1 FROM market_perpay_decisions r
    WHERE r.order_id=d.order_id AND r.action='reverse' AND r.evidence=d.evidence
);

CREATE VIEW market_topup_observed_receipts AS
SELECT order_id, observed_at FROM market_topup_receipts
UNION ALL SELECT order_id, observed_at FROM market_perpay_receipts;

DROP VIEW market_completed_topup_evidence;
DROP VIEW market_verified_topup_evidence;
CREATE VIEW market_perpay_evidence AS
SELECT t.id,t.channel_id,t.channel_revision,r.manual
FROM market_topup_orders t
JOIN market_payment_channels c ON c.id=t.channel_id AND c.gateway_kind='perpay'
JOIN market_perpay_revisions pr ON pr.channel_id=c.id AND pr.revision=t.channel_revision
JOIN market_perpay_receipts r ON r.order_id=t.id AND r.gateway_id=t.gateway_order_id
    AND r.merchant_fingerprint=t.merchant_fingerprint
JOIN market_perpay_quotes q ON q.quote_id=t.quote_id AND q.cny_fen=r.cny_fen
JOIN market_topup_credit_journal_evidence e ON e.id=t.id
WHERE q.cny_fen=(t.amount_minor*q.rate_micros+500000)/1000000
 AND EXISTS (SELECT 1 FROM market_payment_channel_revisions rev WHERE rev.channel_id=t.channel_id
        AND rev.revision=t.channel_revision AND rev.merchant_fingerprint=r.merchant_fingerprint)
 AND EXISTS (SELECT 1 FROM market_topup_quotes src WHERE src.id=t.quote_id AND src.user_id=t.user_id
        AND src.channel_id=t.channel_id AND src.channel_revision=t.channel_revision AND src.pay_minor=t.amount_minor
        AND src.credit_minor=t.credit_amount_minor AND src.fee_minor=t.platform_fee_minor AND src.policy_version=t.wallet_policy_version)
 AND ((r.manual=0 AND e.action='credit' AND r.received_fen=q.cny_fen AND r.basis='INFERRED'
      AND e.fingerprint=t.user_id||':'||t.amount_minor||':'||r.receipt_fingerprint
          ||CASE WHEN t.platform_fee_minor>0 THEN ':credit='||t.credit_amount_minor||':fee='||t.platform_fee_minor ELSE '' END)
   OR (r.manual=1 AND e.action='credit_manual'
      AND e.fingerprint='manual:'||t.user_id||':'||t.amount_minor||':'||r.receipt_fingerprint
          ||':credit='||t.credit_amount_minor||':fee='||t.platform_fee_minor
      AND EXISTS (SELECT 1 FROM market_topup_owner_actions a WHERE a.order_id=t.id
          AND a.action='credit_manual_claim' AND a.journal_id=t.credited_journal_id AND a.amount_minor=t.amount_minor)));

CREATE VIEW market_verified_topup_evidence AS
SELECT topup.id, topup.channel_id, topup.channel_revision
FROM market_topup_orders topup
JOIN market_topup_credit_journal_evidence evidence ON evidence.id = topup.id AND evidence.action = 'credit'
JOIN market_topup_receipts receipt ON receipt.order_id = topup.id
WHERE NOT EXISTS(SELECT 1 FROM market_perpay_orders p WHERE p.order_id=topup.id)
 AND topup.gateway_order_id IS NOT NULL AND receipt.confirmations > 0
 AND receipt.chain != '' AND receipt.token_id != '' AND receipt.tx_id != '' AND receipt.settled_amount != ''
 AND evidence.fingerprint = topup.user_id || ':' || topup.amount_minor || ':' || receipt.receipt_fingerprint
     || CASE WHEN topup.platform_fee_minor > 0
         THEN ':credit=' || topup.credit_amount_minor || ':fee=' || topup.platform_fee_minor ELSE '' END
UNION ALL SELECT id,channel_id,channel_revision FROM market_perpay_evidence WHERE manual=0;

-- Manual merchant claims are valid financial credits, not live chain proof.
CREATE VIEW market_completed_topup_evidence AS
SELECT id FROM market_verified_topup_evidence
UNION
SELECT e.id FROM market_topup_credit_journal_evidence e
JOIN market_topup_receipts r ON r.order_id = e.id
JOIN market_topup_owner_actions a ON a.order_id = e.id AND a.action = 'credit_manual_claim'
JOIN market_topup_orders t ON t.id = e.id AND a.journal_id = t.credited_journal_id AND a.amount_minor = t.amount_minor
WHERE NOT EXISTS(SELECT 1 FROM market_perpay_orders p WHERE p.order_id=e.id)
 AND e.action = 'credit_manual'
 AND r.chain != '' AND r.token_id != '' AND r.tx_id != '' AND r.receipt_fingerprint != ''
 AND (e.fingerprint = 'manual:' || t.user_id || ':' || t.amount_minor || ':' || r.receipt_fingerprint
        || ':credit=' || COALESCE(t.credit_amount_minor, t.amount_minor) || ':fee=' || t.platform_fee_minor
   OR (t.credit_amount_minor IS NULL AND t.platform_fee_minor = 0
       AND e.fingerprint = 'manual:' || t.user_id || ':' || t.amount_minor || ':' || r.receipt_fingerprint))
UNION SELECT id FROM market_perpay_evidence WHERE manual=1;
