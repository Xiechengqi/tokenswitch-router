-- The Agent client the seller's Server recognised from request headers
-- (`clientFamily`, e.g. `workbuddy`) and its normalised version. Sent only after
-- the Router announces `shareRequestClientIdentityV1`. Display and diagnosis
-- only: billing, capacity and routing never read these columns. NULL means the
-- Server did not report a client.
ALTER TABLE share_request_logs ADD COLUMN client_family TEXT;
ALTER TABLE share_request_logs ADD COLUMN client_version TEXT;
