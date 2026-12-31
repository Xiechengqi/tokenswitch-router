-- The order in which one model's Shares take new conversations, set by hand.
-- owner '' is the Router owner's order for everyone, otherwise a seller's order
-- among their own Shares. An empty list means automatic and keeps the revision.
CREATE TABLE token_market_route_orders (
  model TEXT NOT NULL, owner TEXT NOT NULL,
  shares_json TEXT NOT NULL CHECK(json_type(shares_json)='array'),
  revision INTEGER NOT NULL, updated_ms INTEGER NOT NULL, updated_by TEXT NOT NULL,
  PRIMARY KEY(model,owner)
) STRICT, WITHOUT ROWID;
