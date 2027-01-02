-- Keep candidate JSON out of the range aggregation. Only read it for the
-- latest supply refusal of each model (or the latest limit if there is none).
WITH routes AS NOT MATERIALIZED (
    SELECT model, at_ms, minute, seq, order_id, reason, requests, candidates,
           order_id IS NULL AND reason IN ('model_temporarily_unavailable', 'market_busy') AS supply,
           order_id IS NULL AND reason IN ('token_market_balance_low', 'token_market_key_busy', 'token_market_key_limit',
                                          'token_market_price_limit', 'token_market_search_unavailable',
                                          'token_market_supplier_scope', 'token_market_excluded_sellers', 'rate_limited',
                                          'token_market_rate_limit','token_market_parallel_limit',
                                          'token_market_drop_limit') AS limited
    FROM token_route_decisions
    WHERE at_ms >= ?1 AND at_ms < ?2
), totals AS (
    SELECT model,
           sum(CASE WHEN supply THEN requests ELSE 0 END) AS refused,
           sum(CASE WHEN supply AND reason = 'market_busy' THEN requests ELSE 0 END) AS busy,
           sum(CASE WHEN limited THEN requests ELSE 0 END) AS limits,
           count(DISTINCT order_id) AS admitted,
           count(DISTINCT minute) FILTER (WHERE supply) AS minutes,
           max(at_ms) FILTER (WHERE order_id IS NOT NULL) AS last_order,
           max(at_ms) FILTER (WHERE supply) AS last_supply,
           max(at_ms) FILTER (WHERE supply OR limited) AS last_refusal
    FROM routes
    GROUP BY model
    HAVING last_supply IS NOT NULL OR (?3 AND last_refusal IS NOT NULL)
    ORDER BY refused DESC, model LIMIT ?4
)
-- SQLite takes the bare columns from the row with the single max(), so seq
-- breaks ties between refusals in the same millisecond.
SELECT t.model, t.refused, t.busy, t.limits, t.admitted, t.minutes,
       t.last_order, t.last_supply, t.last_refusal,
       CASE WHEN r.reason IN ('token_market_rate_limit','token_market_parallel_limit','token_market_drop_limit')
            THEN 'rate_limited' ELSE r.reason END, r.candidates, max(r.seq)
FROM totals t JOIN routes r ON r.model = t.model
    AND r.at_ms = coalesce(t.last_supply, t.last_refusal)
    AND (r.supply OR (t.last_supply IS NULL AND r.limited))
GROUP BY t.model ORDER BY t.refused DESC, t.model
