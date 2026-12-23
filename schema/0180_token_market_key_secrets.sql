-- Leave the authentication digest and the original Key IDs untouched.
-- Older keys acquire an encrypted copy on successful authentication or rotation.
CREATE TABLE token_market_key_secrets (
    key_id TEXT PRIMARY KEY NOT NULL REFERENCES token_market_keys(id) ON DELETE CASCADE,
    key_version INTEGER NOT NULL CHECK(key_version > 0),
    nonce TEXT NOT NULL,
    ciphertext TEXT NOT NULL
);

-- Never retain the prior secret when the key changes or is revoked.
CREATE TRIGGER token_market_forget_key_secret
AFTER UPDATE OF key_hash, revoked_ms ON token_market_keys
WHEN NEW.revoked_ms IS NOT NULL OR NEW.key_hash IS NOT OLD.key_hash
BEGIN
    DELETE FROM token_market_key_secrets WHERE key_id=OLD.id;
END;
