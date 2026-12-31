-- A seller who takes a Client back inside a paid period also pays the tenant
-- `period rent x frozen rate`, out of what this rental earned and can still be
-- refunded. Quotes made before this migration keep the old terms (0), and so
-- do the rentals and renewals that came from them.
ALTER TABLE client_termination_quote_terms ADD COLUMN reclaim_compensation INTEGER NOT NULL DEFAULT 0
    CHECK (reclaim_compensation IN (0,1));

-- One row for a termination that may pay. The money itself moves through one
-- service dispute; this row fixes the most that dispute may refund.
--   pending      paid by the system once the unused rent is settled
--   contestable  the seller claimed a violation; the tenant may ask the Owner
--   contested    the Owner decides (no dispute yet while another one is open)
--   paid         the system paid it, possibly 0 when nothing was refundable
--   resolved     the Owner decided it
CREATE TABLE client_reclaim_compensations (
    termination_id TEXT PRIMARY KEY REFERENCES client_market_terminations(id),
    contract_id TEXT NOT NULL UNIQUE REFERENCES market_platform_contracts(id),
    cap_units INTEGER NOT NULL CHECK (cap_units > 0 AND cap_units % 86400 = 0),
    paid_units INTEGER NOT NULL DEFAULT 0 CHECK (paid_units >= 0 AND paid_units <= cap_units),
    state TEXT NOT NULL CHECK (state IN ('pending','contestable','contested','paid','resolved')),
    dispute_id TEXT UNIQUE REFERENCES market_service_disputes(id),
    contest_until TEXT,
    contested_at TEXT,
    settled_at TEXT,
    attempted_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    CHECK ((state IN ('paid','resolved')) = (settled_at IS NOT NULL)),
    CHECK (settled_at IS NOT NULL OR paid_units = 0),
    CHECK (paid_units = 0 OR dispute_id IS NOT NULL),
    CHECK ((state IN ('contested','resolved')) = (contested_at IS NOT NULL)),
    CHECK ((state IN ('pending','paid')) = (contest_until IS NULL))
);
CREATE INDEX idx_client_reclaim_waiting ON client_reclaim_compensations(attempted_at, termination_id)
    WHERE dispute_id IS NULL AND state IN ('pending','contested');
CREATE TRIGGER trg_client_reclaim_compensation_immutable BEFORE UPDATE ON client_reclaim_compensations
WHEN OLD.settled_at IS NOT NULL
 OR NEW.termination_id IS NOT OLD.termination_id OR NEW.contract_id IS NOT OLD.contract_id
 OR NEW.cap_units IS NOT OLD.cap_units OR NEW.contest_until IS NOT OLD.contest_until
 OR NEW.created_at IS NOT OLD.created_at
 OR (OLD.dispute_id IS NOT NULL AND NEW.dispute_id IS NOT OLD.dispute_id)
 OR (OLD.contested_at IS NOT NULL AND NEW.contested_at IS NOT OLD.contested_at)
BEGIN SELECT RAISE(ABORT, 'Client reclaim compensation is immutable'); END;
CREATE TRIGGER trg_client_reclaim_compensation_no_delete BEFORE DELETE ON client_reclaim_compensations
BEGIN SELECT RAISE(ABORT, 'Client reclaim compensation is immutable'); END;
