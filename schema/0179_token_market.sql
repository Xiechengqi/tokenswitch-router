-- First-party metered orders. Share grants are the only seller opt-in.
CREATE TABLE token_market_settings (
    id INTEGER PRIMARY KEY CHECK(id=1),
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    scope_secret TEXT NOT NULL DEFAULT (lower(hex(randomblob(32)))) CHECK(length(scope_secret)=64),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0)
);
INSERT INTO token_market_settings(id) VALUES(1);

-- What buyers pay for a provider type's models, in millionths of the list price.
CREATE TABLE token_market_suppliers (
    provider_type TEXT PRIMARY KEY,
    coefficient_ppm INTEGER NOT NULL CHECK(coefficient_ppm BETWEEN 1 AND 100000000)
);
INSERT INTO token_market_suppliers VALUES('codex_oauth',100000);

CREATE TABLE token_market_products (
    model TEXT PRIMARY KEY,
    price_key TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    -- Accepted provider types. A value replaces the supplier's coefficient for
    -- this model only; null follows the supplier.
    sources_json TEXT NOT NULL CHECK(json_type(sources_json)='object'),
    revision INTEGER NOT NULL
);
CREATE TABLE token_market_audit (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    actor TEXT NOT NULL, action TEXT NOT NULL, subject TEXT NOT NULL,
    details_json TEXT NOT NULL, created_ms INTEGER NOT NULL
);
CREATE INDEX token_market_audit_subject ON token_market_audit(subject,seq);

CREATE TABLE token_market_keys (
    id TEXT PRIMARY KEY,
    buyer TEXT NOT NULL, key_hash TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, suffix TEXT NOT NULL, auth_version INTEGER NOT NULL,
    created_ms INTEGER NOT NULL, revoked_ms INTEGER,
    -- {supplier: null | [model]}. NULL allows everything, and a supplier
    -- without a list allows all its models, including future ones.
    scope_json TEXT CHECK(scope_json IS NULL OR json_type(scope_json)='object'),
    -- A ceiling on what the key may spend. No money is set aside for it.
    limit_units INTEGER CHECK(limit_units>0),
    limit_period TEXT NOT NULL DEFAULT 'total' CHECK(limit_period IN ('day','month','total')),
    expires_ms INTEGER, paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0,1)),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0)
);
CREATE INDEX token_market_keys_buyer ON token_market_keys(buyer,revoked_ms);

