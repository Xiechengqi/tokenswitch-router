-- Old orders have no durable conversation tag. Use the same UTC day / Key
-- fallback as a new order without one, including orders still in flight.
ALTER TABLE token_market_orders ADD COLUMN session TEXT NOT NULL DEFAULT '';
UPDATE token_market_orders SET session='d'||(started_ms/86400000)||':'||key_id;
CREATE TRIGGER token_market_session_fixed BEFORE UPDATE OF session ON token_market_orders
 BEGIN SELECT RAISE(ABORT,'order session is immutable'); END;
CREATE INDEX token_market_orders_session ON token_market_orders(buyer,session,started_ms DESC,id);

CREATE TABLE token_market_conversations (
    buyer TEXT NOT NULL, session TEXT NOT NULL, key_id TEXT NOT NULL, model TEXT NOT NULL,
    first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL,
    requests INTEGER NOT NULL, failed INTEGER NOT NULL, tokens INTEGER NOT NULL,
    paid_units INTEGER NOT NULL CHECK(paid_units>=0), active INTEGER NOT NULL CHECK(active>=0),
    tool TEXT,
    PRIMARY KEY(buyer,session,key_id,model)
) WITHOUT ROWID;

-- One contribution per order, shared by the backfill and settlement. Like
-- the request list, include stopped usage and count zero-price trials.
CREATE VIEW token_market_conversation_orders AS
 SELECT id,buyer,session,key_id,model,started_ms,status='failed' AS failed,
    CASE WHEN json_valid(usage_json) THEN coalesce((SELECT sum(value) FROM json_each(usage_json)),0) ELSE 0 END AS tokens,
    CASE WHEN settlement_seq IS NULL OR trial_value_units IS NOT NULL OR payout='refunded' THEN 0 ELSE paid_units END AS paid_units,
    settlement_seq IS NULL AS active
 FROM token_market_orders;

INSERT INTO token_market_conversations
 SELECT buyer,session,key_id,model,min(started_ms),max(started_ms),
        count(*),sum(failed),sum(tokens),sum(paid_units),sum(active),NULL
 FROM token_market_conversation_orders GROUP BY buyer,session,key_id,model;
CREATE INDEX token_market_conversations_recent ON token_market_conversations(buyer,last_ms DESC,session DESC);
