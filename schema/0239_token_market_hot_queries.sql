-- Fix the loop order: a journal belongs to one order, a wallet to many.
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
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j CROSS JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action IN ('capture','supplement')
 AND p.account_kind IN ('wallet_held','wallet_available') AND p.subject_id=o.buyer),0)=o.paid_units
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j CROSS JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action='refund'
 AND p.account_kind='wallet_available' AND p.subject_id=o.buyer),0)=CASE WHEN o.payout='refunded' THEN -o.paid_units ELSE 0 END
 AND COALESCE((SELECT sum(p.signed_units) FROM market_journal_transactions j CROSS JOIN market_journal_postings p
 ON j.id=p.journal_id WHERE j.source_kind='token_order' AND j.source_id=o.id AND j.action='credit'
 AND p.account_kind='wallet_available' AND p.subject_id=o.seller),0)=CASE WHEN o.payout='credited' THEN o.fee_units-o.paid_units ELSE 0 END
 AND (o.fee_units=0 OR o.payout!='credited' OR EXISTS(SELECT 1 FROM token_market_commission_evidence e WHERE e.subject_id=o.id));

-- Even with the journal first, an inner lookup by wallet alone would still
-- walk its history when a refund/credit exists. Capture uses the journal FK.
CREATE INDEX journal_wallet_postings ON market_journal_postings(journal_id,subject_id)
    WHERE account_kind='wallet_available';

-- Keep the most recent 32 per API addressable even if another API dominates.
-- json_extract, not ->>: SQLite before 3.38 cannot open a schema that uses the operator.
-- Older bindings have no JSON constraint. Don't fail an upgrade on a bad row.
CREATE INDEX token_market_quality_api ON token_market_attempts(
    pool,model,coalesce(json_extract(binding,'$.api'),'responses'),seq DESC) WHERE json_valid(binding);

-- FK probes when inserting an order also need the released restrictions.
CREATE INDEX token_market_restrictions_order ON token_market_restrictions(order_id);
CREATE INDEX token_market_live_listings ON token_market_listings(share_id) WHERE retired_ms IS NULL;
CREATE INDEX token_market_live_schedule ON token_market_schedule_versions(share_id,revision) WHERE retired_ms IS NULL;
CREATE INDEX token_market_overflow_key ON token_market_audit(subject) WHERE action='share_daily_overflow';

CREATE INDEX token_market_daily_window ON token_market_daily(audience,subject,settlement_day);
CREATE INDEX token_market_first_sale ON token_market_daily(audience,subject,share_id)
    WHERE audience='seller' AND first_sale_ms IS NOT NULL;

-- A retired rental can't block today's candidate, even on another Share in its pool.
CREATE INDEX share_market_live_subscriptions ON share_market_subscriptions(share_id)
    WHERE status NOT IN ('released','grant_failed');
CREATE INDEX share_daily_live_whole ON share_daily_subscriptions(share_id) WHERE whole=1 AND status!='ended';
CREATE INDEX shares_by_pool ON shares(capacity_pool_id,share_id);

-- Metadata follows multi-page JSON in these tables.
CREATE INDEX share_value_snapshot_meta ON share_value_pricing_snapshots(revision,effective_from_ms,published_by);
CREATE INDEX shares_request_meta ON shares(share_id,installation_id,share_status,config_revision,subdomain,share_name,free_access,owner_email);
