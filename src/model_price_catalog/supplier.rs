//! Each choice has a private tariff generation. A LiteLLM anchor mirrors
//! all tiers, including long context, without inheriting a global admin edit.
use super::*;
use crate::store::share_value_quotas::owner_prices::OwnerRates;
use crate::supplier_prices::market_key;

const PREFIX: &str = "\x1fsupplier:";
pub(crate) fn manual(key: &str) -> bool {
    key.strip_prefix(PREFIX)
        .is_some_and(|v| v.starts_with("manual:"))
}
pub(crate) fn reserved(key: &str) -> bool {
    key.starts_with(PREFIX)
}

#[derive(Debug)]
pub(crate) struct Choice {
    pub revision: i64,
    pub anchor: Option<String>,
    pub key: String,
    start: i64,
    end: Option<i64>,
}
#[derive(Debug, Default)]
pub(super) struct Index {
    choices: BTreeMap<String, BTreeMap<String, Vec<Choice>>>,
    // A channel's unqualified name must identify a unique non-regional row.
    leaves: HashMap<String, Option<String>>,
}
fn channel(supplier: &str) -> Option<&'static str> {
    Some(match supplier.split('@').next()? {
        "openrouter" => "openrouter",
        "aws_bedrock_aksk" | "aws_bedrock_api_key" | "bedrock" => "bedrock",
        "opencode_zen" => "opencode",
        "nvidia" => "nvidia_nim",
        "deepseek_api" => "deepseek",
        "codex" => "openai",
        "claude" => "anthropic",
        "gemini" => "gemini",
        _ => return None,
    })
}
impl Index {
    pub(super) fn read(
        c: &Connection,
        models: &BTreeMap<String, Vec<Generation>>,
        revision: &mut String,
    ) -> Result<Self, AppError> {
        let mut index = Self::default();
        for (key, generations) in models {
            if !generations.iter().any(|g| g.derived) {
                continue;
            }
            if let Some((prefix, path)) = key.split_once('/')
                && let Some((_, leaf)) = path.rsplit_once('/')
                && matches!(prefix, "openrouter" | "opencode" | "nvidia_nim")
            {
                index
                    .leaves
                    .entry(format!("{prefix}/{leaf}"))
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| Some(key.clone()));
            }
        }
        let mut q=c.prepare("SELECT supplier,model,revision,from_sec,until_sec,tariff_key,anchor FROM supplier_price_history ORDER BY supplier,model,revision")?;
        let mut hash = Sha256::new();
        hash.update(revision.as_bytes());
        for row in q.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                Choice {
                    revision: r.get(2)?,
                    start: r.get(3)?,
                    end: r.get(4)?,
                    key: r.get(5)?,
                    anchor: r.get(6)?,
                },
            ))
        })? {
            let (supplier, model, choice) = row?;
            hash.update(format!("{supplier}\0{model}\0{choice:?}"));
            index
                .choices
                .entry(supplier)
                .or_default()
                .entry(model)
                .or_default()
                .push(choice);
        }
        if !index.choices.is_empty() {
            *revision = format!("{:x}", hash.finalize());
        }
        Ok(index)
    }
}

impl PricingCatalog {
    pub(crate) fn derived(&self, key: &str) -> Option<&ModelPrice> {
        self.models
            .get(key)?
            .iter()
            .find(|g| g.derived)
            .map(|g| &g.price)
    }
    pub(crate) fn canonical(&self, name: &str) -> Option<&str> {
        self.derived(name)
            .map(|p| p.price_key.as_str())
            .or_else(|| self.exact_aliases.get(name).map(String::as_str))
    }
    pub(crate) fn entries(&self) -> impl Iterator<Item = &ModelPrice> {
        self.models.keys().filter_map(|k| self.derived(k))
    }
    pub(crate) fn choices(&self) -> impl Iterator<Item = (&str, &str)> {
        self.suppliers.choices.iter().flat_map(|(s, models)| {
            models
                .iter()
                .filter(|(_, rows)| rows.last().is_some_and(|r| r.end.is_none()))
                .map(move |(m, _)| (s.as_str(), m.as_str()))
        })
    }
    pub(crate) fn choice(&self, supplier: &str, model: &str, at: i64) -> Option<&Choice> {
        self.suppliers
            .choices
            .get(market_key(supplier))?
            .get(model)?
            .iter()
            .rev()
            .find(|r| r.start <= at && r.end.is_none_or(|t| at < t))
    }
    pub(crate) fn channel_names(&self, supplier: &str) -> Vec<&str> {
        let Some(channel) = channel(supplier) else {
            return vec![];
        };
        let prefix = format!("{channel}/");
        let mut names = Vec::new();
        for key in self
            .models
            .keys()
            .filter(|k| k.starts_with(&prefix) && self.derived(k).is_some())
        {
            let name = &key[prefix.len()..];
            names.push(name);
            if let Some((_, leaf)) = name.rsplit_once('/')
                && self.leaf_matches(&prefix, leaf, key)
            {
                names.push(leaf)
            }
        }
        names
    }
    fn leaf_matches(&self, prefix: &str, leaf: &str, key: &str) -> bool {
        self.suppliers
            .leaves
            .get(&format!("{prefix}{leaf}"))
            .and_then(|v| v.as_deref())
            == Some(key)
    }
    pub(crate) fn supplier_override(
        &self,
        supplier: &str,
        model: &str,
        at: i64,
    ) -> Option<&ModelPrice> {
        let name = model.trim().to_ascii_lowercase();
        if let Some(choice) = self.choice(supplier, &name, at) {
            return self.direct_price_at(&choice.key, at);
        }
        let prefix = channel(supplier)?;
        let path = format!("{prefix}/");
        let key = if name.starts_with(&path) {
            name
        } else {
            path + &name
        };
        self.derived(&key)
            .or_else(|| self.derived(self.suppliers.leaves.get(&key)?.as_deref()?))
    }
    pub(crate) fn supplier_price(
        &self,
        supplier: &str,
        model: &str,
        at: i64,
    ) -> Option<&ModelPrice> {
        self.supplier_override(supplier, model, at)
            .or_else(|| self.lookup(model, at).map(|(_, p)| p))
    }
    pub(crate) fn lookup_for(
        &self,
        supplier: Option<&str>,
        model: &str,
        at: i64,
    ) -> Option<(&str, &ModelPrice)> {
        let price = self.supplier_price(supplier.unwrap_or_default(), model, at)?;
        Some((&price.price_key, price))
    }
}

