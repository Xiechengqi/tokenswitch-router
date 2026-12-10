-- Cards handed to someone off the platform. Showing a code no longer leaves
-- the card in ordinary stock when its holder says the code went to a third
-- party: `handed_off_at` keeps the card out of listing (which would replace
-- the code the third party holds) and out of the holder's own redemption, so
-- the value stays with whoever has the code. The holder may take the card
-- back, which clears the mark. A handed-off card is unused until redeemed.
ALTER TABLE market_voucher_cards ADD COLUMN handed_off_at TEXT NULL;

CREATE TRIGGER market_voucher_card_handoff_insert BEFORE INSERT ON market_voucher_cards
WHEN NEW.handed_off_at IS NOT NULL AND NEW.state NOT IN('held','redeemed')
BEGIN SELECT RAISE(ABORT,'handed-off card must stay unused'); END;
CREATE TRIGGER market_voucher_card_handoff_update BEFORE UPDATE ON market_voucher_cards
WHEN NEW.handed_off_at IS NOT NULL AND NEW.state NOT IN('held','redeemed')
BEGIN SELECT RAISE(ABORT,'handed-off card must stay unused'); END;

-- The holder's "handed to a third party" view and counts.
CREATE INDEX market_voucher_cards_handed_off ON market_voucher_cards(holder)
    WHERE handed_off_at IS NOT NULL;

-- Cards whose code was shown before the hand-off mark existed carry no
-- record of where the code went. Listing (which replaces the code) or the
-- holder's own redemption could void a code a third party already holds, so
-- such cards wait for the holder to say whether the code was handed off.
-- Resolving the review, or showing the code again as a hand-off, clears it.
ALTER TABLE market_voucher_cards ADD COLUMN handoff_review_at TEXT NULL;
UPDATE market_voucher_cards SET handoff_review_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
WHERE state='held' AND listing_id IS NULL AND handed_off_at IS NULL AND code_revealed_at IS NOT NULL;

CREATE TRIGGER market_voucher_card_handoff_review_update BEFORE UPDATE ON market_voucher_cards
WHEN NEW.handoff_review_at IS NOT NULL AND (NEW.state!='held' OR NEW.handed_off_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'card under hand-off review must stay unused'); END;

CREATE INDEX market_voucher_cards_handoff_review ON market_voucher_cards(holder)
    WHERE handoff_review_at IS NOT NULL;
