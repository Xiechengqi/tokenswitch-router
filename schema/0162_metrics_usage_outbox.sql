-- Immutable normalized observations. Later revisions may replace the current
-- business log before the metrics writer catches up. No user attribution,
-- request bodies, credentials or headers are copied here.
CREATE TABLE metrics_usage_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL CHECK (source IN ('share','gateway')),
    request_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    queued_at INTEGER NOT NULL,
    observation TEXT NOT NULL
);
CREATE INDEX metrics_usage_outbox_age ON metrics_usage_outbox(queued_at);

-- Bind IDs issued by the proxy to the sending Gateway, even before its first report.
CREATE TABLE gateway_metric_requests (
    request_id TEXT PRIMARY KEY,
    gateway_id TEXT NOT NULL,
    share_id TEXT NOT NULL,
    started_at INTEGER NOT NULL
);
CREATE INDEX gateway_metric_requests_age ON gateway_metric_requests(started_at);
