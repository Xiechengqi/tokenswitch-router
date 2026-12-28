//! The digest remains the authority for API calls. Only an authenticated
//! owner's explicit reveal request needs to open the encrypted copy.
use super::*;
use crate::secret_ring::{KeyRingSpec, SecretRing};
use std::path::Path;
use zeroize::Zeroizing;

const SPEC: KeyRingSpec = KeyRingSpec {
    label: "Token Market API",
    key_file: "token-market-master-key",
    ring_env: "TOKENSWITCH_ROUTER_TOKEN_MARKET_MASTER_KEYS",
    single_env: "TOKENSWITCH_ROUTER_TOKEN_MARKET_MASTER_KEY",
};

#[derive(Clone)]
pub(crate) struct KeyVault(SecretRing);

fn context(buyer: &str, id: &str, digest: &str) -> String {
    json!(["token-market-key-v1", buyer, id, digest]).to_string()
}

impl KeyVault {
    pub(crate) fn exposure_tags(&self, key: &str) -> Vec<String> {
        self.0.lookup_tags("request-secret:v1", key)
    }

    pub(crate) fn load(c: &Connection, data_dir: &Path) -> Result<Self> {
        let exists = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_key_secrets)",
            [],
            |r| r.get(0),
        )?;
        SecretRing::load(&SPEC, data_dir, exists)
            .map(Self)
            .map_err(|e| AppError::Internal(format!("load Token Market API key ring: {e}")))
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self(SecretRing::for_test_ring(SPEC.label, &[(1, 17)]))
    }

    /// Also used for 0179 keys. The guarded insert cannot attach a late
    /// authentication to an already rotated or revoked credential.
    pub(super) fn save(&self, c: &Connection, buyer: &str, id: &str, raw: &str) -> Result<()> {
        let digest = hash(raw);
        let (ciphertext, nonce) = self.0.seal(raw, &context(buyer, id, &digest))?;
        let changed = c.execute(
            "INSERT INTO token_market_key_secrets(key_id,key_version,nonce,ciphertext)
             SELECT id,?4,?5,?6 FROM token_market_keys
             WHERE id=?1 AND buyer=?2 AND key_hash=?3 AND revoked_ms IS NULL
             ON CONFLICT(key_id) DO NOTHING",
            params![id, buyer, digest, self.0.version, nonce, ciphertext],
        )?;
        if changed != 1 {
            return Err(AppError::Conflict("API key changed".into()));
        }
        Ok(())
    }

    pub(super) fn reveal_tx(
        &self,
        c: &Connection,
        buyer: &str,
        id: &str,
        now: i64,
    ) -> Result<Option<Zeroizing<String>>> {
        let (digest, version, nonce, ciphertext) = c
            .query_row(
                "SELECT k.key_hash,s.key_version,s.nonce,s.ciphertext
             FROM token_market_keys k JOIN users u ON u.id=k.buyer
             LEFT JOIN token_market_key_secrets s ON s.key_id=k.id
             WHERE k.buyer=?1 AND k.id=?2 AND k.revoked_ms IS NULL AND k.auth_version=u.auth_version
               AND u.status='active' AND u.email_verified_at IS NOT NULL",
                params![buyer, id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| AppError::NotFound("API key not found".into()))?;
        let (Some(version), Some(nonce), Some(ciphertext)) = (version, nonce, ciphertext) else {
            return Ok(None);
        };
        let raw = self
            .0
            .open(&ciphertext, &nonce, &context(buyer, id, &digest), version)?;
        if hash(raw.as_bytes()) != digest {
            return Err(AppError::Internal(
                "Token Market key verification failed".into(),
            ));
        }
        audit(c, buyer, "reveal_paid_key", id, json!({}), now)?;
        Ok(Some(raw))
    }
}
