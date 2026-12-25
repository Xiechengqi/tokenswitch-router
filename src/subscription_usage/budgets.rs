//! What the Router Owner says a tier is worth per reset cycle.
use super::*;

pub(super) const MAX_USD_MICROS: i64 = 1_000_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Budget {
    pub plan_label: String,
    pub cycle_days: i64,
    pub usd_micros: i64,
    pub updated_ms: i64,
}

impl Budget {
    /// The same daily rate over `days`, rounded to the nearest micro.
    pub(super) fn over(&self, days: i64) -> i64 {
        let total = i128::from(self.usd_micros) * i128::from(days);
        let cycle = i128::from(self.cycle_days.max(1));
        i64::try_from((total + cycle / 2) / cycle).unwrap_or(i64::MAX)
    }
}

pub(super) type Budgets = BTreeMap<(String, String), Budget>;

pub(super) fn all(c: &Connection) -> Result<Budgets> {
    let mut q = c.prepare(
        "SELECT provider_type,plan_key,plan_label,cycle_days,usd_micros,updated_ms FROM subscription_budgets",
    )?;
    let rows = q.query_map([], |r| {
        Ok((
            (r.get(0)?, r.get(1)?),
            Budget {
                plan_label: r.get(2)?,
                cycle_days: r.get(3)?,
                usd_micros: r.get(4)?,
                updated_ms: r.get(5)?,
            },
        ))
    })?;
    Ok(rows.collect::<crate::db::Result<_>>()?)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Edit {
    pub provider_type: String,
    pub plan_key: String,
    /// How the provider writes a tier the Router has no name for.
    pub plan_label: String,
    pub cycle_days: i64,
    /// Absent takes the budget away.
    #[serde(default)]
    pub usd_micros: Option<i64>,
    /// `updatedMs` of the budget on screen, or absent when there was none.
    #[serde(default)]
    pub version: Option<i64>,
}

pub(super) fn save(c: &Connection, actor: &str, edit: &Edit, now_ms: i64) -> Result<()> {
    let invalid = |message: &str| AppError::Coded {
        status: StatusCode::BAD_REQUEST,
        code: "SUBSCRIPTION_BUDGET_INVALID",
        message: message.into(),
        details: json!({}),
    };
    let provider = plans::provider_type(&edit.provider_type);
    // The key must be one a Share can report, or the budget would never apply.
    let mut plan = plans::parse(&provider, &edit.plan_key)
        .filter(|_| plans::is_subscription(&provider) && provider.len() <= 64)
        .ok_or_else(|| invalid("unknown subscription tier"))?;
    if let Some(reported) = plans::parse(&provider, &edit.plan_label)
        && reported.key == plan.key
    {
        plan.label = reported.label;
    }
    if !(1..=31).contains(&edit.cycle_days) {
        return Err(invalid("the reset cycle must be 1 to 31 days"));
    }
    if edit
        .usd_micros
        .is_some_and(|v| !(1..=MAX_USD_MICROS).contains(&v))
    {
        return Err(invalid(
            "the budget must be above $0 and at most $1,000,000",
        ));
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let before: Option<(i64, i64, i64)> = tx
        .query_row(
            "SELECT updated_ms,cycle_days,usd_micros FROM subscription_budgets WHERE provider_type=?1 AND plan_key=?2",
            params![provider, plan.key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if before.map(|b| b.0) != edit.version {
        return Err(AppError::coded_conflict(
            "SUBSCRIPTION_BUDGET_CHANGED",
            "This budget was changed by someone else; reload and retry",
            json!({"version": before.map(|b| b.0)}),
        ));
    }
    match edit.usd_micros {
        Some(usd) => tx.execute(
            "INSERT INTO subscription_budgets VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(provider_type,plan_key) DO UPDATE SET plan_label=excluded.plan_label,
                cycle_days=excluded.cycle_days,usd_micros=excluded.usd_micros,
                updated_ms=excluded.updated_ms,updated_by=excluded.updated_by",
            params![
                provider,
                plan.key,
                plan.label,
                edit.cycle_days,
                usd,
                now_ms.max(edit.version.unwrap_or(0) + 1),
                actor
            ],
        )?,
        None => tx.execute(
            "DELETE FROM subscription_budgets WHERE provider_type=?1 AND plan_key=?2",
            params![provider, plan.key],
        )?,
    };
    crate::store::record_admin_audit_tx(
        &tx,
        Some(actor),
        "subscription_budget.save",
        Some(&json!({"providerType": provider, "planKey": plan.key,
            "before": before.map(|(_, days, usd)| json!({"cycleDays": days, "usdMicros": usd})),
            "after": edit.usd_micros.map(|usd| json!({"cycleDays": edit.cycle_days, "usdMicros": usd}))})),
        None,
    )?;
    tx.commit()?;
    Ok(())
}
