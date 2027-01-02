ALTER TABLE market_service_disputes ADD COLUMN buyer_note TEXT NOT NULL DEFAULT ''
    CHECK (length(buyer_note) <= 1000);
ALTER TABLE market_service_disputes ADD COLUMN seller_note TEXT NOT NULL DEFAULT ''
    CHECK (length(seller_note) <= 1000);
ALTER TABLE market_service_disputes ADD COLUMN decision_note TEXT NOT NULL DEFAULT ''
    CHECK (length(decision_note) <= 1000);
