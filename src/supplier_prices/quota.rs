//! Compile supplier decisions into the existing, model-name-only wire format.
//! Never consult supplier_models here. Remote discovery is only for the picker.
use super::*;
use crate::{
    model_price_catalog::{PricingCatalog, execution_price},
    share_value_pricing::{ExecutionModelPrice, PricingSnapshot},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

type Rates = BTreeMap<String, ExecutionModelPrice>;
#[derive(Default, serde::Serialize)]
pub(crate) struct Inputs {
    pub installations: BTreeMap<String, BTreeSet<String>>,
    pub models: BTreeMap<String, BTreeSet<String>>,
}
#[derive(Default)]
pub(crate) struct Plan {
    pub conflicts: BTreeSet<(String, String)>,
    pub global: Rates,
    local: BTreeMap<String, Rates>,
}
impl Inputs {
    pub(crate) fn read(c: &Connection) -> Result<Self> {
        let mut input = Self::default();
        for (id, _, bindings) in Bindings::all(c)? {
            for (supplier, p) in bindings.apps.into_values() {
                input
                    .installations
                    .entry(id.clone())
                    .or_default()
                    .insert(supplier.clone());
                if let Some(crate::models::ShareProviderModelPolicy::Single { upstream_model }) =
                    p.model_policy
                    && let Some(model) = model_key(&upstream_model)
                {
                    input
                        .models
                        .entry(model)
                        .or_default()
                        .insert(supplier.clone());
                }
                for m in p.models {
                    if let Some(model) = model_key(&m.actual_model) {
                        input
                            .models
                            .entry(model)
                            .or_default()
                            .insert(supplier.clone());
                    }
                }
            }
        }
        let mut q = c.prepare(
            "SELECT DISTINCT model,supplier FROM supplier_model_usage WHERE requests>0
            UNION SELECT lower(trim(p.model)),j.key
            FROM token_market_products p,json_each(p.sources_json) j WHERE p.enabled",
        )?;
        for row in q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (model, supplier): (String, String) = row?;
            input
                .models
                .entry(model)
                .or_default()
                .insert(market_key(&supplier).into());
        }
        Ok(input)
    }
    // Sorted sets describe precisely the inputs to derive. Neither heartbeat
    // metadata nor changes to counts within a bucket affect this digest.
    pub(crate) fn fingerprint(&self) -> String {
        hex::encode(Sha256::digest(
            serde_json::to_vec(self).expect("string sets"),
        ))
    }
    pub(crate) fn pending(c: &Connection) -> Result<bool> {
        let published = c.query_row("SELECT published FROM supplier_price_state", [], |r| {
            r.get::<_, Option<String>>(0)
        })?;
        Ok(published.as_deref() != Some(&Self::read(c)?.fingerprint()))
    }
    pub(crate) fn derive(
        mut self,
        catalog: &PricingCatalog,
        at: i64,
        mappings: &BTreeMap<String, String>,
    ) -> Plan {
        let mut plan = Plan::default();
        for (s, m) in catalog.choices() {
            self.models.entry(m.into()).or_default().insert(s.into());
        }
        let mut clients = BTreeMap::<&str, Vec<&str>>::new();
        for (id, keys) in &self.installations {
            for supplier in keys {
                clients.entry(supplier).or_default().push(id);
            }
        }
        // A pass-through channel can use its named rows even before its first log.
        for supplier in clients.keys() {
            for name in catalog.channel_names(supplier) {
                if let Some(name) = model_key(name) {
                    self.models
                        .entry(name)
                        .or_default()
                        .insert((*supplier).to_string());
                }
            }
        }
        for (name, suppliers) in self.models {
            if model_key(&name).is_none() {
                continue;
            }
            let mut prices = BTreeMap::new();
            let mut affected = false;
            for s in &suppliers {
                affected |= catalog.supplier_override(s, &name, at).is_some();
                if let Some(p) = catalog
                    .supplier_price(s, &name, at)
                    .and_then(execution_price)
                    .filter(|p| p.validate().is_ok())
                {
                    prices.insert(s, p);
                }
            }
            if !affected || prices.is_empty() {
                continue;
            }
            let first = prices.first_key_value().unwrap().1;
            let global = catalog
                .lookup(&name, at)
                .and_then(|(_, p)| execution_price(p));
            // The resource editor's explicit mappings already name a global
            // model. Local overrides preserve its resources and shadow its alias.
            if global.is_none()
                && !mappings.contains_key(&name)
                && prices.len() == suppliers.len()
                && prices.values().all(|p| p == first)
            {
                plan.global.insert(name, first.clone());
                continue;
            }
            let mut per_install = BTreeMap::<&str, Vec<_>>::new();
            for (supplier, price) in &prices {
                for id in clients.get(supplier.as_str()).into_iter().flatten() {
                    per_install.entry(id).or_default().push((*supplier, price));
                }
            }
            for (id, mut rows) in per_install {
                if rows.iter().any(|(_, p)| *p != rows[0].1) {
                    for (s, _) in &rows {
                        plan.conflicts.insert(((*s).clone(), name.clone()));
                    }
                }
                // Stable tie break: lower input rate, then supplier key.
                rows.sort_by_key(|(s, p)| {
                    let r = &p.rates["standard/base"];
                    let micros = |v: &Option<String>| {
                        v.as_ref()
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or_default()
                    };
                    (std::cmp::Reverse(micros(&r.output)), micros(&r.input), *s)
                });
                let best = rows[0].1;
                if global.as_ref() != Some(best) {
                    plan.local
                        .entry(id.into())
                        .or_default()
                        .insert(name.clone(), best.clone());
                }
            }
        }
        plan
    }
}
impl Plan {
    pub(crate) fn serialize(&self) -> Result<BTreeMap<String, String>> {
        self.local
            .iter()
            .map(|(id, rates)| {
                Ok((
                    id.clone(),
                    serde_json::to_string(rates).map_err(|e| AppError::Internal(e.to_string()))?,
                ))
            })
            .collect()
    }
}
pub(crate) fn publish(
    c: &Connection,
    fingerprint: &str,
    mut rows: BTreeMap<String, String>,
) -> Result<()> {
    let mut q = c.prepare("SELECT installation_id,prices_json FROM supplier_price_overlays")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, old) = row?;
        if rows.get(&id) == Some(&old) {
            rows.remove(&id);
        } else {
            c.execute(
                "DELETE FROM supplier_price_overlays WHERE installation_id=?1",
                params![id],
            )?;
        }
    }
    for (id, json) in rows {
        c.execute(
            "INSERT INTO supplier_price_overlays VALUES(?1,?2)",
            params![id, json],
        )?;
    }
    c.execute(
        "UPDATE supplier_price_state SET published=?1",
        params![fingerprint],
    )?;
    Ok(())
}
pub(crate) fn local(c: &Connection, id: &str) -> Result<Option<String>> {
    Ok(c.batch_row(crate::db::By::Client,
        "SELECT prices_json,installation_id FROM supplier_price_overlays WHERE installation_id IN (SELECT value FROM json_each(?1))",
        params![id],
        |r| r.get(0),
    )
    .optional()?)
}
pub(crate) fn apply(snapshot: &mut PricingSnapshot, rates: Rates) {
    for (name, mut price) in rates {
        if let Ok(old) = snapshot.model(&name) {
            price.resources.clone_from(&old.resources);
        }
        snapshot.exact_aliases.remove(&name);
        snapshot.models.insert(name, price);
    }
}
pub(crate) fn layered(
    base: &std::sync::Arc<PricingSnapshot>,
    raw: Option<&str>,
) -> Result<std::sync::Arc<PricingSnapshot>> {
    let Some(raw) = raw else {
        return Ok(base.clone());
    };
    let mut snapshot = (**base).clone();
    apply(
        &mut snapshot,
        serde_json::from_str(raw).map_err(|e| AppError::Internal(e.to_string()))?,
    );
    Ok(std::sync::Arc::new(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_price_catalog::supplier::{Edit, edit};
    use crate::store::share_value_quotas::owner_prices::OwnerRates;
    #[test]
    fn global_and_overlays_keep_the_v1_contract() {
        let c = crate::test_support::database().unwrap();
        let save = |s, n| {
            edit(
                &c,
                s,
                "sg",
                None,
                Edit::Manual(OwnerRates {
                    input: 1,
                    output: n,
                    cache_read: 0,
                    cache_write_5m: 0,
                    cache_write_1h: None,
                }),
                "owner",
                1000,
            )
            .unwrap()
        };
        let one = save("a", 10);
        let mut inputs = Inputs::default();
        inputs
            .installations
            .insert("client".into(), ["a".into()].into());
        let mut snapshot = one.execution_snapshot(1).unwrap();
        let plan = inputs.derive(&one, 1, &BTreeMap::new());
        assert!(plan.local.is_empty());
        apply(&mut snapshot, plan.global);
        assert_eq!(
            snapshot.model("sg").unwrap().rates["standard/base"]
                .output
                .as_deref(),
            Some("10")
        );
        let wire = snapshot.canonical_json().unwrap();
        assert_eq!(
            serde_json::from_str::<PricingSnapshot>(&wire).unwrap(),
            snapshot
        );
        let both = save("b", 20);
        let mut inputs = Inputs::default();
        inputs
            .installations
            .insert("client".into(), ["a".into(), "b".into()].into());
        inputs
            .installations
            .insert("other".into(), ["b".into()].into());
        inputs
            .installations
            .insert("unknown".into(), ["c".into()].into());
        let plan = inputs.derive(&both, 1, &BTreeMap::new());
        assert_eq!(plan.conflicts.len(), 2);
        assert!(plan.global.is_empty());
        assert!(!plan.local.contains_key("unknown"));
        assert_eq!(plan.local["client"], plan.local["other"]);
        snapshot.exact_aliases.insert("wire".into(), "sg".into());
        let high = plan.local["client"]["sg"].clone();
        apply(&mut snapshot, [("wire".into(), high.clone())].into());
        assert!(!snapshot.exact_aliases.contains_key("wire"));
        assert_eq!(
            snapshot.model("wire").unwrap().rates["standard/base"]
                .output
                .as_deref(),
            Some("20")
        );
        assert!(snapshot.canonical_json().is_ok());
    }
}
