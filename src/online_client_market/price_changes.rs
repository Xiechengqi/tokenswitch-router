//! A Client's offer is independent of the listing and the already paid month.
use super::*;

// All projections and the debit use these aliases. NULL means end without a debit.
// In particular an unanswered increase must never fall back to the old price.
pub(crate) const PRICE_JOIN: &str = "LEFT JOIN online_client_price_changes pc
    ON c.product_kind='client_host' AND pc.lease_id=c.product_ref";
pub(crate) const NEXT_PRICE: &str = "CASE WHEN pc.effective_sequence<=c.current_period_sequence+1
    THEN CASE WHEN pc.price_minor<c.cycle_price_minor OR pc.agreed_at IS NOT NULL THEN pc.price_minor END
    ELSE c.cycle_price_minor END";

/// The Client can erase a workspace when its local grant expires. Never sell a
/// replacement month after losing that grant, even if a late top-up arrives.
pub(crate) fn can_renew_tx(c: &Connection, lease: &str, now: i64) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM online_client_leases r WHERE r.id=?1
        AND r.state='active' AND r.cutoff_at IS NULL AND r.released_at IS NULL AND r.grant_until>?2
        AND (r.reclaim_effective_at IS NULL OR r.reclaim_cancelled_at IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id))",
        params![lease, now],
        |r| r.get(0),
    )
    .market()
}

fn history(
    c: &Connection,
    lease: &str,
    kind: &str,
    version: &str,
    price: i64,
    sequence: i64,
    now: i64,
) -> Result<(), AppError> {
    seller::lease_event_tx(
        c,
        lease,
        &format!("{kind}:{version}:{price}:{sequence}"),
        kind,
        now,
    )
}

