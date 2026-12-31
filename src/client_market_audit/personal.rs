//! Buyer-scoped read projection. Shared lifecycle/money, explicit public fields;
//! never return the Owner audit envelope or infer history from a live Host.
use super::*;
use crate::models::AuthSession;
use crate::online_client_market::{ai_reach, changes, expiry, outage, price_changes};
use axum::body::Body;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;

pub(super) fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/client-market/me/rentals", get(list))
        .route("/v1/client-market/me/rentals/:id", get(get_detail))
}

// Also covers extractor/auth/cursor/not-found errors, not just successful reads.
pub(crate) async fn private_response(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    response
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersonalQuery {
    view: Option<String>,
    page: Option<u32>,
    /// A focus is resolved inside this buyer's scope, including an older page.
    focus: Option<String>,
}

async fn session(state: &ServerState, headers: &HeaderMap) -> Result<AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("authenticated session required".into()))
}

async fn list(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<PersonalQuery>,
) -> Result<Json<Value>, AppError> {
    let actor = session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction()
        .map_err(db_error("begin personal rental read"))?;
    let value = list_tx(&tx, &actor.user_id, &q)?;
    tx.commit()
        .map_err(db_error("finish personal rental read"))?;
    Ok(Json(value))
}

fn list_tx(conn: &Connection, buyer: &str, q: &PersonalQuery) -> Result<Value, AppError> {
    let view = q.view.as_deref().unwrap_or("current");
    if !matches!(view, "current" | "history")
        || q.page == Some(0)
        || q.focus
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > 200)
    {
        return Err(AppError::BadRequest("invalid personal rental query".into()));
    }
    let facts = facts(ReadScope::Buyer);
    let predicate = "rental_group=?2";
    let priority = if view == "current" {
        "(attention!='none')"
    } else {
        "(0+0)"
    };
    let total: i64 = conn
        .query_row(
            &format!("{facts}SELECT COUNT(*) FROM records WHERE {predicate}"),
            params![buyer, view],
            |r| r.get(0),
        )
        .map_err(db_error("count personal rentals"))?;
    let pages = (total / LIST_PAGE_SIZE + i64::from(total % LIST_PAGE_SIZE != 0)).max(1);
    let mut page = i64::from(q.page.unwrap_or(1)).min(pages);
    let mut focused_id = None;
    if let Some(focus) = q.focus.as_deref() {
        // Resolve immutable record ID OR the existing installation deep-link ID.
        let selected: Option<(String, String, i64)> = conn.query_row(
            &format!("{facts}SELECT id,created_at,{priority} FROM records WHERE {predicate} AND (id=?3 OR installation_id=?3)"),
            params![buyer, view, focus], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()
            .map_err(db_error("resolve personal rental focus"))?;
        if let Some((id, at, rank)) = selected {
            let before: i64 = conn.query_row(&format!("{facts}SELECT COUNT(*) FROM records WHERE {predicate}
                AND ({priority}>?3 OR ({priority}=?3 AND (created_at>?4 OR (created_at=?4 AND id>?5))))"),
                params![buyer, view, rank, at, id], |r| r.get(0)).map_err(db_error("locate personal rental page"))?;
            page = before / LIST_PAGE_SIZE + 1;
            focused_id = Some(id);
        }
    }
    let access = workspace_access();
    let mut statement = conn
        .prepare(&format!(
            "{facts}SELECT {COLUMNS},provider_user_id,{access},{IDLE_DAYS} FROM records WHERE {predicate}
        ORDER BY {priority} DESC,created_at DESC,id DESC LIMIT ?3 OFFSET ?4"
        ))
        .map_err(db_error("prepare personal rentals"))?;
    let (mut rows, providers): (Vec<Value>, Vec<Option<String>>) = statement
        .query_map(
            params![buyer, view, LIST_PAGE_SIZE, (page - 1) * LIST_PAGE_SIZE],
            record_with_provider,
        )
        .map_err(db_error("query personal rentals"))?
        .collect::<crate::db::Result<Vec<_>>>()
        .map_err(db_error("read personal rentals"))?
        .into_iter()
        .unzip();
    attach_money(conn, &mut rows)?;
    let violations = crate::request_moderation::store::violations_30d_or_empty(
        conn,
        providers.iter().flatten().map(String::as_str),
        "client-buyer-rentals",
    );
    let items = rows
        .iter()
        .zip(&providers)
        .map(|(row, provider)| {
            let mut record = buyer_record(row)?;
            attach_violations(&mut record, provider.as_deref(), &violations);
            Ok(record)
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    let mut result = json!({"items":items,"view":view,"total":total,"page":page,"pageSize":LIST_PAGE_SIZE,
        "totalPages":pages,"focusedId":focused_id,"serverNow":Utc::now().to_rfc3339()});
    // Reconcile the live workspace cards against all ongoing contracts, even
    // when a workspace is missing. No ledger or provider data in this index.
    if view == "history" {
        let index = conn
            .prepare(&format!(
                "{facts}SELECT id,installation_id,client_subdomain,rental_status,attention
                 FROM records WHERE rental_group='current' ORDER BY created_at DESC,id DESC"
            ))
            .and_then(|mut stmt| {
                stmt.query_map(params![buyer], |row| {
                    Ok(json!({
                        "id": row.get::<_, String>(0)?,
                        "installationId": row.get::<_, Option<String>>(1)?,
                        "clientSubdomain": row.get::<_, Option<String>>(2)?,
                        "status": row.get::<_, String>(3)?,
                        "attention": row.get::<_, String>(4)?,
                    }))
                })?
                .collect::<crate::db::Result<Vec<_>>>()
            })
            .map_err(db_error("index current buyer rentals"))?;
        result["currentIndex"] = json!(index);
    }
    Ok(result)
}

const IDLE_DAYS: &str =
    "(SELECT r.idle_days FROM online_client_leases r JOIN client_market_terminations t
    ON t.installation_id=r.id WHERE r.id=records.installation_id AND t.reason='idle')";

fn workspace_access() -> String {
    use crate::store::client_web_sessions::WORKSPACE_ACCESS;
    format!(
        "EXISTS(SELECT 1 FROM online_client_leases r
        JOIN online_client_listings l USING(installation_id)
        JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id
        WHERE r.id=records.installation_id AND r.buyer_id=?1 AND {WORKSPACE_ACCESS})"
    )
}

/// The shared record row plus the provider account it belongs to. The account
/// id only keys the public violation label and is never serialized.
fn record_with_provider(r: &crate::db::Row<'_>) -> crate::db::Result<(Value, Option<String>)> {
    let mut record = record_row(r)?;
    record["canOpen"] = json!(r.get::<_, bool>(33)?);
    record["idleDays"] = json!(r.get::<_, Option<i64>>(34)?);
    Ok((record, r.get::<_, Option<String>>(32)?))
}

/// Public label: the provider's blocked requests in the last 30 days, omitted
/// at 0 or when the count read failed.
fn attach_violations(
    record: &mut Value,
    provider: Option<&str>,
    violations: &std::collections::HashMap<String, i64>,
) {
    if let Some(count) = provider.and_then(|id| violations.get(id)) {
        record["violations30d"] = json!(count);
    }
}

/// An allow-list, not removal of a few known secrets from an evolving admin DTO.
fn fields(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| ((*key).to_string(), value[*key].clone()))
            .collect(),
    )
}
fn buyer_record(value: &Value) -> Result<Value, AppError> {
    let mut record = fields(
        value,
        &[
            "id",
            "canOpen",
            "idleDays",
            "installationId",
            "providerEmail",
            "clientSubdomain",
            "countryCode",
            "provenance",
            "createdAt",
            "activatedAt",
            "endedAt",
            "cleanupConfirmedAt",
            "contractId",
            "status",
            "cleanupStatus",
            "attention",
            "terminationId",
            "pricingModel",
            "cyclePriceMinor",
            "dailyRateMinor",
            "offerRevision",
            "trialSecondsRemaining",
            "renewalPolicy",
            "group",
            "periodEnd",
            "expiresAt",
            "freeDurationDays",
            "contractStatus",
        ],
    );
    record["money"] = if value["money"].is_null() {
        Value::Null
    } else {
        let mut money = fields(
            &value["money"],
            &[
                "chargedUnits",
                "returnedUnits",
                "unfulfilledUnits",
                "serviceUnits",
                "compensationUnits",
                "refundedUnits",
            ],
        );
        let amount = |key: &str| -> Result<i64, AppError> {
            money[key]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .ok_or_else(|| AppError::Internal("invalid personal rental amount".into()))
        };
        let net = amount("chargedUnits")?
            .checked_sub(amount("returnedUnits")?)
            .and_then(|n| n.checked_sub(amount("refundedUnits").ok()?))
            .filter(|n| *n >= 0)
            .ok_or_else(|| AppError::Internal("inconsistent personal rental amounts".into()))?;
        money["netUnits"] = json!(net.to_string());
        money
    };
    Ok(record)
}

