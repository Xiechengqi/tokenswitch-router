//! Daily Share subscriptions authorize purchases by Key ID. Only the Router
//! ever receives the secret. Revocation does not reset today's spending.
use super::*;
pub(crate) use keys::revoke_tx;

const USD: i64 = 100 * crate::market_common::MONEY_UNITS_PER_MINOR;

fn enabled(c: &Connection) -> Result<bool> {
    Ok(c.cached_row(
        "SELECT s.enabled FROM token_market_settings s WHERE s.id=1",
        [],
        |r| r.get(0),
    )?)
}

pub(super) fn subscription(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.batch_row(
        crate::db::By::Key,
        "SELECT json_extract(details_json,'$.subscriptionId'),subject FROM token_market_audit INDEXED BY token_market_overflow_key
        WHERE subject IN (SELECT value FROM json_each(?1)) AND action='share_daily_overflow'",
        params![key],
        |r| r.get(0),
    )
    .optional()?)
}

pub(super) fn require_personal(c: &Connection, key: &str) -> Result<()> {
    if subscription(c, key)?.is_some() {
        return Err(invalid("Manage this key from the Share subscription"));
    }
    Ok(())
}

const HISTORY: &str = "SELECT subject FROM token_market_audit WHERE action='share_daily_overflow'
    AND json_extract(details_json,'$.subscriptionId')=?1";

pub(crate) fn spent_tx(c: &Connection, sub: &str, since: i64, until: Option<i64>) -> Result<i64> {
    Ok(c.batch_scalar(
        crate::db::By::Subscription,
        &format!(
            "SELECT coalesce(sum(gross),0) FROM token_market_daily
        WHERE audience='key' AND subject IN ({HISTORY}) AND settlement_day>=?2
        AND (?3 IS NULL OR settlement_day<?3)"
        ),
        params![sub, since, until],
    )?)
}

pub(super) fn held_tx(
    c: &Connection,
    sub: &str,
    buyer: &str,
    replacing: Option<&str>,
) -> Result<(i64, i64)> {
    decode(&c.batch_scalar::<String>(
        crate::db::By::Subscription,
        &format!(
            "SELECT json_array(coalesce(sum(reserve_units),0),count(*) FILTER (WHERE reserve_units>0))
        FROM token_market_orders INDEXED BY token_market_orders_active
        WHERE key_id IN ({HISTORY}) AND buyer=?2 AND settlement_seq IS NULL AND id IS NOT ?3"
        ),
        params![sub, buyer, replacing],
    )?)
}