/// Called only after a successful debit, in the transaction creating the new period.
pub(crate) fn applied_tx(
    c: &Connection,
    lease: &str,
    contract: &str,
    price: i64,
    sequence: i64,
    now: i64,
) -> Result<(), AppError> {
    let version: Option<String> = c
        .query_row(
            "DELETE FROM online_client_price_changes
        WHERE lease_id=?1 AND effective_sequence<=?2 AND price_minor=?3 RETURNING version",
            params![lease, sequence, price],
            |r| r.get(0),
        )
        .optional()
        .market()?;
    if let Some(version) = version {
        c.execute(
            "UPDATE market_platform_contracts SET cycle_price_minor=?2 WHERE id=?1",
            params![contract, price],
        )
        .market()?;
        history(c, lease, "price_applied", &version, price, sequence, now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Proposal {
    lease_id: String,
    expected_version: Option<String>,
    effective_at: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Seen {
    version: String,
    price_minor: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    price_minor: i64,
    version: String,
    agreed_at: Option<i64>,
    effective_at: i64,
    effective_sequence: i64,
}

struct Terms {
    host: String,
    label: String,
    seller: String,
    buyer: String,
    current: i64,
    end: i64,
    deadline: i64,
    following: i64,
    sequence: i64,
    next: Option<i64>,
    pending: Option<Pending>,
    active: bool,
}

impl Terms {
    fn date(&self, price: i64, now: i64) -> (i64, i64) {
        if price > self.current && self.end - now < 7 * 86400 {
            (self.following, self.sequence + 2)
        } else {
            (self.end, self.sequence + 1)
        }
    }
}

fn terms_tx(c: &Connection, lease: &str) -> Result<Option<Terms>, AppError> {
    let row=c.query_row(&format!("SELECT r.installation_id,r.seller_id,r.buyer_id,c.cycle_price_minor,
        p.period_end,c.current_period_sequence,coalesce(nullif(c.renewal_anchor_day,0),cast(strftime('%d',c.paid_started_at) as integer)),
        {NEXT_PRICE},pc.price_minor,pc.version,pc.agreed_at,pc.effective_sequence,
        c.status='active' AND p.status='open',coalesce(r.host_label,r.alias)
        FROM online_client_leases r {LEASE_TERM_JOINS} {PRICE_JOIN}
        WHERE r.id=?1 AND r.state='active' AND r.cutoff_at IS NULL AND r.released_at IS NULL
        AND r.buyer_id!=r.seller_id AND c.provider_user_id=r.seller_id AND c.buyer_user_id=r.buyer_id
        AND c.billing_model='calendar_month' AND c.cycle_price_minor>0 AND c.paid_started_at IS NOT NULL
        AND c.status IN ('active','suspended') AND p.amount_units>0
        AND (r.reclaim_effective_at IS NULL OR r.reclaim_cancelled_at IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id)"),
        params![lease],|r| {
            let pending=if let Some(price_minor)=r.get(8)? {
                Some(Pending{price_minor,version:r.get(9)?,agreed_at:r.get(10)?,effective_sequence:r.get(11)?,effective_at:0})
            } else {None};
            Ok((Terms{host:r.get(0)?,label:r.get(13)?,seller:r.get(1)?,buyer:r.get(2)?,current:r.get(3)?,sequence:r.get(5)?,
                next:r.get(7)?,pending,active:r.get(12)?,end:0,deadline:0,following:0},r.get::<_,String>(4)?,r.get::<_,u32>(6)?))
        }).optional().market()?;
    let Some((mut t, end, anchor)) = row else {
        return Ok(None);
    };
    let end = chrono::DateTime::parse_from_rfc3339(&end)
        .map_err(|_| conflict("invalid paid month"))?
        .with_timezone(&Utc);
    t.end = end.timestamp();
    // Grants are whole seconds. A fractional final second still belongs to the tenant.
    t.deadline = t.end + i64::from(end.timestamp_subsec_nanos() != 0);
    t.following = crate::market_common::next_calendar_month_at(end, anchor)?.timestamp();
    if let Some(p) = &mut t.pending {
        p.effective_at = if p.effective_sequence > t.sequence + 1 {
            t.following
        } else {
            t.end
        };
    }
    Ok(Some(t))
}

fn changed() -> AppError {
    AppError::coded_conflict(
        "CLIENT_PRICE_CHANGED",
        "The price or date changed. Refresh and try again.",
        json!({}),
    )
}

fn active_tx(c: &Connection, lease: &str, now: i64) -> Result<Terms, AppError> {
    terms_tx(c, lease)?
        .filter(|t| t.active && t.end > now)
        .ok_or_else(|| {
            AppError::coded_conflict(
                "CLIENT_PRICE_UNAVAILABLE",
                "The first paid month must have started.",
                json!({}),
            )
        })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PriceView {
    pub(super) next_price_minor: Option<i64>,
    following_month_at: i64,
    price_change: Option<Pending>,
}

pub(crate) fn view_tx(c: &Connection, lease: &str) -> Result<Option<PriceView>, AppError> {
    Ok(terms_tx(c, lease)?.map(|t| PriceView {
        next_price_minor: t.next,
        following_month_at: t.following,
        price_change: t.pending,
    }))
}

pub(crate) fn attach_tx(c: &Connection, lease: &str, row: &mut Value) -> Result<(), AppError> {
    if let Some(v) = view_tx(c, lease)? {
        if v.next_price_minor.is_none() {
            row["nextChargeAt"] = Value::Null;
        }
        if let (Some(fields), Value::Object(prices)) = (row.as_object_mut(), json!(v)) {
            fields.extend(prices);
        }
    }
    Ok(())
}

pub(super) fn propose_tx(
    c: &Connection,
    host: &str,
    seller: &str,
    req: &Proposal,
    price: i64,
    now: i64,
) -> Result<(), AppError> {
    seller::validate_terms(price, None, 0)?;
    let lease = &req.lease_id;
    let t = active_tx(c, lease, now)?;
    if t.host != host || t.seller != seller {
        return Err(missing());
    }
    let (date, sequence) = t.date(price, now);
    if price == 0
        || price == t.current
        || req.expected_version.as_ref() != t.pending.as_ref().map(|x| &x.version)
        || date != req.effective_at
    {
        return Err(changed());
    }
    if let Some(old) = &t.pending {
        if old.price_minor == price {
            return Ok(());
        }
        if old.agreed_at.is_some() && price > old.price_minor {
            return Err(AppError::coded_conflict(
                "CLIENT_PRICE_AGREED",
                "An agreed price can only be lowered or withdrawn.",
                json!({}),
            ));
        }
    }
    let version = Uuid::new_v4().to_string();
    c.execute("INSERT INTO online_client_price_changes(lease_id,price_minor,proposed_at,effective_sequence,version)
        VALUES(?1,?2,?3,?4,?5) ON CONFLICT(lease_id) DO UPDATE SET price_minor=excluded.price_minor,
        proposed_at=excluded.proposed_at,effective_sequence=excluded.effective_sequence,version=excluded.version,agreed_at=NULL",
        params![lease,price,now,sequence,version]).market()?;
    let p = Pending {
        price_minor: price,
        version,
        agreed_at: None,
        effective_at: date,
        effective_sequence: sequence,
    };
    notify_tx(
        c,
        lease,
        &t,
        &p,
        if price > t.current {
            "increase"
        } else {
            "decrease"
        },
        now,
    )
}

fn check<'a>(t: &'a Terms, seen: &Seen) -> Result<&'a Pending, AppError> {
    t.pending
        .as_ref()
        .filter(|p| p.version == seen.version && p.price_minor == seen.price_minor)
        .ok_or_else(changed)
}

fn remove_tx(
    c: &Connection,
    lease: &str,
    t: &Terms,
    p: &Pending,
    now: i64,
) -> Result<(), AppError> {
    c.execute(
        "DELETE FROM online_client_price_changes WHERE lease_id=?1 AND version=?2",
        params![lease, p.version],
    )
    .market()?;
    notify_tx(c, lease, t, p, "withdraw", now)
}

fn withdraw_tx(
    c: &Connection,
    lease: &str,
    seller: &str,
    seen: &Seen,
    now: i64,
) -> Result<(), AppError> {
    let t = active_tx(c, lease, now)?;
    if t.seller != seller {
        return Err(missing());
    }
    let p = check(&t, seen)?;
    remove_tx(c, lease, &t, p, now)
}

pub(super) async fn withdraw(
    State(s): State<ServerState>,
    Path(lease): Path<String>,
    h: HeaderMap,
    Json(v): Json<Seen>,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    withdraw_tx(&tx, &lease, &a.user_id, &v, stamp())?;
    tx.commit().market()?;
    s.dashboard_cache.invalidate();
    Ok(Json(json!({"leaseId":lease})))
}

/// The wallet policy write and consent share one transaction. A stale toggle
/// without the displayed offer must not re-enable a newly increased price.
pub(crate) fn decision_tx(
    c: &Connection,
    id: &str,
    buyer: &str,
    enable: bool,
    seen: Option<&Seen>,
    now: i64,
) -> Result<(), AppError> {
    let lease: Option<String> = c
        .query_row(
            "SELECT c.product_ref FROM market_platform_contracts c
        JOIN online_client_price_changes pc ON pc.lease_id=c.product_ref
        WHERE c.id=?1 AND c.product_kind='client_host' AND c.buyer_user_id=?2",
            params![id, buyer],
            |r| r.get(0),
        )
        .optional()
        .market()?;
    let Some(lease) = lease else {
        return if seen.is_some() {
            Err(changed())
        } else {
            Ok(())
        };
    };
    let t = terms_tx(c, &lease)?.ok_or_else(changed)?;
    if t.buyer != buyer {
        return Err(missing());
    }
    let p = t.pending.as_ref().ok_or_else(changed)?;
    if enable || seen.is_some() {
        check(&t, seen.ok_or_else(changed)?)?;
    }
    if enable && (!t.active || now >= t.end) {
        return Err(changed());
    }
    if p.price_minor < t.current || enable == p.agreed_at.is_some() || now >= p.effective_at {
        return Ok(());
    }
    c.execute(
        "UPDATE online_client_price_changes SET agreed_at=?2 WHERE lease_id=?1",
        params![lease, enable.then_some(now)],
    )
    .market()?;
    let kind = if enable {
        "price_agreed"
    } else {
        "price_declined"
    };
    history(
        c,
        &lease,
        kind,
        &p.version,
        p.price_minor,
        p.effective_sequence,
        now,
    )?;
    let payload = json!({"leaseId":lease,"listingId":t.host,"role":"provider","clientLabel":t.label,
        "agreed":enable,"priceMinor":p.price_minor,"effectiveAt":p.effective_at});
    c.execute("INSERT INTO user_notification_events(id,scope,recipient_email,category,event_kind,object_kind,object_id,payload_json,created_at_ms)
        SELECT ?1,'user',coalesce(u.email_normalized,l.owner_email),'client','client_price_decision','client_lease',?2,?3,?4
        FROM online_client_listings l LEFT JOIN users u ON u.id=?5 WHERE l.installation_id=?6 AND l.seller_id=?5",
        params![Uuid::new_v4().to_string(),lease,payload.to_string(),now*1000,t.seller,t.host]).market()?;
    Ok(())
}

pub(crate) fn increase_tx(c: &Connection, lease: &str, now: i64) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_price_changes pc
        JOIN market_platform_contracts c ON c.product_ref=pc.lease_id AND c.product_kind='client_host'
        WHERE pc.lease_id=?1 AND pc.price_minor>c.cycle_price_minor AND pc.proposed_at<=?2)",
        params![lease,now],|r|r.get(0)).market()
}

pub(crate) fn finish_tx(c: &Connection, lease: &str, now: i64) -> Result<(), AppError> {
    if let Some((version,price,sequence))=c.query_row("DELETE FROM online_client_price_changes WHERE lease_id=?1 RETURNING version,price_minor,effective_sequence",
        params![lease],|r|Ok((r.get::<_,String>(0)?,r.get(1)?,r.get(2)?))).optional().market()? {
        history(c,lease,"price_expired",&version,price,sequence,now)?;
    }
    Ok(())
}

pub(super) fn reclaim_at_tx(c: &Connection, lease: &str, now: i64) -> Result<i64, AppError> {
    let t = active_tx(c, lease, now)?;
    if t.end - now <= 72 * 3600 {
        return Err(changed());
    }
    if let Some(p) = &t.pending {
        remove_tx(c, lease, &t, p, now)?;
    }
    Ok(t.deadline)
}

pub(crate) const INCREASE: &str = "client_price_increase";
pub(crate) const CHANGE: &str = "client_price_changed";

fn notify_tx(
    c: &Connection,
    lease: &str,
    t: &Terms,
    p: &Pending,
    action: &str,
    now: i64,
) -> Result<(), AppError> {
    let kind = match action {
        "increase" => "price_increased",
        "decrease" => "price_decreased",
        _ => "price_withdrawn",
    };
    history(
        c,
        lease,
        kind,
        &p.version,
        p.price_minor,
        p.effective_sequence,
        now,
    )?;
    let event = if action == "increase" {
        INCREASE
    } else {
        CHANGE
    };
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        &t.buyer,
        event,
        "client_lease",
        lease,
        &format!("{event}:{lease}:{}:{action}", p.version),
        json!({"leaseId":lease,"clientLabel":t.label,"action":action,"version":p.version,
            "oldPriceMinor":t.current,"priceMinor":p.price_minor,"effectiveAt":p.effective_at,
            "revised":t.pending.is_some() && action!="withdraw"}),
        &reconcile::iso(now)?,
    )
}

