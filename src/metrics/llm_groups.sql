-- Keys, predicates and ordering are internal constants. The two time filters
-- use separate indexes. Include groups with completions but no new starts.
-- LIMIT -1 prevents older SQLite planners from flattening the materialized
-- inputs and rescanning the service window for every aggregate.
WITH starts AS (
    SELECT CAST({start_group} AS TEXT) AS k, COUNT(*) AS requests,
        COUNT(DISTINCT NULLIF(actual_model,'')) AS models,
        COUNT(DISTINCT NULLIF(share_id,'')) AS shares, MAX(timestamp) AS last_start
    FROM llm_analytics
    WHERE timestamp >= ?1 AND timestamp < ?2 {filter}
    GROUP BY 1
), observations AS MATERIALIZED (
    SELECT CAST({end_group} AS TEXT) AS k, service_time, service_reason, coverage, limitation,
        latency_ms, ttft_ms, stream_started, stream_completed,
        total_tokens, input_tokens, output_tokens, cache_usage_observed, cache_read_tokens
    FROM llm_analytics
    WHERE service_time >= ?1 AND service_time < ?2 {filter} LIMIT -1
), completed AS MATERIALIZED (
    SELECT k, service_time, service_reason, coverage, limitation,
        CASE WHEN service_reason!='pending' THEN latency_ms END AS latency,
        CASE WHEN service_reason='success' AND stream_started AND stream_completed AND ttft_ms>0 THEN ttft_ms END AS ttft,
        CASE WHEN coverage='confirmed' THEN total_tokens END AS tokens,
        CASE WHEN coverage='confirmed' THEN input_tokens END AS input,
        CASE WHEN coverage='confirmed' THEN output_tokens END AS output,
        CASE WHEN coverage='confirmed' AND cache_usage_observed=1 THEN cache_read_tokens END AS cached
    FROM observations LIMIT -1
), reasons AS (
    SELECT k, service_reason, COUNT(*) AS n, MAX(service_time) AS latest
    FROM completed GROUP BY k, service_reason
), services AS (
    SELECT k, json_group_array(json_array(service_reason,n,latest)) AS history,
        SUM(CASE WHEN service_reason NOT IN ('success','pending','unknown','client_error','policy_rejected','cancelled') THEN n ELSE 0 END) AS errors
    FROM reasons GROUP BY k
), frequencies AS (
    SELECT k, 0 AS metric, latency AS value, COUNT(*) AS n FROM completed WHERE latency IS NOT NULL GROUP BY k,latency
    UNION ALL
    SELECT k, 1, ttft, COUNT(*) FROM completed WHERE ttft IS NOT NULL GROUP BY k,ttft
), distribution AS (
    SELECT k, metric, value, SUM(n) OVER (PARTITION BY k,metric ORDER BY value) AS cumulative,
        SUM(n) OVER (PARTITION BY k,metric) AS samples FROM frequencies
), percentiles AS (
    SELECT k, MIN(value) FILTER (WHERE metric=0) AS p95_latency_ms,
        MIN(value) FILTER (WHERE metric=1) AS p95_ttft_ms
    FROM distribution WHERE cumulative*100>=samples*95 GROUP BY k
), totals AS (
    SELECT k, SUM(tokens) AS total_tokens, SUM(input) AS input_tokens, SUM(output) AS output_tokens,
        SUM(cached)*1.0 / SUM(CASE WHEN cached IS NOT NULL THEN cached+input END) AS hit_rate,
        COUNT(*) FILTER (WHERE limitation='rate') AS rate_limited,
        COUNT(*) FILTER (WHERE limitation='concurrency') AS concurrent,
        AVG(ttft) AS average_ttft_ms, COUNT(ttft) AS ttft_sample_count,
        AVG(output*1000.0/(latency-ttft)) FILTER (WHERE latency>ttft AND output>0) AS average_tps,
        COUNT(*) FILTER (WHERE latency>ttft AND output>0) AS tps_sample_count,
        COUNT(tokens) AS confirmed, SUM(coverage='pending') AS pending,
        SUM(coverage='estimated') AS estimated, SUM(coverage='missing') AS missing,
        SUM(coverage='unknown') AS unknown, COUNT(input) AS breakdown
    FROM completed GROUP BY k
), keys AS (SELECT k FROM starts UNION SELECT k FROM totals)
SELECT k, COALESCE(requests,0) AS requests, models, shares, last_start,
    total_tokens, input_tokens, output_tokens, hit_rate, rate_limited, concurrent,
    p95_latency_ms, p95_ttft_ms, average_ttft_ms, average_tps,
    ttft_sample_count, tps_sample_count, confirmed, pending, estimated, missing, unknown, breakdown, history
FROM keys LEFT JOIN starts USING(k) LEFT JOIN totals USING(k) LEFT JOIN services USING(k) LEFT JOIN percentiles USING(k)
ORDER BY {order}, k LIMIT ?3