-- A suspended identity cannot bypass a block by creating new Shares.
CREATE TABLE token_market_blocks (
    kind TEXT NOT NULL CHECK(kind IN ('seller','share','buyer')),
    subject TEXT NOT NULL, reason TEXT NOT NULL, PRIMARY KEY(kind,subject)
);
CREATE TABLE token_market_circuits (
    scope TEXT PRIMARY KEY,
    generation INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    -- Outcomes that prove nothing alone. A run of them is a failure.
    suspects INTEGER NOT NULL DEFAULT 0,
    until_ms INTEGER NOT NULL DEFAULT 0,
    probe TEXT,
    reason TEXT NOT NULL DEFAULT '',
    touched_ms INTEGER NOT NULL
);
CREATE TABLE token_market_turns (
    model TEXT NOT NULL, pool TEXT NOT NULL, last_turn INTEGER NOT NULL,
    PRIMARY KEY(model,pool)
);
CREATE TABLE token_market_sessions (
    session_key TEXT PRIMARY KEY, share_id TEXT NOT NULL,
    binding TEXT NOT NULL, expires_ms INTEGER NOT NULL,
    -- Leading input items that predate this binding. Their encrypted
    -- reasoning belongs to another account and cannot be replayed.
    foreign_items INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX token_market_sessions_expiry ON token_market_sessions(expires_ms);

-- No FK to mutable installation, User, Share or provider configuration.
-- Each financial fact survives retirement and keeps its original immutable terms.
CREATE TABLE token_market_orders (
    id TEXT PRIMARY KEY, buyer TEXT NOT NULL, key_id TEXT NOT NULL,
    idem TEXT NOT NULL, request_hash TEXT NOT NULL, model TEXT NOT NULL,
    terms_json TEXT NOT NULL, hold_id TEXT NOT NULL UNIQUE REFERENCES market_wallet_holds(id),
    started_ms INTEGER NOT NULL, deadline_ms INTEGER NOT NULL, cancel_ms INTEGER,
    status TEXT NOT NULL CHECK(status IN ('active','awaiting_usage','success','buyer_cancelled','failed','interrupted')),
    seller TEXT, share_id TEXT, attempt_id TEXT, usage_json TEXT,
    -- Provider type of the current attempt. It decides the coefficient in terms_json.
    supplier TEXT,
    completed_ms INTEGER, reason TEXT, reference_id TEXT,
    due_units INTEGER NOT NULL DEFAULT 0 CHECK(due_units>=0),
    paid_units INTEGER NOT NULL DEFAULT 0 CHECK(paid_units BETWEEN 0 AND due_units),
    fee_units INTEGER NOT NULL DEFAULT 0 CHECK(fee_units BETWEEN 0 AND paid_units),
    remainder_before INTEGER NOT NULL DEFAULT 0, remainder_after INTEGER NOT NULL DEFAULT 0,
    fee_before INTEGER NOT NULL DEFAULT 0, fee_after INTEGER NOT NULL DEFAULT 0,
    -- Bounds fixed at admission. A receipt beyond them is never charged.
    input_estimate INTEGER NOT NULL CHECK(input_estimate>=0),
    input_cap INTEGER NOT NULL CHECK(input_cap>=input_estimate), output_cap INTEGER NOT NULL CHECK(output_cap>0),
    -- Counted against the key's limit until the real charge is known.
    reserve_units INTEGER NOT NULL CHECK(reserve_units>=0),
    settlement_seq INTEGER UNIQUE, payout TEXT CHECK(payout IN ('pending','disputed','refunded','credited')),
    unlock_ms INTEGER, paid_out_ms INTEGER, settled_ms INTEGER, retry_ms INTEGER,
    UNIQUE(buyer,idem),
    CHECK(paid_units=0 OR (seller IS NOT NULL AND payout IS NOT NULL AND unlock_ms IS NOT NULL)),
    CHECK((status IN ('active','awaiting_usage'))=(settlement_seq IS NULL))
);
CREATE INDEX token_market_orders_wait ON token_market_orders(status,deadline_ms);
CREATE INDEX token_market_orders_credit ON token_market_orders(payout,unlock_ms);
CREATE INDEX token_market_orders_reference ON token_market_orders(buyer,key_id,model,status,settlement_seq DESC);
CREATE INDEX token_market_orders_seller ON token_market_orders(seller,started_ms DESC);
CREATE INDEX token_market_orders_buyer ON token_market_orders(buyer,started_ms DESC);
CREATE INDEX token_market_orders_key ON token_market_orders(key_id,started_ms DESC);
CREATE INDEX token_market_orders_history ON token_market_orders(started_ms DESC);
CREATE INDEX token_market_orders_share ON token_market_orders(share_id,started_ms);
CREATE INDEX token_market_orders_active ON token_market_orders(buyer) WHERE settlement_seq IS NULL;
CREATE INDEX token_market_orders_product ON token_market_orders(model,started_ms);

CREATE TABLE token_market_attempts (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    order_id TEXT NOT NULL REFERENCES token_market_orders(id),
    position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 3),
    seller TEXT NOT NULL, share_id TEXT NOT NULL, model TEXT NOT NULL, pool TEXT NOT NULL,
    binding TEXT NOT NULL, generation INTEGER NOT NULL, account_generation INTEGER NOT NULL,
    started_ms INTEGER NOT NULL, dispatched_ms INTEGER, output_ms INTEGER,
    finished_ms INTEGER, result TEXT, http_status INTEGER, usage_revision INTEGER,
    UNIQUE(order_id,position), UNIQUE(order_id,pool)
);
CREATE INDEX token_market_attempts_pool ON token_market_attempts(pool,model) WHERE finished_ms IS NULL;
CREATE INDEX token_market_attempts_share ON token_market_attempts(share_id,finished_ms);
CREATE UNIQUE INDEX token_market_attempts_active ON token_market_attempts(order_id) WHERE finished_ms IS NULL;
-- A buyer's request for review. It notifies the Owner and never moves money.
CREATE TABLE token_market_claims (
    order_id TEXT PRIMARY KEY REFERENCES token_market_orders(id),
    buyer TEXT NOT NULL, reason TEXT NOT NULL, created_ms INTEGER NOT NULL,
    resolved_ms INTEGER, resolution TEXT CHECK(resolution IN ('refunded','released','dismissed')),
    CHECK((resolved_ms IS NULL)=(resolution IS NULL))
);
CREATE INDEX token_market_claims_open ON token_market_claims(buyer) WHERE resolved_ms IS NULL;
CREATE TABLE token_market_carry (
    subject TEXT PRIMARY KEY, numerator INTEGER NOT NULL CHECK(numerator>=0)
);
CREATE TABLE token_market_availability (
    minute INTEGER NOT NULL, model TEXT NOT NULL, supplier TEXT NOT NULL,
    pools INTEGER NOT NULL, busy INTEGER NOT NULL,
    PRIMARY KEY(minute,model,supplier)
);
CREATE INDEX token_market_availability_model ON token_market_availability(model,supplier,minute);


