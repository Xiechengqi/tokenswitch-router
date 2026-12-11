//! Verify the small signed release statement before trusting a mirror's size or digest.
use anyhow::{Context, Result, ensure};
use sigstore_verify::{
    IdentityMatcher, VerificationPolicy, Verifier,
    trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot},
    types::{Bundle, SignatureContent, Statement},
};

pub const MAX_BUNDLE_BYTES: usize = 256 * 1024;
pub const ASSET: &str = "tokenswitch-router-linux-amd64";
const WORKFLOW: &str = "https://github.com/Xiechengqi/tokenswitch-router/.github/workflows/build-release.yml@refs/heads/master";
const PREDICATE: &str =
    "https://github.com/Xiechengqi/tokenswitch-router/attestations/release-asset/v1";

pub struct VerifiedRelease {
    pub size: u64,
    pub sha256: String,
}

impl VerifiedRelease {
    pub fn check_digest(&self, actual: &str) -> Result<()> {
        ensure!(
            actual == self.sha256,
            "downloaded Router SHA-256 differs from the signed release; retry after the mirror refreshes"
        );
        Ok(())
    }
}

pub fn verify(bytes: &[u8]) -> Result<VerifiedRelease> {
    ensure!(
        bytes.len() <= MAX_BUNDLE_BYTES,
        "release proof is too large"
    );
    let json = std::str::from_utf8(bytes).context("invalid release proof encoding")?;
    let bundle = Bundle::from_json(json).context("invalid Sigstore release bundle")?;
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        anyhow::bail!("expected a signed Router release statement");
    };
    let statement: Statement = serde_json::from_slice(envelope.payload.as_bytes())
        .context("invalid signed release statement")?;
    ensure!(
        statement.type_ == "https://in-toto.io/Statement/v1"
            && statement.predicate_type == PREDICATE,
        "unexpected release proof type"
    );
    let [subject] = statement.subject.as_slice() else {
        anyhow::bail!("expected a single release asset");
    };
    ensure!(subject.name == ASSET, "unexpected release asset");
    let digest = subject.digest.sha256.context("missing release SHA-256")?;
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT)
        .context("invalid embedded Sigstore trust root")?;
    Verifier::new(&root)
        .context("could not initialize release verifier")?
        .verify(
            digest,
            &bundle,
            &VerificationPolicy::new(
                IdentityMatcher::Uri(WORKFLOW.into()),
                "https://token.actions.githubusercontent.com",
            ),
        )
        .context("Router release signer, signature or transparency proof did not verify")?;
    let size = statement.predicate["size"]
        .as_u64()
        .filter(|v| *v > 0)
        .context("invalid signed asset size")?;
    let run = statement.predicate["runNumber"]
        .as_u64()
        .filter(|v| *v > 0)
        .context("missing publication number")?;
    if let Some(installed) = option_env!("TOKENSWITCH_ROUTER_RELEASE_RUN_NUMBER")
        .and_then(|value| value.parse::<u64>().ok())
    {
        ensure!(
            run >= installed,
            "mirror returned an older release than the installed Router"
        );
    }
    Ok(VerifiedRelease {
        size,
        sha256: digest.to_hex(),
    })
}
