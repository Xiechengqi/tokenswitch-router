-- Retire Claude permissions published by older Antigravity Clients.
UPDATE shares
SET enabled_claude = 0
WHERE enabled_claude != 0 AND COALESCE(
    CASE WHEN app_type = 'claude' AND json_valid(upstream_provider_json)
        THEN json_extract(upstream_provider_json, '$.providerType') END,
    (
        SELECT json_extract(CASE WHEN provider.type = 'object' THEN provider.value END,
            '$.providerType')
        FROM json_each(
            CASE WHEN json_valid(app_providers_json) THEN app_providers_json END, '$.claude'
        ) AS provider
        WHERE json_extract(CASE WHEN provider.type = 'object' THEN provider.value END,
                '$.id') = json_extract(
                CASE WHEN json_valid(bindings_json) THEN bindings_json END, '$.claude')
            AND json_type(CASE WHEN provider.type = 'object' THEN provider.value END,
                '$.providerType') = 'text'
        LIMIT 1
    ),
    json_extract(CASE WHEN json_valid(app_runtimes_json) THEN app_runtimes_json END,
        '$.claude.providerType')
) IN ('antigravity_oauth', 'agy_oauth');