CREATE INDEX token_market_attempts_last_turn ON token_market_attempts(share_id,model,seq DESC);
CREATE INDEX token_market_circuits_probe ON token_market_circuits(probe) WHERE probe IS NOT NULL;

-- An earning is not spendable until the seller's wallet has actually been
-- credited. Both sides of every movement are checked against the original order.
CREATE VIEW token_market_commission_evidence AS
SELECT j.id AS journal_id, o.id AS subject_id
FROM token_market_orders o JOIN market_journal_transactions j
 ON j.source_kind='token_order' AND j.source_id=o.id AND j.action='commission'
JOIN market_journal_postings p ON p.journal_id=j.id AND p.account_kind='platform_commission_revenue'
 AND p.subject_id=o.id AND p.signed_units=-o.fee_units
WHERE o.payout='credited' AND o.fee_units>0;

CREATE VIEW token_market_verified_orders AS
SELECT o.id FROM token_market_orders o
JOIN market_wallet_holds h ON h.id=o.hold_id AND h.user_id=o.buyer AND h.source_id=o.id
 AND h.source_kind='token_order' AND h.amount_units=864000 AND h.purpose='generation'
WHERE h.remaining_units=CASE WHEN o.settlement_seq IS NULL THEN h.amount_units ELSE 0 END
 AND (o.settlement_seq IS NULL OR EXISTS (SELECT 1 FROM token_market_audit a
 WHERE a.seq=o.settlement_seq AND a.action='settle' AND a.subject=o.id
 AND json_extract(a.details_json,'$.paid')=o.paid_units AND json_extract(a.details_json,'$.fee')=o.fee_units
 AND json_extract(a.details_json,'$.due')=o.due_units AND json_extract(a.details_json,'$.status')=o.status))
 AND COALESCE((SELECT sum(signed_units) FROM market_journal_postings p
 WHERE p.account_kind='unfulfilled' AND p.subject_id=o.id),0)
 =CASE WHEN o.payout IN ('pending','disputed') THEN -o.paid_units ELSE 0 END
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action IN ('capture','supplement')
 AND p.account_kind IN ('wallet_held','wallet_available') AND p.subject_id=o.buyer),0)=o.paid_units
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action='refund'
 AND p.account_kind='wallet_available' AND p.subject_id=o.buyer),0)=CASE WHEN o.payout='refunded' THEN -o.paid_units ELSE 0 END
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action='credit'
 AND p.account_kind='wallet_available' AND p.subject_id=o.seller),0)=CASE WHEN o.payout='credited' THEN o.fee_units-o.paid_units ELSE 0 END
 AND (o.fee_units=0 OR o.payout!='credited' OR EXISTS(SELECT 1 FROM token_market_commission_evidence e WHERE e.subject_id=o.id));

CREATE TRIGGER token_market_audit_no_update BEFORE UPDATE ON token_market_audit
BEGIN SELECT RAISE(ABORT,'market audit is immutable'); END;
CREATE TRIGGER token_market_audit_no_delete BEFORE DELETE ON token_market_audit
BEGIN SELECT RAISE(ABORT,'market audit is immutable'); END;
CREATE TRIGGER token_market_preserve_terms BEFORE UPDATE OF id,buyer,key_id,idem,request_hash,model,hold_id,started_ms,
    input_estimate,input_cap,output_cap ON token_market_orders
BEGIN SELECT RAISE(ABORT,'admission terms are immutable'); END;
-- Moving a running order to another supplier changes its coefficient and nothing else.
CREATE TRIGGER token_market_supplier_terms BEFORE UPDATE OF terms_json ON token_market_orders
WHEN NEW.terms_json IS NOT OLD.terms_json AND (OLD.status='active' AND NEW.supplier IS NOT OLD.supplier
    AND json_remove(NEW.terms_json,'$.coefficientPpm')=json_remove(OLD.terms_json,'$.coefficientPpm')) IS NOT TRUE
