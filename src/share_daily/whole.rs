//! A whole Share rented to one buyer for 30 days, without a daily cap.
//!
//! The provider's own limits are the only ones, so running into them is not
//! an outage. Everyone else on the same upstream account waits meanwhile. The
//! seller can still use it: the Client reports how much, the buyer sees it,
//! and more than a few dollars a day entitles the buyer to leave.
use super::*;
use serde::Deserialize;

/// A Client that lists this reports what else runs on a rented account.
pub(crate) const CAPABILITY: &str = "wholeShareV1";
/// Dollars a day a whole Share is stored as. At this size a rate of one
/// thousandth is one cent a day, so every rule about money applies unchanged.
pub(super) const NOMINAL_USD: i64 = 10;

/// Enough for the seller to find out what is wrong, not enough to work with.
const ALLOWANCE_PICOS: i128 = 5_000_000_000_000;
const WARN_PICOS: i128 = 4_000_000_000_000;
/// Thousandths of the provider's window that may stay unexplained: prices and
/// the provider's own weights never match exactly.
const GAP_MILLI: i64 = 50;
/// Below this the provider's rounded percentage gives no usable price.
const SOUND_MILLI: i64 = 300;
/// Providers round, and some stop a little early.
const FULL_MILLI: i64 = 980;
/// How far back a seller's record goes.
const RECORD_MS: i64 = 90 * DAY_MS;

/// Every Share on the same upstream account, this one included.
const ACCOUNT: &str = "SELECT share_id AS requested,share_id FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))
    UNION ALL SELECT a.share_id,b.share_id FROM shares a JOIN shares b USING(capacity_pool_id)
    WHERE a.share_id IN (SELECT value FROM json_each(?1)) AND a.capacity_pool_id!=''
      AND a.share_id!=b.share_id";

/// The account is, or is about to be, someone else's alone. Exclude the
/// current offer even when it already has a tenant.
fn rented(c: &Connection, share: &str, offer: &str) -> Result<bool> {
    let occupied = c.batch_rows(By::Share, &format!(
        "WITH account AS ({ACCOUNT})
         SELECT o.id,a.requested FROM account a CROSS JOIN share_daily_offers o INDEXED BY uq_share_daily_offer_share USING(share_id)
           WHERE o.whole=1 AND o.status!='closed'
         UNION ALL SELECT s.offer_id,a.requested FROM account a CROSS JOIN share_daily_subscriptions s INDEXED BY share_daily_live_whole USING(share_id)
           WHERE s.whole=1 AND s.status!='ended'"),
        params![share], |r| r.get::<_,String>(0))?;
    Ok(occupied.iter().any(|id| id != offer))
}

/// Every Share `rented` starts from: listed or rented as a whole.
pub(super) const OCCUPIED: &str = "
    SELECT share_id FROM share_daily_offers WHERE whole=1 AND status!='closed'
    UNION SELECT share_id FROM share_daily_subscriptions WHERE whole=1 AND status!='ended'";

/// Why this Share cannot be sold next to what already runs on its account.
pub(super) fn conflict(
    c: &Connection,
    share: &str,
    offer: Option<&str>,
    whole: bool,
) -> Result<Option<&'static str>> {
    if rented(c, share, offer.unwrap_or_default())? {
        return Ok(Some("account_rented"));
    }
    if !whole {
        return Ok(None);
    }
    let busy = !c.batch_rows(By::Share,
        &format!(
            "WITH account AS ({ACCOUNT})
             SELECT DISTINCT 1,a.requested FROM account a WHERE EXISTS(SELECT 1 FROM share_daily_offers WHERE whole=0 AND status!='closed' AND share_id=a.share_id)
                 OR EXISTS(SELECT 1 FROM share_daily_subscriptions WHERE whole=0 AND status!='ended' AND share_id=a.share_id)
                 OR EXISTS(SELECT 1 FROM share_market_listings WHERE status='active' AND deleted_at IS NULL AND share_id=a.share_id)
                 OR EXISTS(SELECT 1 FROM share_market_subscriptions WHERE status NOT IN ('released','grant_failed')
                    AND share_id=a.share_id)
                 OR EXISTS(SELECT 1 FROM shares s WHERE s.share_id=a.share_id AND
                    CASE WHEN s.user_grants_json IS NULL OR trim(s.user_grants_json)='' THEN 0
                         WHEN NOT json_valid(s.user_grants_json) THEN 1
                         WHEN json_type(s.user_grants_json)!='object' THEN 1
                         ELSE EXISTS(SELECT 1 FROM json_each(s.user_grants_json) g
                             WHERE CASE WHEN g.type='object' THEN
                                 json_extract(g.value,'$.role')='token_market' AND json_extract(g.value,'$.active')
                                 ELSE 1 END)
                    END)"
        ),
        params![share], |_| Ok(()),
    )?.is_empty();
    Ok(busy.then_some("account_in_use"))
}