pub(crate) enum Edit {
    Manual(OwnerRates),
    Anchor(String),
    Restore,
}

fn copy_anchor(c: &Connection, key: &str, anchor: &str, at: i64) -> Result<(), AppError> {
    if c.execute(
        "INSERT INTO model_price_catalog
        SELECT ?1,?2,NULL,display_name,currency,long_context_threshold,long_context_inclusive,
        supports_cache_breakdown,'admin','Supplier anchor',?2 FROM model_price_catalog
        WHERE source='derived' AND price_key=?3",
        params![key, at, anchor],
    )? != 1
    {
        return Err(AppError::BadRequest("unknown LiteLLM price key".into()));
    }
    c.execute(
        "INSERT INTO model_price_rates
        SELECT ?1,?2,service_tier,context_tier,input_micros_per_1m,output_micros_per_1m,
        cache_read_micros_per_1m,cache_write_5m_micros_per_1m,cache_write_1h_micros_per_1m
        FROM model_price_rates WHERE price_key=?3 AND effective_from=0",
        params![key, at, anchor],
    )?;
    Ok(())
}

pub(super) fn refresh_anchors(
    c: &Connection,
    catalog: &PricingCatalog,
    at: i64,
) -> Result<bool, AppError> {
    let mut changed = false;
    for (s, m) in catalog.choices() {
        let Some(choice) = catalog.choice(s, m, at) else {
            continue;
        };
        let Some(anchor) = choice.anchor.as_deref().and_then(|a| catalog.derived(a)) else {
            continue;
        };
        let mut next = anchor.clone();
        next.price_key = choice.key.clone();
        if catalog.direct_price_at(&choice.key, at) == Some(&next) {
            continue;
        }
        // Multiple reloads in one price second have no distinct window.
        c.execute(
            "DELETE FROM model_price_catalog WHERE price_key=?1 AND effective_from=?2",
            params![choice.key, at],
        )?;
        c.execute("UPDATE model_price_catalog SET effective_to=?2 WHERE price_key=?1 AND effective_from<?2 AND effective_to IS NULL",params![choice.key,at])?;
        copy_anchor(c, &choice.key, &anchor.price_key, at)?;
        changed = true;
    }
    Ok(changed)
}