BEGIN SELECT RAISE(ABORT,'admission terms are immutable'); END;
CREATE TRIGGER token_market_no_rebill BEFORE UPDATE OF supplier,terms_json,reserve_units,seller,share_id,attempt_id,status,due_units,paid_units,fee_units,
    settlement_seq,usage_json,reference_id,remainder_before,remainder_after,fee_before,fee_after,cancel_ms,settled_ms,
    completed_ms,unlock_ms,reason,deadline_ms ON token_market_orders
WHEN OLD.settlement_seq IS NOT NULL BEGIN SELECT RAISE(ABORT,'settled order is immutable'); END;
CREATE TRIGGER token_market_no_reopen BEFORE UPDATE OF payout,paid_out_ms ON token_market_orders
WHEN OLD.settlement_seq IS NOT NULL AND (
    (OLD.payout='pending' AND NEW.payout IN ('disputed','refunded','credited')) OR
    (OLD.payout='disputed' AND NEW.payout IN ('pending','refunded'))
) IS NOT TRUE BEGIN SELECT RAISE(ABORT,'invalid payout transition'); END;
CREATE TRIGGER token_market_no_delete BEFORE DELETE ON token_market_orders
BEGIN SELECT RAISE(ABORT,'orders are retained'); END;

-- Read-only combination for the account income page. Do not feed these
-- orders into the rental payout worker or count them as rental liabilities.
CREATE VIEW market_provider_display_income AS
 SELECT * FROM market_provider_income_view
 UNION ALL
 SELECT id,seller,strftime('%Y-%m-%dT%H:%M:%fZ',settled_ms/1000.0,'unixepoch'),
    paid_units-fee_units,paid_units,fee_units,
    CASE WHEN payout='refunded' THEN fee_units ELSE 0 END,
    json_extract(terms_json,'$.commissionBps'),json_extract(terms_json,'$.commissionVersion'),
    CASE WHEN payout='refunded' THEN paid_units-fee_units ELSE 0 END,
    CASE WHEN payout='credited' THEN paid_units-fee_units ELSE 0 END,0,
    CASE WHEN payout='credited' THEN paid_units-fee_units ELSE 0 END,
    strftime('%Y-%m-%dT%H:%M:%fZ',completed_ms/1000.0,'unixepoch'),
    strftime('%Y-%m-%dT%H:%M:%fZ',unlock_ms/1000.0,'unixepoch'),
    payout='disputed','token_order',0
 FROM token_market_orders WHERE paid_units>0;

-- Dashboard reads must not parse all historical usage/price documents
-- under the shared database lock. These counters are rebuildable and never
-- used to decide a charge, refund, credit or available wallet balance. The
-- 'key' audience only decides whether a key may start another request.
CREATE TABLE token_market_daily (
    audience TEXT NOT NULL, subject TEXT NOT NULL, share_id TEXT NOT NULL, model TEXT NOT NULL,
    start_day INTEGER NOT NULL, settlement_day INTEGER NOT NULL,
    requests INTEGER NOT NULL, successes INTEGER NOT NULL, shortfalls INTEGER NOT NULL,
    cancelled INTEGER NOT NULL, dropped INTEGER NOT NULL, first_sale_ms INTEGER,
    cache_reads INTEGER NOT NULL, inputs INTEGER NOT NULL, shortfall_units INTEGER NOT NULL,
    gross INTEGER NOT NULL, fee INTEGER NOT NULL, pending INTEGER NOT NULL,
    disputed INTEGER NOT NULL, credited INTEGER NOT NULL,
    PRIMARY KEY(audience,subject,share_id,model,start_day,settlement_day)
) WITHOUT ROWID;
CREATE VIEW token_market_contributions AS
 SELECT o.id, audience,
    CASE audience WHEN 'seller' THEN o.seller WHEN 'buyer' THEN o.buyer WHEN 'key' THEN o.key_id ELSE '' END AS subject,
    CASE audience WHEN 'seller' THEN o.share_id ELSE '' END AS share_id,
    o.model,o.started_ms/86400000 AS start_day,o.settled_ms/86400000 AS settlement_day,
    1 AS requests,o.status='success' AS successes,o.due_units>o.paid_units AS shortfalls,
    o.status='buyer_cancelled' AS cancelled,(o.status='interrupted' AND o.reason IN ('downstream_closed','downstream_stalled')) AS dropped,
    CASE WHEN o.paid_units>0 THEN o.settled_ms END AS first_sale_ms,
    -- A stopped order stores an estimate, not measured usage.
    iif(o.status='success',coalesce(json_extract(o.usage_json,'$.cacheRead'),0),0) AS cache_reads,
    iif(o.status='success',coalesce(json_extract(o.usage_json,'$.freshInput')+json_extract(o.usage_json,'$.cacheRead')+
        json_extract(o.usage_json,'$.cacheWrite5m')+json_extract(o.usage_json,'$.cacheWrite1h')+
        json_extract(o.usage_json,'$.cacheWriteUnknown'),0),0) AS inputs,
    o.due_units-o.paid_units AS shortfall_units,
    CASE WHEN o.payout='refunded' THEN 0 ELSE o.paid_units END AS gross,
    CASE WHEN o.payout='refunded' THEN 0 ELSE o.fee_units END AS fee,
    CASE WHEN o.payout='pending' THEN o.paid_units-o.fee_units ELSE 0 END AS pending,
    CASE WHEN o.payout='disputed' THEN o.paid_units-o.fee_units ELSE 0 END AS disputed,
    CASE WHEN o.payout='credited' THEN o.paid_units-o.fee_units ELSE 0 END AS credited
 FROM token_market_orders o CROSS JOIN
 (SELECT 'admin' AS audience UNION ALL SELECT 'buyer' UNION ALL SELECT 'seller' UNION ALL SELECT 'key')
 WHERE settlement_seq IS NOT NULL AND (audience!='seller' OR (o.seller IS NOT NULL AND o.share_id IS NOT NULL))
 AND (audience!='key' OR o.key_id!='web');