/// The account belongs to one renter, or is listed for one. Daily quota, in
/// contrast, may be sold next to the Token Market.
pub(crate) fn occupies(c: &Connection, share: &str) -> Result<bool> {
    rented(c, share, "")
}

/// For Share `s` and caller email `?2`. Keep single checks and gateway queues
/// on the same policy, including other Shares on the rented account.
pub(crate) const REFUSED_SQL: &str = "EXISTS(
    SELECT 1 FROM share_daily_subscriptions r JOIN shares rented ON rented.share_id=r.share_id
    WHERE r.whole=1 AND r.status='active'
      AND (r.share_id=s.share_id OR (s.capacity_pool_id!='' AND rented.capacity_pool_id=s.capacity_pool_id))
      AND NOT (r.share_id=s.share_id AND r.buyer_email=lower(?2))
      AND lower(COALESCE(s.owner_email,''))!=lower(?2))";

pub(crate) fn refused_tx(c: &Connection, share: &str, email: &str) -> Result<bool> {
    exists(
        c,
        &format!("SELECT EXISTS(SELECT 1 FROM shares s WHERE s.share_id=?1 AND {REFUSED_SQL})"),
        params![share, email],
    )
}

/// Published in the error table: every surface uses the same code.
pub(crate) const RENTED: &str = "share_rented_whole";

pub(crate) fn refused_error() -> AppError {
    AppError::coded_forbidden(
        RENTED,
        "This Share's account is rented out as a whole; your access returns when the rental ends",
        json!({}),
    )
}

/// One of the provider's own windows, as the account shows it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Window {
    /// `five_hour`, `seven_day` or `30_day`.
    pub name: String,
    pub used_milli: i64,
    pub resets_at_ms: Option<i64>,
}

/// Signed totals of one UTC day: everything on the account that was not the
/// renter's, and the renter's own. Tests of the connection are in neither.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SelfUse {
    pub share_id: String,
    pub entitlement_id: String,
    pub day: i64,
    pub self_picos: String,
    pub self_requests: i64,
    pub renter_picos: String,
    pub renter_requests: i64,
    #[serde(default)]
    pub windows: Vec<Window>,
}

pub(crate) fn self_use_tx(c: &Connection, installation: &str, report: &SelfUse) -> Result<Value> {
    self_use(c, installation, report, now())
}

