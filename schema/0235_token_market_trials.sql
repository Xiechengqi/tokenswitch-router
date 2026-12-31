-- A seller's choice is local to this listing, outside the Client grant.
ALTER TABLE token_market_settings ADD COLUMN trials_enabled INTEGER NOT NULL DEFAULT 1 CHECK(trials_enabled IN (0,1));
ALTER TABLE token_market_listings ADD COLUMN allow_trial INTEGER NOT NULL DEFAULT 0 CHECK(allow_trial IN (0,1));

-- NULL means ordinary wallet billing. Zero is a real trial, including failures.
-- The first retained started_ms is the account's immutable start, across all keys.
ALTER TABLE token_market_orders ADD COLUMN trial_value_units INTEGER
 CHECK(trial_value_units IS NULL OR (trial_value_units>=0 AND due_units=0 AND paid_units=0 AND fee_units=0
   AND payout IS NULL AND unlock_ms IS NULL AND paid_out_ms IS NULL AND search_count=0 AND search_state<>3
   AND (trial_value_units=0 OR status IN ('success','buyer_cancelled'))));
ALTER TABLE token_market_orders ADD COLUMN trial_reserve_units INTEGER NOT NULL DEFAULT 0 CHECK(trial_reserve_units>=0);
CREATE INDEX token_market_trials_buyer ON token_market_orders(buyer,started_ms) WHERE trial_value_units IS NOT NULL;
CREATE INDEX token_market_trials_seller ON token_market_orders(seller,started_ms) WHERE trial_value_units IS NOT NULL;
CREATE INDEX token_market_trials_recent ON token_market_orders(started_ms,buyer) WHERE trial_value_units IS NOT NULL;
CREATE INDEX token_market_buyer_paid ON token_market_orders(buyer,settled_ms) WHERE paid_units>0;
CREATE TRIGGER token_market_trial_fixed BEFORE UPDATE OF trial_value_units,trial_reserve_units ON token_market_orders
 WHEN (OLD.trial_value_units IS NULL)<>(NEW.trial_value_units IS NULL) OR OLD.settlement_seq IS NOT NULL
 BEGIN SELECT RAISE(ABORT,'trial terms are immutable'); END;
CREATE TRIGGER token_market_no_trial_claim BEFORE INSERT ON token_market_claims
 WHEN EXISTS(SELECT 1 FROM token_market_orders WHERE id=NEW.order_id AND trial_value_units IS NOT NULL)
 BEGIN SELECT RAISE(ABORT,'trial has no payment'); END;

-- Keep all common settlement and liability checks from 0179.
DROP VIEW token_market_verified_orders;
CREATE VIEW token_market_verified_orders AS
SELECT o.id FROM token_market_orders o
JOIN market_wallet_holds h ON h.id=o.hold_id AND h.user_id=o.buyer AND h.source_id=o.id
 AND h.source_kind='token_order'
WHERE ((o.trial_value_units IS NULL AND h.amount_units=864000 AND h.purpose='generation'
          AND h.remaining_units=CASE WHEN o.settlement_seq IS NULL THEN h.amount_units ELSE 0 END)
   OR (o.trial_value_units IS NOT NULL AND h.amount_units=1 AND h.purpose='trial'
          AND h.status='released' AND h.remaining_units=0 AND o.due_units=0 AND o.paid_units=0 AND o.fee_units=0
          AND o.payout IS NULL AND o.unlock_ms IS NULL AND o.paid_out_ms IS NULL
          AND o.search_count=0 AND o.search_state<>3 AND o.buyer IS NOT o.seller
          AND EXISTS(SELECT 1 FROM token_market_contracts t WHERE t.order_id=o.id AND t.version=2)
          AND NOT EXISTS(SELECT 1 FROM market_journal_transactions j WHERE j.source_kind='token_order' AND j.source_id=o.id)
          AND NOT EXISTS(SELECT 1 FROM token_market_claims k WHERE k.order_id=o.id)))
 AND (o.settlement_seq IS NULL OR EXISTS (SELECT 1 FROM token_market_audit a
 WHERE a.seq=o.settlement_seq AND a.action='settle' AND a.subject=o.id
 AND json_extract(a.details_json,'$.paid')=o.paid_units AND json_extract(a.details_json,'$.fee')=o.fee_units
 AND json_extract(a.details_json,'$.trialValueUnits') IS o.trial_value_units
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

-- Both the daily settlement trigger and rebuild read this view.
DROP VIEW token_market_contributions;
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
 WHERE o.trial_value_units IS NULL AND settlement_seq IS NOT NULL AND (audience!='seller' OR (o.seller IS NOT NULL AND o.share_id IS NOT NULL))
 AND (audience!='key' OR o.key_id!='web');
