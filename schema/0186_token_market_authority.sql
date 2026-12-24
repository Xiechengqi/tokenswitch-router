CREATE TABLE token_market_stopped_intents(
 buyer TEXT NOT NULL, key_id TEXT NOT NULL, idem TEXT NOT NULL, created_ms INTEGER NOT NULL,
 PRIMARY KEY(buyer,key_id,idem)
);
CREATE INDEX token_market_intents_recent ON token_market_stopped_intents(buyer,created_ms);
CREATE INDEX token_market_intents_expiry ON token_market_stopped_intents(created_ms);
ALTER TABLE token_market_attempts ADD COLUMN permit_ms INTEGER;
CREATE TABLE token_market_stops(
 seq INTEGER PRIMARY KEY AUTOINCREMENT, operation TEXT NOT NULL UNIQUE,
 installation TEXT NOT NULL, share_id TEXT NOT NULL, owner TEXT NOT NULL, market TEXT NOT NULL,
 grant_revision INTEGER NOT NULL, stopped_ms INTEGER NOT NULL,
 cleanup TEXT NOT NULL DEFAULT 'pending', next_ms INTEGER, child TEXT,
 consent TEXT, resumed_ms INTEGER
);
CREATE TABLE token_market_stop_operations(
 operation TEXT PRIMARY KEY, seq INTEGER NOT NULL REFERENCES token_market_stops(seq),
 grant_revision INTEGER NOT NULL, child INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX token_market_stop_active ON token_market_stops(installation,share_id,owner,market) WHERE resumed_ms IS NULL;
CREATE INDEX token_market_stop_work ON token_market_stops(next_ms) WHERE resumed_ms IS NULL AND next_ms IS NOT NULL;
-- A successful edit can only lift the precise stop under which a fresh
-- consent was submitted. An old ACK or an unsolicited descriptor cannot.
CREATE TRIGGER token_market_consent_applied AFTER UPDATE OF status ON share_edit_requests
 WHEN NEW.status='applied' AND OLD.status='pending'
 BEGIN
 UPDATE token_market_stops SET resumed_ms=cast(strftime('%s','now') AS INTEGER)*1000,next_ms=NULL
 WHERE consent=NEW.id AND installation=NEW.installation_id AND owner=NEW.owner_email
 AND share_id=NEW.share_id AND resumed_ms IS NULL AND cleanup='removed';
 END;
CREATE INDEX token_market_stop_consent ON token_market_stops(consent) WHERE resumed_ms IS NULL;
CREATE TRIGGER token_market_disable_on_remove BEFORE INSERT ON token_market_orders
 WHEN EXISTS(SELECT 1 FROM token_market_stopped_intents WHERE buyer=NEW.buyer AND key_id=NEW.key_id AND idem=NEW.idem)
 BEGIN SELECT RAISE(ABORT,'token market intent stopped'); END;
