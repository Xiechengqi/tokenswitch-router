-- Absence of a contract denotes a historical order. Never reinterpret it.
CREATE TABLE token_market_contracts(
 order_id TEXT PRIMARY KEY REFERENCES token_market_orders(id), version INTEGER NOT NULL CHECK(version IN (1,2)),
 wait_ms INTEGER NOT NULL, stop_limit INTEGER NOT NULL,
 output_estimate INTEGER NOT NULL DEFAULT 0, measured TEXT,
 delivered_ms INTEGER, candidate_ms INTEGER, due_ms INTEGER, session_json TEXT,
 decision_json TEXT, stop_json TEXT
);
CREATE INDEX token_market_evidence_wait ON token_market_contracts(due_ms) WHERE due_ms IS NOT NULL;
CREATE TRIGGER token_market_preserve_contract BEFORE UPDATE OF order_id,version,wait_ms,stop_limit ON token_market_contracts
 BEGIN SELECT RAISE(ABORT,'immutable market contract'); END;
CREATE TRIGGER token_market_preserve_decision BEFORE UPDATE OF decision_json,stop_json ON token_market_contracts
 WHEN OLD.decision_json IS NOT NULL OR OLD.stop_json IS NOT NULL
 BEGIN SELECT RAISE(ABORT,'immutable market decision'); END;
CREATE TABLE token_market_evidence(
 attempt TEXT NOT NULL REFERENCES token_market_attempts(id), source TEXT NOT NULL, revision INTEGER NOT NULL,
 observed_ms INTEGER NOT NULL, facts TEXT NOT NULL, PRIMARY KEY(attempt,source,revision,facts)
);
CREATE TRIGGER token_market_immutable_evidence BEFORE UPDATE ON token_market_evidence
 BEGIN SELECT RAISE(ABORT,'immutable market evidence'); END;
CREATE TABLE token_market_exceptions(
 order_id TEXT PRIMARY KEY REFERENCES token_market_orders(id), reason TEXT NOT NULL, created_ms INTEGER NOT NULL,
 closed_ms INTEGER, closed_by TEXT, disposition TEXT
);
CREATE INDEX token_market_exception_open ON token_market_exceptions(created_ms) WHERE closed_ms IS NULL;
CREATE INDEX token_market_reference_lookup ON token_market_orders(reference_id) WHERE reference_id IS NOT NULL;
CREATE INDEX token_market_fee_history ON token_market_orders(seller,json_extract(terms_json,'$.commissionBps'),settlement_seq) WHERE paid_units>0;
CREATE INDEX token_market_buyer_history ON token_market_orders(buyer,settlement_seq) WHERE settlement_seq IS NOT NULL;
DROP VIEW token_market_review_queue;
CREATE VIEW token_market_review_queue AS
 WITH queue(id) AS (
   SELECT order_id FROM token_market_claims WHERE resolved_ms IS NULL
   UNION SELECT id FROM token_market_orders WHERE payout='disputed'
   UNION SELECT order_id FROM token_market_reviews WHERE blocked IS NOT NULL OR valid=0
   UNION SELECT order_id FROM token_market_exceptions WHERE closed_ms IS NULL
 )
 SELECT o.id,coalesce(o.payout='disputed',0) frozen, r.blocked IS NOT NULL stuck,
 CASE WHEN o.payout IN ('pending','disputed') THEN o.paid_units ELSE 0 END units
 FROM queue q JOIN token_market_orders o ON o.id=q.id LEFT JOIN token_market_reviews r ON r.order_id=q.id;
CREATE INDEX token_market_review_mismatch ON token_market_reviews(valid) WHERE valid=0;
CREATE INDEX token_market_review_frozen ON token_market_orders(id) WHERE payout='disputed';
-- Keep replay inputs and the accepted observation boundary available for
-- the lifetime of the order, including after payout.
CREATE TRIGGER token_market_preserve_fact BEFORE DELETE ON token_market_evidence
 BEGIN SELECT RAISE(ABORT,'immutable market evidence'); END;
CREATE TRIGGER token_market_preserve_contract_row BEFORE DELETE ON token_market_contracts
 BEGIN SELECT RAISE(ABORT,'immutable market contract'); END;
CREATE TRIGGER token_market_preserve_delivery BEFORE UPDATE OF delivered_ms,session_json ON token_market_contracts
 WHEN OLD.delivered_ms IS NOT NULL OR OLD.stop_json IS NOT NULL
 BEGIN SELECT RAISE(ABORT,'immutable market delivery'); END;
