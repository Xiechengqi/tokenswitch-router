-- Keep the service projection separate so the dashboard can substitute the
-- seller's daily counters for individual Token orders.
CREATE VIEW market_provider_service_income AS
 SELECT v.*,
    CASE
        WHEN v.income_kind='service' AND slice.contract_kind='share' THEN 'share'
        WHEN v.income_kind='service' AND slice.contract_kind='client_host' THEN 'client'
        WHEN v.income_kind='share_termination' THEN 'share'
        WHEN v.income_kind='client_termination' THEN 'client'
    END AS source_kind,
    CASE
        WHEN v.income_kind='service' AND slice.contract_kind='share' THEN share_sub.share_id
        WHEN v.income_kind='service' AND slice.contract_kind='client_host' THEN client_lease.installation_id
        WHEN v.income_kind='share_termination' THEN share_term.share_id
        WHEN v.income_kind='client_termination' THEN client_term.host_id
    END AS source_id
 FROM market_provider_income_view v
 LEFT JOIN market_provider_earning_lots service_lot
   ON v.income_kind='service' AND service_lot.id=v.id
 LEFT JOIN market_delivery_slices slice ON slice.id=service_lot.delivery_slice_id
 LEFT JOIN market_platform_contracts contract ON contract.id=slice.contract_id
 LEFT JOIN share_market_subscriptions share_sub
   ON contract.product_kind='share' AND share_sub.id=contract.product_ref
 LEFT JOIN online_client_leases client_lease
   ON contract.product_kind='client_host' AND client_lease.id=contract.product_ref
 LEFT JOIN share_termination_income share_income
   ON v.income_kind='share_termination' AND share_income.id=v.id
 LEFT JOIN share_market_terminations share_term ON share_term.id=share_income.termination_id
 LEFT JOIN client_market_terminations client_term
   ON v.income_kind='client_termination' AND client_term.id=v.id
 UNION ALL
 -- Reversals of provider income and of commission are recorded separately.
 SELECT d.lot_id || ':' || d.day,l.provider_user_id,
    strftime('%Y-%m-%dT%H:%M:%fZ',d.settled_ms/1000.0,'unixepoch'),
    d.fee_units-d.commission_units,d.fee_units,d.commission_units,
    CASE WHEN d.payout='refunded' THEN d.commission_units ELSE 0 END,
    l.commission_bps,l.commission_version,
    CASE WHEN d.payout='refunded' THEN d.fee_units-d.commission_units ELSE d.refund_units END,
    CASE WHEN d.payout='credited' THEN d.fee_units-d.refund_units-d.commission_units ELSE 0 END,0,
    CASE WHEN d.payout='credited' THEN d.fee_units-d.refund_units-d.commission_units ELSE 0 END,
    strftime('%Y-%m-%dT%H:%M:%fZ',(d.day+1)*86400,'unixepoch'),
    strftime('%Y-%m-%dT%H:%M:%fZ',d.unlock_ms/1000.0,'unixepoch'),
    d.payout='disputed','share_daily',0,'share',s.share_id
 FROM share_daily_settlements d
 JOIN share_daily_lots l ON l.id=d.lot_id
 LEFT JOIN share_daily_subscriptions s ON s.id=l.subscription_id
 WHERE d.payout!='none';

DROP VIEW market_provider_display_income;
CREATE VIEW market_provider_display_income AS
 SELECT * FROM market_provider_service_income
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
    payout='disputed','token_order',0,'token',share_id
 FROM token_market_orders WHERE paid_units>0;
