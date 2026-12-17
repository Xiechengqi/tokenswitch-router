-- A signed installation may request an address. Only mailbox proof promotes it.
CREATE TABLE client_owner_claims (
    installation_id TEXT PRIMARY KEY,
    email TEXT NOT NULL COLLATE NOCASE,
    state TEXT NOT NULL CHECK (state IN ('pending','legacy','rejected')),
    created_at TEXT NOT NULL
);
-- Prior installation signatures cannot be distinguished from verified binds.
-- Preserve existing services and leases; ask for confirmation on direct access.
INSERT INTO client_owner_claims
SELECT installation_id,lower(trim(owner_email)),'legacy',datetime('now')
FROM client_identities c
WHERE lifecycle='active' AND owner_verified_at IS NOT NULL AND owner_email IS NOT NULL
AND NOT EXISTS (
 SELECT 1 FROM user_sessions s JOIN users u ON u.id=s.user_id
 WHERE s.auth_source_kind='client_installation' AND s.auth_source_id=c.installation_id
 AND s.email_authenticated_at IS NOT NULL AND lower(u.email_normalized)=lower(c.owner_email)
);
-- Only registration mail may use tentative destinations.
CREATE VIEW client_registration_addresses AS
SELECT i.id, CASE WHEN c.state='rejected' THEN NULL
 WHEN i.owner_verified_at IS NOT NULL THEN lower(i.owner_email)
 WHEN c.state='pending' THEN c.email END AS email
FROM installations i LEFT JOIN client_owner_claims c ON c.installation_id=i.id
WHERE i.lifecycle='active';