CREATE VIEW token_market_daily_rebuilt AS
 SELECT audience,subject,share_id,model,start_day,settlement_day,
        sum(requests) requests,sum(successes) successes,sum(shortfalls) shortfalls,
        sum(cancelled) cancelled,sum(dropped) dropped,min(first_sale_ms) first_sale_ms,
        sum(cache_reads) cache_reads,sum(inputs) inputs,sum(shortfall_units) shortfall_units,
        sum(gross) gross,sum(fee) fee,sum(pending) pending,sum(disputed) disputed,sum(credited) credited
 FROM token_market_contributions GROUP BY audience,subject,share_id,model,start_day,settlement_day;

CREATE TRIGGER token_market_daily_settle AFTER UPDATE OF settlement_seq ON token_market_orders
WHEN OLD.settlement_seq IS NULL AND NEW.settlement_seq IS NOT NULL BEGIN
 INSERT INTO token_market_daily SELECT audience,subject,share_id,model,start_day,settlement_day,
    requests,successes,shortfalls,cancelled,dropped,first_sale_ms,cache_reads,inputs,shortfall_units,
    gross,fee,pending,disputed,credited FROM token_market_contributions WHERE id=NEW.id
 ON CONFLICT DO UPDATE SET requests=requests+1, successes=successes+excluded.successes,
    shortfalls=shortfalls+excluded.shortfalls, cancelled=cancelled+excluded.cancelled,
    dropped=dropped+excluded.dropped,
    first_sale_ms=coalesce(min(first_sale_ms,excluded.first_sale_ms),first_sale_ms,excluded.first_sale_ms),
    cache_reads=cache_reads+excluded.cache_reads, inputs=inputs+excluded.inputs,
    shortfall_units=shortfall_units+excluded.shortfall_units,
    gross=gross+excluded.gross,fee=fee+excluded.fee,pending=pending+excluded.pending;
END;
CREATE TRIGGER token_market_daily_payout AFTER UPDATE OF payout ON token_market_orders
WHEN OLD.settlement_seq IS NOT NULL AND NEW.payout IS NOT OLD.payout BEGIN
 UPDATE token_market_daily SET
    gross=gross-(NEW.payout='refunded')*OLD.paid_units,
    fee=fee-(NEW.payout='refunded')*OLD.fee_units,
    pending=pending+((NEW.payout='pending')-(OLD.payout='pending'))*(OLD.paid_units-OLD.fee_units),
    disputed=disputed+((NEW.payout='disputed')-(OLD.payout='disputed'))*(OLD.paid_units-OLD.fee_units),
    credited=credited+(NEW.payout='credited')*(OLD.paid_units-OLD.fee_units)
 WHERE (audience,subject,share_id) IN (('admin','',''),('buyer',OLD.buyer,''),('key',OLD.key_id,''),('seller',OLD.seller,OLD.share_id))
 AND model=OLD.model AND start_day=OLD.started_ms/86400000 AND settlement_day=OLD.settled_ms/86400000;
END;