pub(super) fn self_use(
    c: &Connection,
    installation: &str,
    report: &SelfUse,
    ts: i64,
) -> Result<Value> {
    let answer = |counted: Option<i128>| {
        json!({"entitlementId": report.entitlement_id, "day": report.day, "ok": counted.is_some(),
            "countedPicos": counted.map(|picos| picos.to_string()), "allowancePicos": ALLOWANCE_PICOS.to_string()})
    };
    let picos = |text: &str| {
        crate::share_value_pricing::unsigned_decimal(text)
            .ok()
            .and_then(|value| i128::try_from(value).ok())
    };
    let (Some(own), Some(renter)) = (picos(&report.self_picos), picos(&report.renter_picos)) else {
        return Ok(answer(None));
    };
    let sane = (day_of(ts) - 1..=day_of(ts)).contains(&report.day)
        && report.self_requests >= 0
        && report.renter_requests >= 0
        && report.windows.len() <= 4
        && report
            .windows
            .iter()
            .all(|window| window.name.len() <= 32 && (0..=1000).contains(&window.used_milli));
    let found: Option<String> = c
        .query_row(
            "SELECT id FROM share_daily_subscriptions WHERE entitlement_id=?1 AND share_id=?2 AND installation_id=?3
             AND whole=1 AND status IN ('active','closing')",
            params![report.entitlement_id, report.share_id, installation],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = found.filter(|_| sane) else {
        return Ok(answer(None));
    };
    let s = sub(c, &id)?;
    let known: Option<(String, String, Option<i64>, i64)> = c
        .query_row(
            "SELECT seen_picos,counted_picos,warned_ms,received_ms FROM share_daily_self_use WHERE subscription_id=?1 AND day=?2",
            params![s.id, report.day],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (seen, counted, warned, since) = match &known {
        Some((seen, counted, warned, since)) => (
            picos(seen).unwrap_or(0),
            picos(counted).unwrap_or(0),
            *warned,
            *since,
        ),
        None => (0, 0, None, s.created.max(report.day * DAY_MS)),
    };
    // What the seller tried while nothing worked was meant to repair it. A
    // short drop since the last report excuses nothing.
    let down = down_ms(&outage::spans(c, &s.share, since)?, since, ts);
    let repairing = down > 0 && down * 2 >= ts - since;
    let fresh = (own - seen).max(0);
    let total = counted + if repairing { 0 } else { fresh };
    let warn = warned.is_none() && total >= WARN_PICOS;
    c.execute(
        "INSERT INTO share_daily_self_use(subscription_id,day,seen_picos,counted_picos,requests,renter_picos,renter_requests,
            windows_json,warned_ms,received_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(subscription_id,day) DO UPDATE SET seen_picos=excluded.seen_picos,counted_picos=excluded.counted_picos,
            requests=excluded.requests,renter_picos=excluded.renter_picos,renter_requests=excluded.renter_requests,
            windows_json=excluded.windows_json,warned_ms=excluded.warned_ms,received_ms=excluded.received_ms",
        params![
            s.id,
            report.day,
            own.max(seen).to_string(),
            total.to_string(),
            report.self_requests,
            renter.to_string(),
            report.renter_requests,
            json!(report.windows).to_string(),
            if warn { Some(ts) } else { warned },
            ts
        ],
    )?;
    if total > ALLOWANCE_PICOS {
        breach_found(c, &s, report.day, None, ts)?;
    } else if warn {
        notify(
            c,
            "provider",
            &s.seller,
            "share_daily_self_use",
            &s,
            &report.day.to_string(),
            json!({"day": report.day, "usedPicos": total.to_string()}),
            ts,
        )?;
    }
    Ok(answer(Some(total)))
}

/// One record per day and source. `gap` is only known from the provider's
/// percentage, and then the record waits for an administrator.
fn breach_found(c: &Connection, s: &Sub, day: i64, gap: Option<i64>, ts: i64) -> Result<()> {
    let new = id("sdp");
    let added = c.execute(
        "INSERT INTO share_daily_private_use(id,subscription_id,share_id,provider_user_id,day,source,gap_milli,status,created_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(subscription_id,day,source) DO NOTHING",
        params![
            new,
            s.id,
            s.share,
            s.seller,
            day,
            if gap.is_some() { "official" } else { "metered" },
            gap,
            if gap.is_some() { "suspected" } else { "confirmed" },
            ts
        ],
    )?;
    if added == 0 {
        return Ok(());
    }
    event(
        c,
        &s.id,
        ROUTER,
        "private_use",
        json!({"recordId": new, "day": day, "gapMilli": gap}),
        ts,
    )?;
    if let Some(gap) = gap {
        return signal(c, &new, s, gap, ts, false);
    }
    tell_seller(c, s, &new, day, ts)
}

fn tell_seller(c: &Connection, s: &Sub, record: &str, day: i64, ts: i64) -> Result<()> {
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_private_use",
        s,
        record,
        json!({"day": day}),
        ts,
    )
}

fn signal(c: &Connection, record: &str, s: &Sub, gap: i64, ts: i64, over: bool) -> Result<()> {
    crate::market_notifications::owner_signal_tx(
        c,
        "share_daily_private_use",
        "share_daily",
        record,
        json!({"shareId": s.share, "subscriptionId": s.id, "percent": gap / 10}),
        &time(ts)?,
        over,
    )
}

/// Compares how far the provider's percentage has moved since the rental, or
/// the window, began with what the metered requests explain.
pub(super) fn reconcile(
    c: &Connection,
    share: &str,
    used: i64,
    metered: i128,
    ts: i64,
) -> Result<()> {
    let rental: Option<String> = c
        .query_row(
            "SELECT id FROM share_daily_subscriptions WHERE share_id=?1 AND whole=1 AND status='active'",
            params![share],
            |r| r.get(0),
        )
        .optional()?;
    type Reading = (Option<String>, String, i64, String, i64, String);
    let last: Option<Reading> = c
        .query_row(
            "SELECT subscription_id,best_picos,from_milli,from_picos,used_milli,metered_picos FROM share_daily_readings
             WHERE share_id=?1",
            params![share],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let number = |text: &str| text.parse::<i128>().unwrap_or(0);
    let mut best = last.as_ref().map_or(0, |last| number(&last.1));
    if used >= SOUND_MILLI {
        best = best.max(metered / i128::from(used));
    }
    let same = rental.is_some() && last.as_ref().is_some_and(|last| last.0 == rental);
    let (mut from_milli, mut from_picos) = match &last {
        Some(last) if same && used >= last.4 && metered >= number(&last.5) => {
            (last.2, number(&last.3))
        }
        // The window started over.
        Some(_) if same => (0, 0),
        _ => (used, metered),
    };
    if let Some(rental) = &rental
        && best > 0
    {
        let explained = i64::try_from((metered - from_picos).max(0) / best).unwrap_or(i64::MAX);
        let gap = (used - from_milli).saturating_sub(explained);
        if gap > GAP_MILLI {
            breach_found(c, &sub(c, rental)?, day_of(ts), Some(gap), ts)?;
            (from_milli, from_picos) = (used, metered);
        }
    }
    c.execute(
        "INSERT INTO share_daily_readings(share_id,subscription_id,best_picos,from_milli,from_picos,used_milli,metered_picos,
            observed_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(share_id) DO UPDATE SET subscription_id=excluded.subscription_id,best_picos=excluded.best_picos,
            from_milli=excluded.from_milli,from_picos=excluded.from_picos,used_milli=excluded.used_milli,
            metered_picos=excluded.metered_picos,observed_ms=excluded.observed_ms",
        params![
            share,
            rental,
            best.to_string(),
            from_milli,
            from_picos.to_string(),
            used,
            metered.to_string(),
            ts
        ],
    )?;
    Ok(())
}

/// An administrator has compared the figures and heard the seller.
pub(super) fn decide(
    c: &Connection,
    admin: &str,
    record: &str,
    confirm: bool,
    note: &str,
    ts: i64,
) -> Result<()> {
    let note = note.trim();
    if note.chars().count() > 500 {
        return Err(invalid(
            "DAILY_NOTE_INVALID",
            "The note is too long",
            json!({"maxLength": 500}),
        ));
    }
    let (subscription, day, status, gap): (String, i64, String, Option<i64>) = c
        .query_row(
            "SELECT subscription_id,day,status,gap_milli FROM share_daily_private_use WHERE id=?1",
            params![record],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| missing("record"))?;
    let to = if confirm { "confirmed" } else { "dismissed" };
    if status == to {
        return Ok(());
    }
    c.execute(
        "UPDATE share_daily_private_use SET status=?2,note=?3,decided_by=?4,decided_ms=?5 WHERE id=?1",
        params![record, to, note, admin, ts],
    )?;
    event(
        c,
        &subscription,
        admin,
        "private_use_decided",
        json!({"recordId": record, "status": to, "note": note}),
        ts,
    )?;
    let s = sub(c, &subscription)?;
    if gap.is_some() {
        signal(c, record, &s, gap.unwrap_or(0), ts, true)?;
    }
    if confirm {
        tell_seller(c, &s, record, day, ts)?;
    }
    Ok(())
}

/// The provider's limit is used up. That is what the renter paid for, not an
/// outage. Probes fail as well then, so the windows tell the two apart.
pub(super) fn limit_reached(c: &Connection, share: &str, reason: &str, ts: i64) -> Result<bool> {
    if !matches!(reason, "quota_blocked" | "model_unavailable") {
        return Ok(false);
    }
    let windows: Option<Option<String>> = c
        .query_row(
            "SELECT (SELECT windows_json FROM share_daily_self_use u WHERE u.subscription_id=s.id AND u.received_ms>?2
                ORDER BY u.day DESC LIMIT 1)
             FROM share_daily_subscriptions s WHERE s.share_id=?1 AND s.whole=1 AND s.status='active'",
            params![share, ts - 20 * MINUTE_MS],
            |r| r.get(0),
        )
        .optional()?;
    let Some(windows) = windows else {
        return Ok(false);
    };
    let full = windows
        .and_then(|raw| serde_json::from_str::<Vec<Window>>(&raw).ok())
        .is_some_and(|windows| {
            windows.iter().any(|window| {
                window.used_milli >= FULL_MILLI && window.resets_at_ms.is_none_or(|at| at > ts)
            })
        });
    if full || reason != "quota_blocked" {
        return Ok(full);
    }
    // Only a Client-reported block can stand in for a full official window.
    let credits_used_up = crate::share_market::daily::share_tx(c, share)?
        .is_some_and(|s| limits::view(&s, ts).credits_used_up);
    Ok(!credits_used_up)
}

/// Private use remains an immediate exit, as does a smaller whole-account plan.
pub(super) fn breach(
    c: &Connection,
    s: &Sub,
    state: &content::State,
) -> Result<Option<&'static str>> {
    if s.whole
        && c.batch_scalar(crate::db::By::Subscription,
            "SELECT EXISTS(SELECT 1 FROM share_daily_private_use WHERE subscription_id=?1 AND status='confirmed'
             AND day>=coalesce((SELECT period_first_day FROM share_daily_subscriptions WHERE id=?1),0))",
            params![s.id],
        )?
    {
        return Ok(Some("private_use"));
    }
    Ok(state.breach(s.whole))
}

