-- 0202 · Token Market custom-source review requests.
--
-- A seller may ask the market owner to review the custom upstream of a Share.
-- The request snapshots the source identity it applies to; an open request is
-- unique per Share and closes with an outcome rather than being deleted.

CREATE TABLE IF NOT EXISTS token_source_requests (
  id          TEXT PRIMARY KEY,
  share_id    TEXT NOT NULL REFERENCES shares(share_id) ON DELETE CASCADE,
  seller      TEXT NOT NULL,
  market      TEXT NOT NULL,
  identity    TEXT NOT NULL,
  models      TEXT NOT NULL,
  note        TEXT NOT NULL DEFAULT '',
  created_ms  INTEGER NOT NULL,
  closed_ms   INTEGER,
  outcome     TEXT CHECK (outcome IN ('approved', 'declined', 'withdrawn', 'stale')),
  reason      TEXT NOT NULL DEFAULT '',
  CHECK ((closed_ms IS NULL) = (outcome IS NULL))
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS token_source_requests_open_share
  ON token_source_requests (share_id) WHERE closed_ms IS NULL;
CREATE INDEX IF NOT EXISTS token_source_requests_seller_open
  ON token_source_requests (seller) WHERE closed_ms IS NULL;
CREATE INDEX IF NOT EXISTS token_source_requests_open_created
  ON token_source_requests (created_ms) WHERE closed_ms IS NULL;
CREATE INDEX IF NOT EXISTS token_source_requests_share_closed
  ON token_source_requests (share_id, closed_ms DESC);
