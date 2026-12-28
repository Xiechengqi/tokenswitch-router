-- One seller response window per existing claim. Resolution and payment
-- remain on the original claim and settlement records.
CREATE TABLE market_claim_feedback (
    market TEXT NOT NULL CHECK(market IN ('share','token')),
    claim_id TEXT NOT NULL,
    seller TEXT NOT NULL,
    problem TEXT NOT NULL DEFAULT 'other',
    facts_json TEXT NOT NULL DEFAULT '{}',
    deadline_ms INTEGER NOT NULL,
    notified INTEGER NOT NULL DEFAULT 0,
    response TEXT NOT NULL DEFAULT 'waiting'
        CHECK(response IN ('waiting','declined','manual','withdrawn','refund','timeout')),
    reply TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    closed_ms INTEGER,
    PRIMARY KEY(market,claim_id)
) STRICT;
CREATE INDEX market_claim_seller ON market_claim_feedback(market,seller,deadline_ms)
    WHERE response='waiting' AND closed_ms IS NULL;
CREATE INDEX market_claim_due ON market_claim_feedback(market,notified,deadline_ms)
    WHERE response='waiting' AND closed_ms IS NULL;
CREATE INDEX market_claim_review ON market_claim_feedback(market,response,claim_id) WHERE closed_ms IS NULL;
CREATE INDEX share_daily_claim_buyer ON share_daily_claims(buyer_user_id) WHERE resolved_ms IS NULL;
CREATE INDEX share_daily_claim_rejections ON share_daily_claims(buyer_user_id,resolved_ms) WHERE resolution='reject';
CREATE INDEX token_claim_rejections ON token_market_claims(buyer,resolved_ms) WHERE resolution='dismissed';
CREATE INDEX share_daily_claim_history ON share_daily_claims(opened_ms DESC) WHERE resolved_ms IS NOT NULL;
CREATE INDEX share_daily_claim_subscription ON share_daily_claims(subscription_id,resolved_ms IS NULL DESC,opened_ms DESC);

CREATE TRIGGER share_daily_feedback_close AFTER UPDATE OF resolved_ms ON share_daily_claims
WHEN NEW.resolved_ms IS NOT NULL BEGIN
    UPDATE market_claim_feedback SET closed_ms=NEW.resolved_ms
        WHERE market='share' AND claim_id=NEW.id;
END;
CREATE TRIGGER token_feedback_close AFTER UPDATE OF resolved_ms ON token_market_claims
WHEN NEW.resolved_ms IS NOT NULL BEGIN
    UPDATE market_claim_feedback SET closed_ms=NEW.resolved_ms
        WHERE market='token' AND claim_id=NEW.order_id;
END;

-- The worker sends an initial notice for these rows. Never count time before upgrade.
INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms)
    SELECT 'share',k.id,s.provider_user_id,unixepoch()*1000+259200000
    FROM share_daily_claims k JOIN share_daily_subscriptions s ON s.id=k.subscription_id
    WHERE k.resolved_ms IS NULL;
INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms)
    SELECT 'token',k.order_id,o.seller,unixepoch()*1000+259200000
    FROM token_market_claims k JOIN token_market_orders o ON o.id=k.order_id
    WHERE k.resolved_ms IS NULL AND o.payout IN ('pending','disputed');

INSERT OR IGNORE INTO token_market_restrictions(id,order_id,kind,actor,reason,created_ms,review_ms)
    SELECT 'claim-'||claim_id,claim_id,'claim','router','claim',unixepoch()*1000,
        (SELECT unlock_ms FROM token_market_orders WHERE id=claim_id)
    FROM market_claim_feedback WHERE market='token';
UPDATE token_market_orders SET payout='disputed',retry_ms=NULL
    WHERE payout='pending' AND id IN (SELECT claim_id FROM market_claim_feedback WHERE market='token');
INSERT INTO token_market_reviews(order_id,revision)
    SELECT claim_id,1 FROM market_claim_feedback WHERE market='token'
    ON CONFLICT(order_id) DO UPDATE SET revision=revision+1;
