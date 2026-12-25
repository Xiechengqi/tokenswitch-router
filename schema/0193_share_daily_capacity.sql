-- What an account behind a Share can roughly serve, as its Client metered it
-- against the percentage the provider reported. Only its seller sees it, and
-- nothing is limited by it.
CREATE TABLE share_daily_capacity (
    share_id TEXT PRIMARY KEY,
    window_days INTEGER NOT NULL CHECK (window_days BETWEEN 1 AND 31),
    used_milli INTEGER NOT NULL CHECK (used_milli BETWEEN 1 AND 1000),
    metered_picos TEXT NOT NULL,
    observed_ms INTEGER NOT NULL
) STRICT;