async fn get_detail(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<detail::DetailQuery>,
) -> Result<Json<Value>, AppError> {
    let actor = session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction()
        .map_err(db_error("begin personal rental detail"))?;
    let mut value = detail_tx(&tx, &actor, &id, &q)?;
    if value["rental"].is_object() {
        if let Some(alias) = value["record"]["clientSubdomain"].as_str() {
            value["rental"]["clientUrl"] = json!(state.config.tunnel_url(alias));
        }
    }
    tx.commit()
        .map_err(db_error("finish personal rental detail"))?;
    Ok(Json(value))
}

pub(super) fn detail_tx(
    conn: &Connection,
    actor: &AuthSession,
    id: &str,
    q: &detail::DetailQuery,
) -> Result<Value, AppError> {
    if id.is_empty()
        || id.len() > 200
        || q.period_cursor.is_some_and(|n| n <= 0)
        || q.event_cursor
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > 200)
    {
        return Err(AppError::BadRequest(
            "invalid personal rental detail query".into(),
        ));
    }
    let facts = facts(ReadScope::Buyer);
    let access = workspace_access();
    let (record, provider) = conn
        .query_row(
            &format!("{facts}SELECT {COLUMNS},provider_user_id,{access},{IDLE_DAYS} FROM records WHERE id=?2"),
            params![actor.user_id, id],
            record_with_provider,
        )
        .optional()
        .map_err(db_error("read personal rental detail"))?
        .ok_or_else(|| AppError::NotFound("rental record not found".into()))?;
    // Ownership has been proven before reading any money, periods, or events.
    let mut detail = detail::record_detail_tx(conn, record, q)?;
    let mut record = buyer_record(&detail["record"])?;
    if let Some(termination) = record["terminationId"].as_str()
        && let Some(reclaim) = crate::client_market_termination::reclaim_view_tx(
            conn,
            termination,
            &Utc::now().to_rfc3339(),
        )?
    {
        // The tenant was already sent the seller's explanation.
        detail["settlement"]["claim"] = json!(
            conn.query_row(
                "SELECT claim FROM client_market_terminations WHERE id=?1",
                params![termination],
                |r| r.get::<_, String>(0),
            )
            .map_err(db_error("read the seller's reclaim note"))?
        );
        detail["settlement"]["reclaimCompensation"] = json!(reclaim);
    }
    let violations = crate::request_moderation::store::violations_30d_or_empty(
        conn,
        provider.as_deref(),
        "client-buyer-rental-detail",
    );
    attach_violations(&mut record, provider.as_deref(), &violations);
    let ending_at = expiry::ending_at();
    let price_join = price_changes::PRICE_JOIN;
    use crate::online_client_market::{SUSPENSION_SINCE, read_suspension_end};
    use crate::store::client_web_sessions::LEASE_ACCESS;
    let rental = if record["group"] == "current" {
        conn.query_row(
            &format!("SELECT r.id,c.id,c.paid_started_at IS NOT NULL,EXISTS(SELECT 1 FROM market_service_disputes d WHERE d.contract_id=c.id AND d.status='open'),
                    r.created_at+600,r.grant_until,h.status,
                    {LEASE_ACCESS} AND r.management_version=2 AND coalesce(l.exclusive_management,0) AND coalesce(i.upgrade_capable,1),
                    r.management_version=1,
                    CASE WHEN r.state='active' AND r.cutoff_at IS NULL THEN l.egress_ip END,l.country_code,coalesce(i.last_seen_ip!=l.egress_ip,0),l.title,
                    CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_effective_at END,
                    CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_mode END,
                    CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_reason END,
                    CASE WHEN r.activated_at IS NOT NULL THEN max(coalesce(unixepoch(p.period_start),r.activated_at),r.activated_at) END,
                    c.after_trial,c.status,
                    CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL AND r.reclaim_effective_at IS NOT NULL THEN r.reclaim_note END,
                    l.check_json,{ending_at},r.installation_id,coalesce(c.cycle_price_minor,q.cycle_price_minor),c.renewal_policy='automatic',{SUSPENSION_SINCE}
               FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
               LEFT JOIN market_platform_contracts c ON c.product_kind='client_host' AND c.product_ref=r.id
               {price_join}
               LEFT JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence
               JOIN online_client_listings l ON l.installation_id=r.installation_id
               LEFT JOIN installations i ON i.id=r.installation_id
               LEFT JOIN market_wallet_holds h ON h.id=c.activation_hold_id
              WHERE r.id=?1 AND r.buyer_id=?2 AND r.state IN ('starting','active') AND r.cutoff_at IS NULL AND r.released_at IS NULL"),
            params![record["installationId"].as_str(),actor.user_id],
            |r| Ok((r.get::<_,String>(22)?,json!({"leaseId":r.get::<_,String>(0)?,"contractId":r.get::<_,Option<String>>(1)?,
                "canDispute":r.get::<_,bool>(2)?,"openDispute":r.get::<_,bool>(3)?,"activationDeadline":r.get::<_,i64>(4)?,
                "grantUntil":r.get::<_,i64>(5)?,"holdStatus":r.get::<_,Option<String>>(6)?,"canUpgrade":r.get::<_,bool>(7)?,
                "migrationRequired":r.get::<_,bool>(8)?,
                // The tenant evaluates the egress IP themselves while the rental runs.
                "egressIp":r.get::<_,Option<String>>(9)?,"country":r.get::<_,Option<String>>(10)?,
                "aiReach":ai_reach::public(&ai_reach::stored(r.get(20)?), Utc::now().timestamp()),
                "endingAt":r.get::<_,Option<i64>>(21)?,"suspensionEndsAt":read_suspension_end(r,25)?,
                "cyclePriceMinor":r.get::<_,Option<i64>>(23)?,"autoRenew":r.get::<_,Option<bool>>(24)?.unwrap_or(false),
                "egressDiffers":r.get::<_,bool>(11)?,"title":r.get::<_,Option<String>>(12)?,
                "reclaimEffectiveAt":r.get::<_,Option<i64>>(13)?,"reclaimMode":r.get::<_,Option<String>>(14)?,
                "reclaimReason":r.get::<_,Option<String>>(15)?,"billingFrom":r.get::<_,Option<i64>>(16)?,
                "afterTrial":r.get::<_,Option<String>>(17)?,"contractStatus":r.get::<_,Option<String>>(18)?,
                "reclaimNote":r.get::<_,Option<String>>(19)?.filter(|note| !note.is_empty())}))),
        ).optional().map_err(db_error("read buyer lease actions"))?
    } else {
        None
    };
    let rental = rental
        .map(|(client, mut rental)| -> Result<Value, AppError> {
            if let (Some(lease), Some(from)) =
                (rental["leaseId"].as_str(), rental["billingFrom"].as_i64())
            {
                let now = Utc::now().timestamp();
                let status = outage::status_tx(conn, lease, now)?;
                let billed = billed_time_tx(conn, lease, from)?;
                let change = changes::status_tx(conn, lease, now)?;
                if let Some(start) = status.as_ref().and_then(|s| s.started_at) {
                    let (_, seconds, _) = outage::refunded_tx(conn, lease, start, now)?;
                    rental["outageUnchargedSeconds"] = json!(seconds);
                }
                rental["change"] = json!(change);
                rental["outage"] = json!(status);
                if let Some(billed) = billed {
                    rental["availableSeconds"] = json!(billed.available_seconds);
                    rental["unavailableSeconds"] = json!(billed.unavailable_seconds);
                    rental["settledThrough"] = json!(billed.settled_through);
                }
            }
            if let Some(id) = rental["leaseId"].as_str().map(str::to_owned) {
                price_changes::attach_tx(conn, &id, &mut rental)?;
                if rental["cyclePriceMinor"] == 0 {
                    crate::online_client_market::idle::attach_tx(
                        conn,
                        &id,
                        Utc::now().timestamp(),
                        &mut rental,
                    );
                }
            }
            if rental["reclaimEffectiveAt"].is_i64()
                && let Some(contract) = rental["contractId"].as_str().map(str::to_owned)
                && let Some(estimate) =
                    crate::client_market_termination::estimates_tx(conn, &[&contract])?
                        .remove(&contract)
            {
                rental["reclaimCompensation"] = json!(estimate);
            }
            rental["maintenance"] = json!(crate::share_daily::maintenance::view(
                conn,
                &client,
                Utc::now().timestamp_millis(),
                Some(&actor.user_id),
                rental["outage"]["startedAt"].as_i64().map(|at| at * 1000)
            )?);
            Ok(rental)
        })
        .transpose()?;
    let periods: Vec<_> = detail["periods"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            fields(
                p,
                &[
                    "id",
                    "sequence",
                    "startedAt",
                    "endedAt",
                    "debitedAt",
                    "amountUnits",
                    "serviceUnits",
                    "returnedUnits",
                    "compensationUnits",
                    "status",
                    "terminationRateBps",
                ],
            )
        })
        .collect();
    let events: Vec<_> = detail["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| fields(e, &["id", "action", "createdAt", "note", "occurrences"]))
        .collect();
    Ok(
        json!({"record":record,"rental":rental,"periods":periods,"periodsNextCursor":detail["periodsNextCursor"],
        "events":events,"eventsNextCursor":detail["eventsNextCursor"],"trialConsumedSeconds":detail["trialConsumedSeconds"],
        "settlement":detail["settlement"],"serverNow":detail["serverNow"]}),
    )
}

