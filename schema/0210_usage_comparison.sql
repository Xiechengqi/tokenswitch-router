-- Observation keys are the final Token order or the Router-issued Share request.
-- No backfill: a missing row means no independent measurement was made.
CREATE TABLE usage_observations (
    market TEXT NOT NULL CHECK(market IN ('token','share')),
    request_id TEXT NOT NULL,
    share_id TEXT NOT NULL,
    installation TEXT NOT NULL,
    buyer TEXT NOT NULL,
    seller TEXT NOT NULL,
    actual TEXT,
    input_count INTEGER NOT NULL,
    output_count INTEGER NOT NULL,
    thinking_off INTEGER NOT NULL,
    observed_ms INTEGER NOT NULL,
    PRIMARY KEY (market,request_id)
) STRICT;
CREATE INDEX usage_observations_time ON usage_observations(observed_ms);

-- One rolling comparison per seller, supplier (or Share) and execution model.
CREATE TABLE usage_comparisons (
    market TEXT NOT NULL,
    seller TEXT NOT NULL,
    source TEXT NOT NULL,
    model TEXT NOT NULL,
    listed_model TEXT NOT NULL,
    hidden REAL,
    input_high INTEGER NOT NULL,
    output_high INTEGER NOT NULL,
    input_low_ms INTEGER,
    output_low_ms INTEGER,
    ratio REAL,
    episode TEXT,
    checked_ms INTEGER NOT NULL,
    PRIMARY KEY (market,seller,source,model)
) STRICT;
CREATE INDEX usage_comparisons_public ON usage_comparisons(market,source,listed_model);
CREATE INDEX usage_comparisons_checked ON usage_comparisons(checked_ms);
CREATE UNIQUE INDEX usage_comparisons_episode ON usage_comparisons(episode) WHERE episode IS NOT NULL;
