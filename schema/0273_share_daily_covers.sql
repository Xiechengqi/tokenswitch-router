-- A platform expense, independent of the buyer's escrow. No backfill.
CREATE TABLE share_daily_covers (
    lot_id TEXT NOT NULL,
    day INTEGER NOT NULL,
    seller_user_id TEXT NOT NULL,
    cover_units INTEGER NOT NULL CHECK (cover_units > 0),
    platform_down_seconds INTEGER NOT NULL CHECK (platform_down_seconds BETWEEN 1 AND 86400),
    status TEXT NOT NULL CHECK (status IN ('pending', 'credited', 'void')),
    created_ms INTEGER NOT NULL,
    paid_ms INTEGER,
    PRIMARY KEY (lot_id, day),
    FOREIGN KEY (lot_id, day) REFERENCES share_daily_settlements(lot_id, day),
    CHECK ((paid_ms IS NOT NULL) = (status = 'credited'))
) STRICT;
CREATE INDEX share_daily_cover_pending ON share_daily_covers(created_ms) WHERE status = 'pending';
CREATE INDEX share_daily_cover_seller ON share_daily_covers(seller_user_id, day);

CREATE TRIGGER share_daily_cover_keep BEFORE DELETE ON share_daily_covers
BEGIN SELECT RAISE(ABORT, 'a daily cover is permanent'); END;
CREATE TRIGGER share_daily_cover_terms BEFORE UPDATE OF lot_id, day, seller_user_id,
    cover_units, platform_down_seconds, created_ms ON share_daily_covers
BEGIN SELECT RAISE(ABORT, 'daily cover terms are final'); END;
CREATE TRIGGER share_daily_cover_final BEFORE UPDATE ON share_daily_covers WHEN OLD.status != 'pending'
BEGIN SELECT RAISE(ABORT, 'a paid or void cover is final'); END;
