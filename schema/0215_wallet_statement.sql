-- Keep both sides of a reservation adjacent and page by (time, journal).
CREATE INDEX wallet_statement_postings ON market_journal_postings(
    subject_id, created_at, journal_id, signed_units
) WHERE account_kind IN ('wallet_available','wallet_held');

-- Cover the two ID lookups on the high-volume Token path. Avoid reading
-- transaction fingerprints and the full request/usage evidence per charge.
CREATE INDEX wallet_statement_journals ON market_journal_transactions(
    id, source_kind, source_id, action
);
CREATE INDEX wallet_statement_orders ON token_market_orders(id, buyer, key_id, model);