pub(crate) fn current_tx(
    c: &Connection,
    buyer: &str,
    p: &Value,
    now: i64,
) -> Result<bool, AppError> {
    let (Some(lease), Some(version)) = (p["leaseId"].as_str(), p["version"].as_str()) else {
        return Ok(false);
    };
    if p["notificationObjectId"] != lease || p["effectiveAt"].as_i64().is_none_or(|t| t <= now) {
        return Ok(false);
    }
    let Some(t) = terms_tx(c, lease)? else {
        return Ok(false);
    };
    if !t.active || t.buyer != buyer || p["oldPriceMinor"] != t.current {
        return Ok(false);
    }
    if p["action"] == "withdraw" {
        return c
            .query_row(
                "SELECT coalesce((SELECT event_key FROM online_client_events
            WHERE lease_id=?1 AND kind LIKE 'price_%' ORDER BY id DESC LIMIT 1) LIKE ?2,0)",
                params![lease, format!("price_withdrawn:{version}:%")],
                |r| r.get(0),
            )
            .market();
    }
    Ok(t.pending.is_some_and(|x| {
        x.version == version
            && x.agreed_at.is_none()
            && p["priceMinor"] == x.price_minor
            && p["effectiveAt"] == x.effective_at
    }))
}

pub(crate) fn funding_version_tx(c: &Connection, id: &str) -> Result<Option<String>, AppError> {
    c.query_row(
        &format!(
            "SELECT pc.version FROM market_platform_contracts c {PRICE_JOIN}
        WHERE c.id=?1 AND pc.effective_sequence<=c.current_period_sequence+1"
        ),
        params![id],
        |r| r.get(0),
    )
    .optional()
    .market()
}
