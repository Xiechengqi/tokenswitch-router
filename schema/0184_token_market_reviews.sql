-- Preserve the original immutable settlement and the old resolution domain.
ALTER TABLE token_market_claims ADD COLUMN close_reason TEXT;
ALTER TABLE token_market_claims ADD COLUMN closed_by TEXT;
CREATE TABLE token_market_reviews (
 order_id TEXT PRIMARY KEY REFERENCES token_market_orders(id),
 revision INTEGER NOT NULL DEFAULT 0,
 blocked TEXT, blocked_since INTEGER, reminded INTEGER NOT NULL DEFAULT 0,
 check_seq INTEGER NOT NULL DEFAULT 0, checked_ms INTEGER, valid INTEGER
);
CREATE INDEX token_market_review_dirty ON token_market_reviews(check_seq) WHERE valid IS NULL;
CREATE TABLE token_market_restrictions (
 id TEXT PRIMARY KEY, order_id TEXT NOT NULL REFERENCES token_market_orders(id),
 kind TEXT NOT NULL CHECK(kind IN ('claim','risk','evidence','legacy')),
 actor TEXT NOT NULL, reason TEXT NOT NULL, created_ms INTEGER NOT NULL,
 review_ms INTEGER NOT NULL, released_ms INTEGER, released_by TEXT, reminded_ms INTEGER
);
CREATE UNIQUE INDEX token_market_live_restriction ON token_market_restrictions(order_id,kind) WHERE released_ms IS NULL;
CREATE INDEX token_market_review_due ON token_market_restrictions(review_ms) WHERE released_ms IS NULL;
-- An old freeze may have an independent cause. Never infer permission to pay.
INSERT INTO token_market_restrictions(id,order_id,kind,actor,reason,created_ms,review_ms)
 SELECT 'legacy-'||id,id,'legacy','router','legacy_review_required',settled_ms,unlock_ms
 FROM token_market_orders WHERE payout='disputed';
CREATE TABLE token_market_action_receipts (
 actor TEXT NOT NULL, operation_id TEXT NOT NULL, request_hash TEXT NOT NULL,
 order_id TEXT NOT NULL, revision INTEGER NOT NULL, created_ms INTEGER NOT NULL,
 PRIMARY KEY(actor,operation_id)
);
INSERT INTO token_market_reviews(order_id,check_seq)
 SELECT k.order_id,o.settlement_seq FROM token_market_claims k JOIN token_market_orders o ON o.id=k.order_id
 WHERE k.resolved_ms IS NULL AND o.payout IN ('credited','refunded');
CREATE TRIGGER token_market_check_changes AFTER UPDATE OF settlement_seq,payout ON token_market_orders
 WHEN NEW.settlement_seq IS NOT NULL BEGIN
 INSERT INTO token_market_reviews(order_id,check_seq) VALUES(NEW.id,NEW.settlement_seq)
 ON CONFLICT(order_id) DO UPDATE SET valid=NULL,check_seq=NEW.settlement_seq,blocked=NULL,blocked_since=NULL;
END;
CREATE TRIGGER token_market_protect_restricted BEFORE UPDATE OF payout ON token_market_orders
 WHEN NEW.payout='credited' AND EXISTS(SELECT 1 FROM token_market_restrictions WHERE order_id=NEW.id AND released_ms IS NULL)
 BEGIN SELECT RAISE(ABORT,'token order restricted'); END;

CREATE VIEW token_market_review_queue AS
 WITH queue(id) AS (
   SELECT order_id FROM token_market_claims WHERE resolved_ms IS NULL
   UNION SELECT id FROM token_market_orders WHERE payout='disputed'
   UNION SELECT order_id FROM token_market_reviews WHERE blocked IS NOT NULL
 )
 SELECT o.id,coalesce(o.payout='disputed',0) frozen, r.blocked IS NOT NULL stuck,
 CASE WHEN o.payout IN ('pending','disputed') THEN o.paid_units ELSE 0 END units
 FROM queue q JOIN token_market_orders o ON o.id=q.id LEFT JOIN token_market_reviews r ON r.order_id=q.id;
CREATE INDEX token_market_review_stuck ON token_market_reviews(blocked) WHERE blocked IS NOT NULL;

