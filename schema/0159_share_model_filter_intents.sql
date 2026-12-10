-- A pending local Provider write fences quotes and orders until publication
-- or a signed reconciliation of the durable Client configuration.
CREATE TABLE share_model_filter_intents (
    share_id TEXT PRIMARY KEY REFERENCES shares(share_id) ON DELETE CASCADE,
    installation_id TEXT NOT NULL,
    intent_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    target_json TEXT NOT NULL
);
CREATE INDEX share_model_filter_intents_installation ON share_model_filter_intents(installation_id);

-- Only accepted descriptors publish admission policy. Health refreshes can arrive out of order.
ALTER TABLE shares ADD COLUMN provider_model_policies_json TEXT;
