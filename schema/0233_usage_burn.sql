-- What the reported Tokens cost at the official price and how much of it the
-- Router's own count supports, in millionths of
-- a USD over the same seven days. burn is
-- charged / fair and is set only while a finding holds. It orders offers and is
-- shown to buyers. Nothing is charged by it.
-- No backfill: the next refresh, minutes after an upgrade, writes every row.
ALTER TABLE usage_comparisons ADD COLUMN burn REAL;
ALTER TABLE usage_comparisons ADD COLUMN charged REAL;
ALTER TABLE usage_comparisons ADD COLUMN fair REAL;
