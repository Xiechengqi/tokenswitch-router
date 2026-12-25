-- What a subscription is worth per reset cycle, as the Router Owner estimates
-- it, and what each upstream account actually ran. Display only: nothing is
-- limited, billed or routed by these tables.
CREATE TABLE subscription_budgets (
    provider_type TEXT NOT NULL CHECK (length(provider_type) BETWEEN 1 AND 64),
    plan_key TEXT NOT NULL CHECK (length(plan_key) BETWEEN 1 AND 64),
    plan_label TEXT NOT NULL CHECK (length(plan_label) BETWEEN 1 AND 128),
    cycle_days INTEGER NOT NULL CHECK (cycle_days BETWEEN 1 AND 31),
    usd_micros INTEGER NOT NULL CHECK (usd_micros BETWEEN 1 AND 1000000000000),
    -- Doubles as the edit version, so it only ever grows.
    updated_ms INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    PRIMARY KEY (provider_type, plan_key)
) STRICT, WITHOUT ROWID;

-- Tokens, not dollars: a price added later still applies to earlier hours.
CREATE TABLE share_usage_hours (
    share_id TEXT NOT NULL,
    hour INTEGER NOT NULL CHECK (hour % 3600 = 0),
    provider_id TEXT NOT NULL,
    model_key TEXT NOT NULL,
    service_tier TEXT NOT NULL,
    -- 'unpriced': no price was known yet, so neither was the threshold.
    context_tier TEXT NOT NULL CHECK (context_tier IN ('base', 'long', 'unpriced')),
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    write_short_tokens INTEGER NOT NULL,
    write_long_tokens INTEGER NOT NULL,
    -- Tokens without a usable split, and media answers without any tokens.
    unattributed_tokens INTEGER NOT NULL,
    unmetered_requests INTEGER NOT NULL,
    PRIMARY KEY (share_id, hour, provider_id, model_key, service_tier, context_tier)
) STRICT, WITHOUT ROWID;
CREATE INDEX share_usage_hours_hour ON share_usage_hours(hour);
CREATE INDEX share_usage_hours_unpriced ON share_usage_hours(model_key, hour)
    WHERE context_tier = 'unpriced';

-- Hours whose request logs changed since they were last added up.
CREATE TABLE share_usage_dirty_hours (
    share_id TEXT NOT NULL,
    hour INTEGER NOT NULL,
    PRIMARY KEY (share_id, hour)
) STRICT, WITHOUT ROWID;

-- The first hour whose request logs were still complete when counting began.
CREATE TABLE share_usage_coverage (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    since INTEGER NOT NULL
) STRICT;

INSERT INTO share_usage_dirty_hours (share_id, hour)
SELECT DISTINCT share_id, created_at - created_at % 3600
FROM share_request_logs
WHERE is_health_check = 0 AND created_at >= unixepoch() - 32 * 86400;

-- `NOT EXISTS` rather than OR IGNORE: the conflict policy of an upsert that
-- fires a trigger overrides the one written inside it.
CREATE TRIGGER share_usage_logged AFTER INSERT ON share_request_logs
WHEN NEW.is_health_check = 0
BEGIN
    INSERT INTO share_usage_dirty_hours (share_id, hour)
    SELECT NEW.share_id, NEW.created_at - NEW.created_at % 3600
    WHERE NOT EXISTS (SELECT 1 FROM share_usage_dirty_hours
        WHERE share_id = NEW.share_id AND hour = NEW.created_at - NEW.created_at % 3600);
END;
CREATE TRIGGER share_usage_revised AFTER UPDATE OF
    share_id, provider_id, created_at, is_health_check, status_code, request_kind, model, actual_model,
    client_service_tier, effective_service_tier, input_tokens, output_tokens, cache_read_tokens,
    cache_creation_tokens, cache_creation_5m_tokens, cache_creation_1h_tokens, quota_tokens
ON share_request_logs
WHEN NEW.is_health_check = 0 OR OLD.is_health_check = 0
BEGIN
    INSERT INTO share_usage_dirty_hours (share_id, hour)
    SELECT OLD.share_id, OLD.created_at - OLD.created_at % 3600
    WHERE NOT EXISTS (SELECT 1 FROM share_usage_dirty_hours
        WHERE share_id = OLD.share_id AND hour = OLD.created_at - OLD.created_at % 3600);
    INSERT INTO share_usage_dirty_hours (share_id, hour)
    SELECT NEW.share_id, NEW.created_at - NEW.created_at % 3600
    WHERE NOT EXISTS (SELECT 1 FROM share_usage_dirty_hours
        WHERE share_id = NEW.share_id AND hour = NEW.created_at - NEW.created_at % 3600);
END;