/// Days in the last three months on which this seller used what they had
/// rented out. Everyone sees it before buying.
pub(super) fn record(c: &Connection, seller: &str, ts: i64) -> Result<i64> {
    Ok(c.batch_scalar(
        crate::db::By::Seller,
        "SELECT COUNT(DISTINCT subscription_id||':'||day) FROM share_daily_private_use
         WHERE provider_user_id=?1 AND status='confirmed' AND created_ms>?2",
        params![seller, ts - RECORD_MS],
    )?)
}

/// Both sides see the same figures.
pub(super) fn view(c: &Connection, s: &Sub, ts: i64) -> Result<Value> {
    let today: Option<Value> = c
        .batch_row(crate::db::By::Subscription,
            "SELECT counted_picos,requests,renter_picos,renter_requests,windows_json,received_ms,subscription_id FROM share_daily_self_use
             WHERE subscription_id IN (SELECT value FROM json_each(?1)) AND day=?2",
            params![s.id, day_of(ts)],
            |r| {
                Ok(json!({"selfPicos": r.get::<_, String>(0)?, "selfRequests": r.get::<_, i64>(1)?,
                    "renterPicos": r.get::<_, String>(2)?, "renterRequests": r.get::<_, i64>(3)?,
                    "windows": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or_default(),
                    "receivedMs": r.get::<_, i64>(5)?}))
            },
        )
        .optional()?;
    let mut violations = c.batch_rows(crate::db::By::Subscription,
        "SELECT day,source,gap_milli,subscription_id FROM share_daily_private_use WHERE subscription_id IN (SELECT value FROM json_each(?1)) AND status='confirmed' ORDER BY day DESC",
        params![s.id],
        |r| {
            Ok(
                json!({"day": r.get::<_, i64>(0)?, "source": r.get::<_, String>(1)?, "gapMilli": r.get::<_, Option<i64>>(2)?}),
            )
        },
    )?;
    violations.truncate(30);
    Ok(
        json!({"today": today, "allowancePicos": ALLOWANCE_PICOS.to_string(), "violations": violations}),
    )
}