/// Service time of the current period as settlement recorded it: the
/// hour-by-hour availability evidence that monthly billing (10 of 12 probes)
/// and trial consumption are computed from. Reading the record itself keeps
/// both parties' figure equal to what was charged. `None` without a contract
/// (free rentals are never charged).
pub(crate) struct BilledTime {
    pub available_seconds: i64,
    pub unavailable_seconds: i64,
    pub settled_through: Option<String>,
}

pub(crate) fn billed_time_tx(
    conn: &Connection,
    lease: &str,
    from: i64,
) -> Result<Option<BilledTime>, AppError> {
    conn.query_row(
        "SELECT count(DISTINCT k.id),
                coalesce(sum(CASE WHEN e.service_available=1
                    THEN unixepoch(e.ended_at)-max(unixepoch(e.started_at),?2) END),0),
                coalesce(sum(CASE WHEN e.service_available=0
                    THEN unixepoch(e.ended_at)-max(unixepoch(e.started_at),?2) END),0),
                max(e.ended_at)
           FROM market_platform_contracts k
           LEFT JOIN market_platform_service_evidence e ON e.contract_id=k.id
            AND e.source_kind='client_host_health' AND unixepoch(e.ended_at)>?2
          WHERE k.product_kind='client_host' AND k.product_ref=?1",
        params![lease, from],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        },
    )
    .map(
        |(contracts, available_seconds, unavailable_seconds, settled_through)| {
            (contracts > 0).then_some(BilledTime {
                available_seconds,
                unavailable_seconds,
                settled_through,
            })
        },
    )
    .map_err(db_error("read billed Client time"))
}

#[cfg(test)]
mod tests;