pub(crate) fn edit(
    c: &Connection,
    supplier: &str,
    model: &str,
    expected: Option<i64>,
    edit: Edit,
    actor: &str,
    ms: i64,
) -> Result<Arc<PricingCatalog>, AppError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current: Option<i64> = tx
        .query_row(
            "SELECT revision FROM supplier_model_prices WHERE supplier=?1 AND model=?2",
            params![supplier, model],
            |r| r.get(0),
        )
        .optional()?;
    if expected != current || (current.is_none() && matches!(edit, Edit::Restore)) {
        return Err(AppError::Conflict("supplier model price changed".into()));
    }
    let revision:i64=tx.query_row("SELECT coalesce(max(revision),0)+1 FROM supplier_price_history WHERE supplier=?1 AND model=?2",params![supplier,model],|r|r.get(0))?;
    let at = ms / 1000;
    tx.execute(
        "UPDATE model_price_catalog SET effective_to=max(?3,effective_from+1)
        WHERE effective_to IS NULL AND price_key IN (SELECT tariff_key FROM supplier_price_history
        WHERE supplier=?1 AND model=?2 AND until_sec IS NULL)",
        params![supplier, model, at],
    )?;
    tx.execute("UPDATE supplier_price_history SET until_sec=?3 WHERE supplier=?1 AND model=?2 AND until_sec IS NULL",params![supplier,model,at])?;
    tx.execute(
        "DELETE FROM supplier_model_prices WHERE supplier=?1 AND model=?2",
        params![supplier, model],
    )?;
    if !matches!(edit, Edit::Restore) {
        let kind = if matches!(edit, Edit::Manual(_)) {
            "manual"
        } else {
            "anchor"
        };
        let key = format!(
            "{PREFIX}{kind}:{:x}:{revision}",
            Sha256::digest(format!("{supplier}\0{model}"))
        );
        let anchor = match edit {
            Edit::Manual(r) => {
                insert_admin_price(
                    &tx,
                    &AdminModelPriceInput {
                        price_key: key.clone(),
                        display_name: model.into(),
                        input: r.input,
                        output: r.output,
                        cache_read: r.cache_read,
                        cache_write_5m: r.cache_write_5m,
                        cache_write_1h: r.cache_write_1h,
                        expected_effective_from: None,
                        expect_unpriced: false,
                    },
                    at,
                )?;
                None
            }
            Edit::Anchor(a) => {
                copy_anchor(&tx, &key, &a, at)?;
                Some(a)
            }
            Edit::Restore => unreachable!(),
        };

        tx.execute(
            "INSERT INTO supplier_model_prices VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                supplier,
                model,
                kind,
                anchor.as_deref().unwrap_or(&key),
                revision,
                ms,
                actor
            ],
        )?;
        tx.execute(
            "INSERT INTO supplier_price_history VALUES(?1,?2,?3,?4,NULL,?5,?6,?7)",
            params![supplier, model, revision, at, key, anchor, actor],
        )?;
    }
    let catalog = Arc::new(read_snapshot(&tx)?);
    tx.commit()?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manual_edit(n: i64) -> Edit {
        Edit::Manual(OwnerRates {
            input: n,
            output: n,
            cache_read: 0,
            cache_write_5m: 0,
            cache_write_1h: None,
        })
    }
    #[test]
    fn supplier_price_cas_history_and_private_keys() {
        let c = crate::test_support::database().unwrap();
        let mut doc = embedded_document().unwrap();
        let name = "vendor-preview-sg";
        let target = "tencent/hy4";
        let s = "codebuddy_oauth@intl";
        let save = |rev, action, time: i64| edit(&c, s, name, rev, action, "owner", time * 1000);
        doc.models
            .retain(|m| m.price_key == target || m.price_key == "tencent/hy3");
        doc.aliases.clear();
        write_derived_rows(&c, &doc, 1).unwrap();
        let first = save(None, manual_edit(0), 2).unwrap();
        assert!(matches!(
            save(None, manual_edit(1), 3),
            Err(AppError::Conflict(_))
        ));
        let key = &first.choice(s, name, 2).unwrap().key;
        assert!(reserved(key));
        assert!(first.lookup(key, 2).is_none());
        assert!(
            first
                .supplier_price("codebuddy_oauth@cn", name, 2)
                .is_none()
        );
        assert!(
            !first
                .execution_snapshot(2)
                .unwrap()
                .models
                .contains_key(key)
        );
        assert!(!first.entries().any(|p| reserved(&p.price_key)));
        assert!(
            list_admin_prices(&c, &first, 2)
                .unwrap()
                .models
                .iter()
                .all(|p| !reserved(&p.model_key))
        );
        let anchored = save(Some(1), Edit::Anchor(target.into()), 3).unwrap();
        assert!(save(Some(1), Edit::Restore, 4).is_err());
        assert_ne!(anchored.revision(), first.revision());
        assert_eq!(anchored.supplier_price(s, name, 2).unwrap().price_key, *key);
        assert_eq!(
            anchored.supplier_price(s, name, 3).unwrap().rates,
            anchored.derived(target).unwrap().rates
        );
        let model = doc
            .models
            .iter_mut()
            .find(|m| m.price_key == target)
            .unwrap();
        model.rates[0].output = "7654321".into();
        let moved = write_derived_rows(&c, &doc, 4).unwrap();
        assert_ne!(
            moved.supplier_price(s, name, 4).unwrap().rates,
            moved.supplier_price(s, name, 3).unwrap().rates
        );
        doc.models.retain(|m| m.price_key != target);
        let missing = write_derived_rows(&c, &doc, 5).unwrap();
        assert!(missing.derived(target).is_none());
        assert_eq!(
            missing.supplier_price(s, name, 5).unwrap().rates,
            moved.derived(target).unwrap().rates
        );
        let restored = save(Some(2), Edit::Restore, 6).unwrap();
        assert!(restored.supplier_price(s, name, 6).is_none());
        assert!(restored.supplier_price(s, name, 5).is_some());
        let next = save(None, manual_edit(11), 7).unwrap();
        assert_eq!(next.choice(s, name, 7).unwrap().revision, 3);
    }
}