pub(super) fn days(c: &Connection, s: &Sub, seller: bool) -> Result<Vec<Value>> {
    rows(
        c,
        "SELECT day,renter_picos,counted_picos,renter_requests FROM share_daily_self_use WHERE subscription_id=?1 ORDER BY day DESC LIMIT 120",
        params![s.id],
        |r| {
            Ok(
                json!({"day": r.get::<_, i64>(0)?, "usedPicos": r.get::<_, String>(1)?, "selfPicos": r.get::<_, String>(2)?,
                "final": false, "hasRequests": !seller && r.get::<_, i64>(3)? > 0}),
            )
        },
    )
}

/// Open suspicions first, then what was decided lately.
pub(super) fn admin(c: &Connection) -> Result<Vec<Value>> {
    rows(
        c,
        "SELECT p.id,p.subscription_id,p.share_id,p.day,p.source,p.gap_milli,p.status,p.note,p.created_ms,p.decided_ms,
            s.buyer_email,o.provider_email,(SELECT subdomain FROM shares WHERE share_id=p.share_id),
            (SELECT counted_picos FROM share_daily_self_use u WHERE u.subscription_id=p.subscription_id AND u.day=p.day)
         FROM share_daily_private_use p JOIN share_daily_subscriptions s ON s.id=p.subscription_id
         JOIN share_daily_offers o ON o.id=s.offer_id
         ORDER BY p.status!='suspected',p.created_ms DESC LIMIT 100",
        [],
        |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "subscriptionId": r.get::<_, String>(1)?, "shareId": r.get::<_, String>(2)?,
                "day": r.get::<_, i64>(3)?, "source": r.get::<_, String>(4)?, "gapMilli": r.get::<_, Option<i64>>(5)?,
                "status": r.get::<_, String>(6)?, "note": r.get::<_, Option<String>>(7)?, "createdMs": r.get::<_, i64>(8)?,
                "decidedMs": r.get::<_, Option<i64>>(9)?, "buyerEmail": r.get::<_, String>(10)?,
                "sellerEmail": r.get::<_, String>(11)?, "shareName": r.get::<_, Option<String>>(12)?,
                "selfPicos": r.get::<_, Option<String>>(13)?}))
        },
    )
}