// The initial reservation only estimates input. Enforce the hard ceiling
// under the settlement write lock, including late receipts after revocation.
pub(super) fn ceiling_tx(c: &Connection, key: &str, ts: i64) -> Result<i64> {
    let Some(sub) = subscription(c, key)? else {
        return Ok(i64::MAX);
    };
    let limit: i64 = c.query_row(
        "SELECT min(k.limit_units,coalesce(live.limit_units,k.limit_units))
        FROM token_market_keys k LEFT JOIN share_daily_subscriptions s ON s.id=?2
        LEFT JOIN token_market_keys live ON live.id=s.overflow_key_id WHERE k.id=?1",
        params![key, sub],
        |r| r.get(0),
    )?;
    Ok((limit - spent_tx(c, &sub, keys::Period::Day.window(ts).0, None)?).max(0))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Setting {
    limit_usd: Option<i64>,
    outage: Option<bool>,
    account: Option<bool>,
    revision: i64,
    #[serde(default)]
    accept_paid_third_party: bool,
}

pub(crate) fn configure_tx(
    c: &Connection,
    vault: &KeyVault,
    buyer: &str,
    sub: &str,
    old: Option<&str>,
    input: Setting,
    ts: i64,
) -> Result<()> {
    let Some(usd) = input.limit_usd else {
        if let Some(key) = old {
            revoke_tx(c, buyer, key, ts)?;
        }
        return Ok(());
    };
    if !enabled(c)? {
        return Err(inactive());
    }
    // The buyer reads this label in the Key list: name the Share, not the row.
    let share: String = c.query_row(
        "SELECT coalesce(nullif(h.subdomain,''),s.share_id) FROM share_daily_subscriptions s
         LEFT JOIN shares h ON h.share_id=s.share_id WHERE s.id=?1",
        params![sub],
        |r| r.get(0),
    )?;
    let rules = keys::Rules {
        allow_web_search: old.is_none().then_some(false),
        label: format!("Share {share}").chars().take(80).collect(),
        scope: None,
        max_coefficient_ppm: None,
        fallback_model: Some(None),
        limit_units: Some(
            usd.checked_mul(USD)
                .ok_or_else(|| invalid("invalid daily limit"))?,
        ),
        limit_period: keys::Period::Day,
        expires_ms: None,
    };
    if let Some(key) = old
        && subscription(c, key)?.as_deref() == Some(sub)
        && input.revision > 0
    {
        keys::update_tx(
            c,
            buyer,
            key,
            keys::Edit {
                rules,
                paused: false,
                revision: input.revision,
            },
            ts,
        )?;
        c.execute(
            "UPDATE share_daily_subscriptions SET overflow_outage=coalesce(?1,overflow_outage),
             overflow_account=coalesce(?2,overflow_account) WHERE id=?3 AND overflow_key_id=?4",
            params![input.outage, input.account, sub, key],
        )?;
        return Ok(());
    }
    keys::require_consent(input.accept_paid_third_party)?;
    if let Some(key) = old {
        if live_limit(c, buyer, sub, key, None)?.is_some() {
            return Err(AppError::Conflict("Refresh the Share subscription".into()));
        }
        revoke_tx(c, buyer, key, ts)?;
    }
    let (key, _) = keys::create_tx(c, vault, buyer, rules, ts)?;
    audit(
        c,
        buyer,
        "share_daily_overflow",
        &key,
        json!({"subscriptionId":sub}),
        ts,
    )?;
    c.execute(
        "UPDATE share_daily_subscriptions SET overflow_key_id=?1,overflow_outage=?4,overflow_account=?5 WHERE id=?2 AND buyer_user_id=?3",
        params![key, sub, buyer, input.outage.unwrap_or(true), input.account.unwrap_or(false)],
    )?;
    Ok(())
}

pub(crate) fn live(c: &Connection, buyer: &str, sub: &str, key: &str, email: &str) -> Result<bool> {
    Ok(enabled(c)? && live_limit(c, buyer, sub, key, Some(email))?.is_some())
}

fn live_limit(
    c: &Connection,
    buyer: &str,
    sub: &str,
    key: &str,
    email: Option<&str>,
) -> Result<Option<(i64, i64)>> {
    Ok(c.batch_rows(crate::db::By::Key,
        "SELECT k.limit_units,k.revision,json_extract(a.details_json,'$.subscriptionId'),k.id FROM token_market_keys k JOIN users u ON u.id=k.buyer
        JOIN token_market_audit a ON a.subject=k.id AND a.action='share_daily_overflow'
        WHERE k.id IN (SELECT value FROM json_each(?1)) AND k.buyer=?2
        AND k.revoked_ms IS NULL AND k.paused=0 AND k.auth_version=u.auth_version
        AND u.status='active' AND u.email_verified_at IS NOT NULL AND k.limit_period='day'
        AND k.limit_units IS NOT NULL AND k.expires_ms IS NULL AND k.scope_json IS NULL
        AND (?3 IS NULL OR u.email_normalized=?3)",
        params![key, buyer, email],
        |r| Ok((r.get(0)?, r.get(1)?,r.get::<_,Option<String>>(2)?)),
     )?.into_iter().find_map(|(limit,rev,id)| (id.as_deref()==Some(sub)).then_some((limit,rev))))
}

fn configured_limit(
    c: &Connection,
    buyer: &str,
    sub: &str,
    key: Option<&str>,
) -> Result<Option<(i64, i64)>> {
    match key {
        Some(key) => live_limit(c, buyer, sub, key, None),
        None => Ok(None),
    }
}

/// None omits pay-as-you-go entirely. Zero offers it to a buyer who can enable it.
pub(crate) fn notice_limit(
    c: &Connection,
    buyer: &str,
    sub: &str,
    key: Option<&str>,
) -> Result<Option<i64>> {
    if !billing::buyer_open_tx(c, buyer)? {
        return Ok(None);
    }
    Ok(Some(
        configured_limit(c, buyer, sub, key)?.map_or(0, |(limit, _)| limit / USD),
    ))
}

pub(crate) fn view(
    c: &Connection,
    buyer: &str,
    sub: &str,
    key: Option<&str>,
    ts: i64,
) -> Result<Value> {
    let setting = configured_limit(c, buyer, sub, key)?;
    if setting.is_none() && !billing::buyer_open_tx(c, buyer)? {
        return Ok(Value::Null);
    }
    let empty = spend::admission_level_tx(c, buyer)?.0 == spend::BalanceLevel::Out;
    let Some((limit, revision)) = setting else {
        return Ok(json!({"revision":0,"outOfBalance":empty}));
    };
    let spent = spent_tx(c, sub, keys::Period::Day.window(ts).0, None)?;
    Ok(
        json!({"revision":revision,"limitUsd":limit/USD,"spentUnits":spent.to_string(),
        "outOfBalance":empty,"exhausted":spend::over_limit(spent,billing::MINIMUM,limit)}),
    )
}
