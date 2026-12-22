//! Router-owned USD equivalents, not upstream subscription invoices.
//! Only publish exact rates for shapes enforced by the Codex OAuth adapter.
//! Older Clients ignore the new markers and still require manual verification.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CodexDefaults {
    pub enabled: bool,
    pub image_output: String,
    pub image_reference: String,
    pub web_search: String,
    // Used when adding a scoped store. This never grants access to an index.
    pub file_search: String,
}

impl Default for CodexDefaults {
    fn default() -> Self {
        Self {
            enabled: true,
            image_output: "200000000000".into(),
            image_reference: "100000000000".into(),
            web_search: "30000000000".into(),
            file_search: "10000000000".into(),
        }
    }
}

impl ResourcePriceSettings {
    pub(super) fn effective_codex_defaults(&self) -> CodexDefaults {
        self.codex_defaults.clone().unwrap_or_else(|| {
            // Older installations with scoped grants must explicitly opt in
            // before other models, bindings or routes become eligible.
            let customized = self.models.iter().any(|(name, rates)| {
                rates.keys().any(|key| key.contains("/codex-v1/"))
                    // Keep a densely configured legacy model publishable on upgrade.
                    || rates.len() + default_dimensions(name) > crate::share_value_pricing::MAX_RESOURCE_DIMENSIONS
            });
            CodexDefaults { enabled: !customized, ..Default::default() }
        })
    }
}

const IMAGE: &str = "gpt-image-2";
const VARIANTS: [&str; 5] = [
    "1024x1024/medium",
    "reference/high/plain",
    "reference/high/mask",
    "reference/low/plain",
    "reference/low/mask",
];

fn is_text_driver(name: &str) -> bool {
    name.strip_prefix("gpt-")
        .and_then(|suffix| suffix.split(['.', '-']).next())
        .is_some_and(|major| matches!(major, "5" | "6"))
}

// Each exact price has one metadata entry.
fn default_dimensions(model: &str) -> usize {
    if model == IMAGE {
        2 * VARIANTS.len()
    } else if is_text_driver(model) {
        2 * (3 * VARIANTS.len() + 2)
    } else {
        0
    }
}

fn add(model: &mut ExecutionModelPrice, dimension: &str, path: &str, rate: &str) {
    let key = format!("{dimension}/codex-v1/{path}");
    // An explicit override (including a disabled zero) has its own approval
    // set. Never broaden that set with a second, automatic verification.
    if !model.resources.contains_key(&key) {
        model.resources.insert(key, rate.to_owned());
        model
            .resources
            .insert(format!("{dimension}/codex-bounded-v1/{path}"), "0".into());
    }
}

pub(super) fn publish_defaults(
    snapshot: &mut PricingSnapshot,
    settings: &ResourcePriceSettings,
) -> Result<(), AppError> {
    let defaults = settings.effective_codex_defaults();
    for rate in [
        &defaults.image_output,
        &defaults.image_reference,
        &defaults.web_search,
        &defaults.file_search,
    ] {
        if !matches!(unsigned_decimal(rate), Ok(n) if n > 0 && n <= i128::from(i64::MAX)) {
            return Err(AppError::BadRequest(
                "Codex default rates must be positive integer picoUSD amounts".into(),
            ));
        }
    }
    if !defaults.enabled {
        return Ok(());
    }

    if !settings.exact_aliases.contains_key(IMAGE) && !snapshot.exact_aliases.contains_key(IMAGE) {
        snapshot
            .models
            .entry(IMAGE.into())
            .or_insert_with(|| ExecutionModelPrice {
                context_input_basis: ContextInputBasis::RawInput,
                long_context_threshold: None,
                long_context_inclusive: false,
                rates: BTreeMap::new(),
                resources: BTreeMap::new(),
            });
    }
    for (name, model) in &mut snapshot.models {
        let surfaces: &[&str] = if name == IMAGE {
            &["images"]
        } else if is_text_driver(name) && !model.rates.is_empty() {
            for surface in ["http", "ws"] {
                add(
                    model,
                    "tool.web_search",
                    &format!("{surface}/web_search"),
                    &defaults.web_search,
                );
            }
            &["images-bridge", "http", "ws"]
        } else {
            continue;
        };
        for surface in surfaces {
            for variant in VARIANTS {
                let rate = if variant.starts_with("reference/") {
                    &defaults.image_reference
                } else {
                    &defaults.image_output
                };
                add(
                    model,
                    "image.output",
                    &format!("{surface}/{IMAGE}/{variant}"),
                    rate,
                );
            }
        }
        if model.resources.len() > crate::share_value_pricing::MAX_RESOURCE_DIMENSIONS {
            return Err(AppError::BadRequest(format!(
                "resource price limit exceeded for {name}, reduce overrides or disable Codex defaults"
            )));
        }
    }
    Ok(())
}
