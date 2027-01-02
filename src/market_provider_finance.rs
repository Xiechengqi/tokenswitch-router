//! Read-only delivery earnings. Matured net income belongs in the user's
//! consumption wallet; the Router never offers external Provider payouts.
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, header},
    routing::get,
};
use chrono::{DateTime, Datelike, Days, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

use crate::{
    ServerState,
    db::{Connection, params},
    error::AppError,
    market_wallet::serialize_units,
    market_wallet_policy::db_error,
    share_daily::covers,
    token_market::MATURITY_MS,
};

fn no_store() -> [(header::HeaderName, &'static str); 1] {
    [(header::CACHE_CONTROL, "private, no-store")]
}

async fn session(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<crate::models::AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

// Stopping sales does not forfeit earned income. Disabled users and unresolved
// identities must not gain transferable funds via the settlement worker.
pub(crate) fn can_manage_earnings_tx(conn: &Connection, user: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_provider_profiles p JOIN users u ON u.id = p.user_id
        WHERE p.user_id = ?1 AND p.claim_state = 'claimed' AND p.status != 'identity_conflict'
          AND u.status = 'active' AND u.email_verified_at IS NOT NULL)",
        params![user],
        |r| r.get(0),
    )
    .map_err(db_error("read earnings identity"))
}

/// Publishing needs a valid Provider identity, never a withdrawal address.
pub(crate) fn require_paid_offer_setup_tx(conn: &Connection, user: &str) -> Result<(), AppError> {
    let active: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM market_provider_profiles p JOIN users u ON u.id = p.user_id
        WHERE p.user_id = ?1 AND p.claim_state = 'claimed' AND p.status = 'active'
          AND u.status = 'active' AND u.email_verified_at IS NOT NULL)",
        params![user], |r| r.get(0)).map_err(db_error("read paid offer Provider identity"))?;
    if !active {
        return Err(AppError::Forbidden(
            "active verified Provider identity required".into(),
        ));
    }
    Ok(())
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-provider-finance/me", get(get_finance))
        .route("/v1/market-provider-finance/days", get(list_days))
        .route("/v1/market-provider-finance/holds", get(list_holds))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    #[serde(serialize_with = "serialize_units")]
    gross_earned_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_units: i64,
    #[serde(serialize_with = "serialize_units")]
    net_earned_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    ready_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) restricted_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) credited_units: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NextPayout {
    #[serde(serialize_with = "serialize_units")]
    amount_units: i64,
    at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Arrival {
    date: String,
    #[serde(serialize_with = "serialize_units")]
    amount_units: i64,
}

fn arrivals(totals: BTreeMap<String, i64>) -> Vec<Arrival> {
    totals
        .into_iter()
        .map(|(date, amount_units)| Arrival { date, amount_units })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinanceResponse {
    is_provider: bool,
    can_publish_paid_offers: bool,
    has_finance_activity: bool,
    show_start_selling: bool,
    automatic_credit: bool,
    summary: Summary,
    next: Option<NextPayout>,
    upcoming: Vec<Arrival>,
}

// Both the full schedule and the paged breakdown use the same pending amounts
// and unlock timestamps. Client covers are already credited and only need a line.
const INCOME: &str = "token AS NOT MATERIALIZED (
            SELECT date(settlement_day*86400,'unixepoch') AS day,*
            FROM token_market_daily
            WHERE audience='seller' AND subject=?1 AND (gross>0 OR first_sale_ms IS NOT NULL)
        ), income AS NOT MATERIALIZED (
            SELECT date(fulfilled_at,CASE WHEN income_kind='share_daily' THEN '-1 day' ELSE '+0 days' END) AS day,
                   source_kind AS market,source_id,income_kind AS kind,1 AS n,
                   amount_units AS gross,reversed_units+commission_reversed_units AS refunded,
                   commission_units-commission_reversed_units AS fee,converted_units+paid_units AS credited,
                   CASE WHEN disputed=0 THEN net_amount_units-reversed_units-converted_units-paid_units-held_units ELSE 0 END AS pending,
                   CASE WHEN disputed=0 THEN held_units ELSE net_amount_units-reversed_units-converted_units-paid_units END AS restricted,
                   unlock_at
            FROM market_provider_service_income WHERE provider_user_id=?1
            UNION ALL
            SELECT x.day,'share',s.share_id,'platform_cover',1,x.amount,0,0,x.credited,x.pending,x.restricted,x.unlock_at
            FROM covers x JOIN share_daily_subscriptions s ON s.id=x.subscription_id
            UNION ALL
            SELECT day,'token',share_id,'token_order',requests,gross,0,fee,credited,pending,disputed,
                   strftime('%Y-%m-%dT00:00:00Z',settlement_day*86400+?2/1000,'unixepoch')
            FROM token
        )";

fn upcoming_tx(
    conn: &Connection,
    user: &str,
) -> Result<(Option<NextPayout>, Vec<Arrival>), AppError> {
    let mut stmt = conn
        .prepare(&format!(
            "WITH covers AS ({} AND x.seller_user_id=?1), {INCOME}
         SELECT date(unlock_at),sum(pending),min(unlock_at) FROM income
         WHERE pending>0 GROUP BY date(unlock_at) ORDER BY date(unlock_at)",
            covers::INCOME
        ))
        .map_err(db_error("prepare upcoming earnings"))?;
    let mut next = None;
    let upcoming = stmt
        .query_map(params![user, MATURITY_MS], |r| {
            let arrival = Arrival {
                date: r.get(0)?,
                amount_units: r.get(1)?,
            };
            if next.is_none() {
                // Preserve the original timestamp, including its offset and precision.
                next = Some(NextPayout {
                    at: r.get(2)?,
                    amount_units: arrival.amount_units,
                });
            }
            Ok(arrival)
        })
        .map_err(db_error("query upcoming earnings"))?
        .collect::<crate::db::Result<_>>()
        .map_err(db_error("read upcoming earnings"))?;
    Ok((next, upcoming))
}

// Like ordinary Client rent, group by the end of the service interval and
// physical machine. A cover is already in the wallet and has no pending lot.
const CLIENT_COVERS: &str = "SELECT date(s.ended_at) AS day,l.installation_id AS source_id,-w.signed_units AS amount
    FROM market_journal_postings w JOIN market_journal_transactions j ON j.id=w.journal_id
    JOIN market_platform_monthly_segments s ON s.id=j.source_id
    JOIN market_platform_periods p ON p.id=s.period_id
    JOIN market_platform_contracts c ON c.id=p.contract_id
    LEFT JOIN online_client_leases l ON l.id=c.product_ref AND l.seller_id=c.provider_user_id
    WHERE w.account_kind='wallet_available' AND w.subject_id=c.provider_user_id
      AND c.product_kind='client_host' AND j.source_kind='monthly_segment' AND j.action='platform_cover'";

pub(crate) struct SellerTotals {
    pub summary: Summary,
    active: bool,
    pub escrow_net: i64,
    pub share_fees_due: i64,
    pub uncredited_cover: i64,
    pub frozen_lots: i64,
}

// Scope each source before aggregation so seller reads keep their equality lookups.
fn totals_sql(single: bool) -> String {
    let filter = |sql: &'static str| if single { sql } else { "" };
    format!(
        "WITH income(kind,gross,fee,pending,frozen,credited,ready,payout) AS (
            SELECT 'legacy',amount_units-reversed_units-commission_reversed_units,
                   commission_units-commission_reversed_units,
                   CASE WHEN disputed=0 THEN net_amount_units-reversed_units-held_units-paid_units-converted_units ELSE 0 END,
                   CASE WHEN disputed=0 THEN held_units ELSE net_amount_units-reversed_units-paid_units-converted_units END,
                   converted_units,
                   CASE WHEN disputed=0 THEN unlocked_units-held_units-paid_units-converted_units ELSE 0 END,NULL
            FROM market_provider_income_view {legacy}
            UNION ALL
            SELECT 'token',gross,fee,pending,disputed,credited,0,NULL FROM token_market_daily
            WHERE audience='seller' {token} AND (gross>0 OR first_sale_ms IS NOT NULL)
            UNION ALL
            SELECT 'share',CASE WHEN payout!='refunded' THEN fee_units-refund_units ELSE 0 END,
                   CASE WHEN payout!='refunded' THEN commission_units ELSE 0 END,
                   CASE WHEN payout='pending' THEN net ELSE 0 END,
                   CASE WHEN payout='disputed' THEN net ELSE 0 END,
                   CASE WHEN payout='credited' THEN net ELSE 0 END,0,payout
            FROM (SELECT d.*,fee_units-refund_units-commission_units AS net
                  FROM share_daily_lots l JOIN share_daily_settlements d ON d.lot_id=l.id
                  WHERE d.payout!='none' {share})
            UNION ALL SELECT 'cover',amount,0,pending,restricted,credited,0,NULL FROM ({} {cover})
            UNION ALL SELECT 'cover',amount,0,0,0,amount,0,NULL FROM ({CLIENT_COVERS} {client})
        )
        SELECT coalesce(sum(gross),0),coalesce(sum(fee),0),coalesce(sum(pending),0),
               coalesce(sum(frozen),0),coalesce(sum(credited),0),coalesce(sum(ready),0),count(*)>0,
               coalesce(sum(pending+frozen) FILTER (WHERE kind IN ('share','token')),0),
               coalesce(sum(fee) FILTER (WHERE payout IN ('pending','disputed')),0),
               coalesce(sum(pending+frozen) FILTER (WHERE kind='cover'),0),
               count(*) FILTER (WHERE (kind='legacy' AND frozen>0) OR payout='disputed')
        FROM income",
        covers::INCOME,
        legacy = filter("WHERE provider_user_id=?1"),
        token = filter("AND subject=?1"),
        share = filter("AND l.provider_user_id=?1"),
        cover = filter("AND x.seller_user_id=?1"),
        client = filter("AND w.subject_id=?1"),
    )
}

pub(crate) fn seller_totals_tx(
    conn: &Connection,
    user: Option<&str>,
) -> Result<SellerTotals, AppError> {
    conn.query_row(
        &totals_sql(user.is_some()),
        crate::db::params_from_iter(user),
        |r| {
            let gross_earned_units: i64 = r.get(0)?;
            let commission_units: i64 = r.get(1)?;
            Ok(SellerTotals {
                summary: Summary {
                    gross_earned_units,
                    commission_units,
                    net_earned_units: gross_earned_units - commission_units,
                    pending_units: r.get(2)?,
                    restricted_units: r.get(3)?,
                    credited_units: r.get(4)?,
                    ready_units: r.get(5)?,
                },
                active: r.get(6)?,
                escrow_net: r.get(7)?,
                share_fees_due: r.get(8)?,
                uncredited_cover: r.get(9)?,
                frozen_lots: r.get(10)?,
            })
        },
    )
    .map_err(db_error("read seller earnings"))
}

fn finance_tx(conn: &Connection, user: &str) -> Result<FinanceResponse, AppError> {
    let totals = seller_totals_tx(conn, Some(user))?;
    let has_finance_activity = totals.active;
    // A claimed identity alone doesn't mean the user has anything listed.
    let show_start_selling = !has_finance_activity && conn.query_row(
        "SELECT NOT (
            EXISTS(SELECT 1 FROM share_daily_offers WHERE provider_user_id=?1 AND status!='closed')
            OR EXISTS(SELECT 1 FROM share_market_listings WHERE owner_user_id=?1 AND status='active' AND deleted_at IS NULL)
            OR EXISTS(SELECT 1 FROM online_client_listings WHERE seller_id=?1 AND state!='unlisted')
            OR EXISTS(SELECT 1 FROM token_market_listings WHERE seller=?1 AND applied_ms IS NOT NULL AND retired_ms IS NULL)
        )",
        params![user], |r| r.get(0),
    ).map_err(db_error("check seller listings"))?;
    let (next, upcoming) = upcoming_tx(conn, user)?;
    Ok(FinanceResponse {
        is_provider: can_manage_earnings_tx(conn, user)?,
        can_publish_paid_offers: require_paid_offer_setup_tx(conn, user).is_ok(),
        has_finance_activity,
        show_start_selling,
        automatic_credit: true,
        summary: totals.summary,
        next,
        upcoming,
    })
}

async fn get_finance(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let user = session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(finance_tx(&conn, &user.user_id)?)))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DaysQuery {
    before: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IncomeDayItem {
    market: String,
    source_id: Option<String>,
    label: Option<String>,
    kind: String,
    count: i64,
    #[serde(serialize_with = "serialize_units")]
    gross_units: i64,
    #[serde(serialize_with = "serialize_units")]
    refunded_units: i64,
    #[serde(serialize_with = "serialize_units")]
    commission_units: i64,
    #[serde(serialize_with = "serialize_units")]
    net_units: i64,
    #[serde(serialize_with = "serialize_units")]
    restricted_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    credited_units: i64,
    arrivals: Vec<Arrival>,
    unlock_at: Option<String>,
    state: &'static str,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct IncomeDay {
    day: String,
    #[serde(serialize_with = "serialize_units")]
    net_units: i64,
    #[serde(serialize_with = "serialize_units")]
    share_units: i64,
    #[serde(serialize_with = "serialize_units")]
    client_units: i64,
    #[serde(serialize_with = "serialize_units")]
    token_units: i64,
    #[serde(serialize_with = "serialize_units")]
    credited_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pending_units: i64,
    #[serde(serialize_with = "serialize_units")]
    restricted_units: i64,
    arrivals: Vec<Arrival>,
    unlock_at: Option<String>,
    items: Vec<IncomeDayItem>,
}

fn days_tx(
    conn: &Connection,
    user: &str,
    before: Option<&str>,
) -> Result<Vec<IncomeDay>, AppError> {
    income_days_tx(conn, user, before, true)
}

fn income_days_tx(
    conn: &Connection,
    user: &str,
    before: Option<&str>,
    include_covers: bool,
) -> Result<Vec<IncomeDay>, AppError> {
    // Pick the page before grouping or resolving display names. Token counters
    // already exclude refunds. Keep settlement_day independent of order start time.
    let mut stmt = conn.prepare(
        &format!("WITH covers AS ({} AND x.seller_user_id=?1 AND ?4),
        client_covers AS ({CLIENT_COVERS} AND w.subject_id=?1 AND ?4), {INCOME},
        page_days AS MATERIALIZED (
            SELECT day FROM (
                SELECT date(fulfilled_at) AS day FROM market_provider_income_view WHERE provider_user_id=?1
                UNION ALL
                SELECT date(d.day*86400,'unixepoch') FROM share_daily_lots l
                JOIN share_daily_settlements d ON d.lot_id=l.id
                WHERE l.provider_user_id=?1 AND d.payout!='none'
                UNION ALL SELECT day FROM covers
                UNION ALL SELECT day FROM client_covers
                UNION ALL SELECT day FROM token
            ) WHERE day<coalesce(?3,'9999-12-31') GROUP BY day ORDER BY day DESC LIMIT 30
        ), page AS (
            SELECT * FROM income WHERE day IN (SELECT day FROM page_days)
            UNION ALL
            SELECT day,'client',source_id,'platform_cover',1,amount,0,0,amount,0,0,NULL
            FROM client_covers WHERE day IN (SELECT day FROM page_days)
        ), batches AS (
            SELECT day,market,source_id,kind,sum(n) AS n,sum(gross) AS gross,sum(refunded) AS refunded,
                   sum(fee) AS fee,sum(credited) AS credited,
                   sum(pending) AS pending,sum(restricted) AS restricted,
                   min(CASE WHEN pending>0 THEN unlock_at END) AS unlock_at,
                   CASE WHEN pending>0 THEN date(unlock_at) END AS credit_day
            FROM page GROUP BY day,market,source_id,kind,credit_day
        ), grouped AS (
            SELECT day,market,source_id,kind,sum(n) AS n,sum(gross) AS gross,sum(refunded) AS refunded,
                   sum(fee) AS fee,sum(gross-refunded-fee) AS net,sum(credited) AS credited,
                   sum(pending) AS pending,sum(restricted) AS restricted,min(unlock_at) AS unlock_at,
                   json_group_object(credit_day,pending) FILTER (WHERE pending>0) AS arrivals
            FROM batches GROUP BY day,market,source_id,kind
        )
        SELECT day,coalesce(market,''),source_id,kind,n,gross,refunded,fee,net,credited,pending,restricted,unlock_at,
               CASE WHEN market='client' THEN (
                   SELECT coalesce(host_label,alias) FROM online_client_leases
                   WHERE seller_id=?1 AND installation_id=source_id ORDER BY created_at DESC LIMIT 1
               ) ELSE coalesce(nullif(s.subdomain,''),nullif(s.share_name,'')) END,arrivals
        FROM grouped LEFT JOIN shares s ON market IN ('share','token') AND s.share_id=source_id
        ORDER BY day DESC,net DESC,market,kind,source_id", covers::INCOME),
    ).map_err(db_error("prepare income days"))?;
    let rows = stmt
        .query_map(params![user, MATURITY_MS, before, include_covers], |r| {
            let gross = r.get(5)?;
            let refunded = r.get(6)?;
            let pending: i64 = r.get(10)?;
            let restricted: i64 = r.get(11)?;
            let item = IncomeDayItem {
                market: r.get(1)?,
                source_id: r.get(2)?,
                kind: r.get(3)?,
                count: r.get(4)?,
                gross_units: gross,
                refunded_units: refunded,
                commission_units: r.get(7)?,
                net_units: r.get(8)?,
                restricted_units: restricted,
                pending_units: pending,
                credited_units: r.get(9)?,
                arrivals: arrivals(serde_json::from_str(&r.get::<_, String>(14)?).map_err(
                    |e| {
                        crate::db::Error::FromSqlConversionFailure(
                            14,
                            crate::db::types::Type::Text,
                            Box::new(e),
                        )
                    },
                )?),
                unlock_at: r.get(12)?,
                label: r.get(13)?,
                state: if restricted > 0 {
                    "restricted"
                } else if pending > 0 {
                    "pending"
                } else if refunded == gross {
                    "refunded"
                } else {
                    "credited"
                },
            };
            Ok((r.get::<_, String>(0)?, item))
        })
        .map_err(db_error("query income days"))?;
    let mut days: Vec<IncomeDay> = Vec::new();
    for row in rows {
        let (date, item) = row.map_err(db_error("read income days"))?;
        if days.last().is_none_or(|day| day.day != date) {
            days.push(IncomeDay {
                day: date,
                ..Default::default()
            });
        }
        let day = days.last_mut().expect("day row just inserted");
        day.net_units += item.net_units;
        match item.market.as_str() {
            "share" => day.share_units += item.net_units,
            "client" => day.client_units += item.net_units,
            "token" => day.token_units += item.net_units,
            _ => {}
        }
        day.credited_units += item.credited_units;
        day.pending_units += item.pending_units;
        day.restricted_units += item.restricted_units;
        if item.unlock_at.is_some() && (day.unlock_at.is_none() || item.unlock_at < day.unlock_at) {
            day.unlock_at.clone_from(&item.unlock_at);
        }
        day.items.push(item);
    }
    for day in &mut days {
        let mut totals = BTreeMap::new();
        for a in day.items.iter().flat_map(|item| &item.arrivals) {
            *totals.entry(a.date.clone()).or_default() += a.amount_units;
        }
        day.arrivals = arrivals(totals);
    }
    Ok(days)
}

fn income_week(now: DateTime<Utc>) -> Option<NaiveDate> {
    let day = now.weekday().num_days_from_monday();
    if day > 2 || (day == 0 && now.hour() < 6) {
        return None;
    }
    Some(now.date_naive() - Days::new(7 + u64::from(day)))
}

// Discover only seller IDs here. Each seller's figures come from the same
// income days as the dashboard, under a separate, short connection lock.
fn weekly_sellers_tx(conn: &Connection, start: NaiveDate) -> Result<Vec<String>, AppError> {
    let mut stmt = conn
        .prepare(
            "WITH sellers(user) AS (
            SELECT provider_user_id FROM market_provider_income_view
            WHERE date(fulfilled_at)>=?1 AND date(fulfilled_at)<?2
            UNION SELECT l.provider_user_id FROM share_daily_lots l
            JOIN share_daily_settlements d ON d.lot_id=l.id
            WHERE d.payout!='none' AND d.day>=unixepoch(?1)/86400 AND d.day<unixepoch(?2)/86400
            UNION SELECT subject FROM token_market_daily WHERE audience='seller' AND gross>0
            AND settlement_day>=unixepoch(?1)/86400 AND settlement_day<unixepoch(?2)/86400
         ) SELECT user FROM sellers WHERE NOT EXISTS(
            SELECT 1 FROM market_notification_outbox WHERE event_kind='seller_income_week'
            AND object_kind='income_week' AND object_id=?1 AND recipient_user_id=user)
         AND NOT EXISTS(SELECT 1 FROM market_notification_preferences
            WHERE user_id=user AND event_kind='seller_income_week' AND enabled=0) ORDER BY user",
        )
        .map_err(db_error("prepare weekly income recipients"))?;
    stmt.query_map(
        params![start.to_string(), (start + Days::new(7)).to_string()],
        |r| r.get(0),
    )
    .map_err(db_error("query weekly income recipients"))?
    .collect::<Result<_, _>>()
    .map_err(db_error("read weekly income recipients"))
}

fn queue_income_week_tx(
    conn: &Connection,
    seller: &str,
    start: NaiveDate,
    at: &str,
) -> Result<(), AppError> {
    // One page covers both weeks even if every day earned income.
    // Keep the existing weekly notification based on service earnings.
    let days = income_days_tx(
        conn,
        seller,
        Some(&(start + Days::new(7)).to_string()),
        false,
    )?;
    let prior = (start - Days::new(7)).to_string();
    let start = start.to_string();
    let mut previous = 0;
    let mut week = IncomeDay::default();
    let mut sources = std::collections::BTreeMap::new();
    for day in &days {
        if day.day < prior {
            break;
        }
        if day.day < start {
            previous += day.net_units;
            continue;
        }
        week.net_units += day.net_units;
        week.share_units += day.share_units;
        week.client_units += day.client_units;
        week.token_units += day.token_units;
        week.credited_units += day.credited_units;
        week.pending_units += day.pending_units;
        if day.unlock_at.is_some() && (week.unlock_at.is_none() || day.unlock_at < week.unlock_at) {
            week.unlock_at.clone_from(&day.unlock_at);
        }
        for item in &day.items {
            let source = sources
                .entry((&item.market, &item.source_id))
                .or_insert((&item.label, 0));
            source.1 += item.net_units;
        }
    }
    if week.net_units < crate::market_common::MONEY_UNITS_PER_MINOR {
        return Ok(());
    }
    let best = sources
        .into_values()
        .max_by_key(|(_, units)| *units)
        .filter(|(label, units)| {
            *units > 0
                && label
                    .as_ref()
                    .is_some_and(|s| !s.is_empty() && !s.contains('@'))
        });
    crate::market_notifications::enqueue_user_notification_tx(
        conn,
        "provider",
        seller,
        "seller_income_week",
        "income_week",
        &start,
        &format!("seller_income_week:{start}:{seller}"),
        json!({
            "netUnits":week.net_units.to_string(), "shareUnits":week.share_units.to_string(),
            "clientUnits":week.client_units.to_string(), "tokenUnits":week.token_units.to_string(),
            "previousUnits":(previous > 0).then(|| previous.to_string()),
            "creditedUnits":week.credited_units.to_string(), "pendingUnits":week.pending_units.to_string(),
            "unlockAt":week.unlock_at, "bestLabel":best.map(|b| b.0), "bestUnits":best.map(|b| b.1.to_string()),
        }),
        at,
    )
}

pub(crate) async fn queue_weekly_income(
    state: &ServerState,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let Some(start) = income_week(now) else {
        return Ok(());
    };
    let sellers = {
        let conn = state.store.conn.lock().await;
        weekly_sellers_tx(&conn, start)?
    };
    let at = now.to_rfc3339();
    for seller in sellers {
        let conn = state.store.conn.lock().await;
        if let Err(error) = queue_income_week_tx(&conn, &seller, start, &at) {
            tracing::warn!(%error, "weekly seller income notice deferred");
        }
    }
    Ok(())
}

async fn list_days(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<DaysQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    if let Some(before) = q.before.as_deref() {
        let valid = NaiveDate::parse_from_str(before, "%Y-%m-%d")
            .map(|day| day.format("%Y-%m-%d").to_string() == before)
            .unwrap_or(false);
        if !valid {
            return Err(AppError::BadRequest("invalid income day cursor".into()));
        }
    }
    let user = session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((
        no_store(),
        Json(days_tx(&conn, &user.user_id, q.before.as_deref())?),
    ))
}

// Count each income lot once, even if the admin console lists several causes.
// Likewise, token_market_daily counts a disputed order once regardless of how
// many restrictions it has. Only read the partial index of frozen orders.
pub(crate) fn holds_tx(conn: &Connection, user: &str) -> Result<Vec<serde_json::Value>, AppError> {
    let mut stmt = conn.prepare(&format!(
        "WITH legacy AS (
            SELECT coalesce(h.reason_kind,CASE WHEN v.disputed!=0 THEN 'dispute' ELSE 'other' END) AS kind,coalesce(h.reason_ref,'income') AS ref,
                   coalesce(h.created_at,v.created_at) AS created,
                   CASE WHEN v.disputed!=0 THEN v.net_amount_units-v.reversed_units-v.paid_units-v.converted_units
                        ELSE v.held_units END AS amount
            FROM market_provider_income_view v
            LEFT JOIN market_provider_earning_holds h ON v.income_kind='service' AND h.id=(
                SELECT id FROM market_provider_earning_holds
                WHERE lot_id=v.id AND released_at IS NULL ORDER BY created_at,id LIMIT 1)
            WHERE v.provider_user_id=?1 AND (v.disputed!=0 OR v.held_units>0)
        ), frozen AS (
            SELECT 'share' AS market,k.id AS claim_id,s.share_id,NULL AS model,d.day,
                   coalesce(k.opened_ms,d.settled_ms) AS created_ms,
                   d.fee_units-d.refund_units-d.commission_units+coalesce(x.cover_units,0) AS amount
            FROM share_daily_settlements d JOIN share_daily_lots l ON l.id=d.lot_id
            LEFT JOIN share_daily_covers x ON x.lot_id=d.lot_id AND x.day=d.day AND x.status='pending'
            LEFT JOIN share_daily_subscriptions s ON s.id=d.subscription_id AND s.provider_user_id=?1
            LEFT JOIN share_daily_claims k ON k.subscription_id=s.id AND k.day=d.day AND k.resolved_ms IS NULL
            WHERE l.provider_user_id=?1 AND d.payout='disputed'
            UNION ALL
            SELECT 'token',k.order_id,o.share_id,o.model,o.started_ms/86400000,
                   coalesce(k.created_ms,(SELECT min(created_ms) FROM token_market_restrictions
                       WHERE order_id=o.id AND released_ms IS NULL),o.settled_ms),
                   o.paid_units-o.fee_units
            FROM token_market_orders o INDEXED BY token_market_review_frozen
            LEFT JOIN token_market_claims k ON k.order_id=o.id AND k.resolved_ms IS NULL
            WHERE o.payout='disputed' AND o.seller=?1
        ), feedback AS MATERIALIZED (
            SELECT market,claim_id,response,deadline_ms,problem
            FROM market_claim_feedback INDEXED BY market_claim_review
            WHERE market IN ('share','token') AND response IN ('waiting','manual','declined')
              AND closed_ms IS NULL AND seller=?1
        )
        SELECT kind,ref,count(*),sum(amount),min(created),NULL,
               CASE WHEN kind='dispute' THEN (
                    SELECT c.service_name FROM market_service_disputes d JOIN ({}) c ON c.id=d.contract_id
                    WHERE d.id=legacy.ref AND d.provider_user_id=?1
               ) END,NULL,NULL,NULL,NULL
        FROM legacy GROUP BY kind,ref HAVING sum(amount)>0
        UNION ALL
        SELECT CASE WHEN x.claim_id IS NOT NULL THEN 'claim' WHEN x.market='token' THEN 'review' ELSE 'other' END,
               coalesce(x.claim_id,x.share_id,''),count(*),sum(x.amount),
               strftime('%Y-%m-%dT%H:%M:%fZ',min(x.created_ms)/1000.0,'unixepoch'),
               x.market,CASE WHEN x.market='token' AND x.claim_id IS NOT NULL THEN x.model
                             ELSE coalesce(nullif(s.subdomain,''),'Share') END,
               x.day,coalesce(f.problem,'other'),f.response='waiting',f.deadline_ms
        FROM frozen x LEFT JOIN feedback f USING(market,claim_id)
        LEFT JOIN shares s ON s.share_id=x.share_id
        GROUP BY x.market,x.claim_id,x.share_id ORDER BY 5,1,2",
        crate::market_service_disputes::services_sql()
    ))?;
    stmt.query_map(params![user], |r| {
        let kind: String = r.get(0)?;
        let reference: String = r.get(1)?;
        let mut hold = json!({
            "reasonKind":kind, "reasonRef":reference, "providerUserId":user,
            "lots":r.get::<_,i64>(2)?, "heldUnits":r.get::<_,i64>(3)?.to_string(),
            "createdAt":r.get::<_,String>(4)?,
        });
        if matches!(kind.as_str(), "claim" | "review" | "dispute") {
            hold["label"] = r.get::<_, Option<String>>(6)?.into();
        }
        if kind == "claim" {
            hold["market"] = r.get::<_, String>(5)?.into();
            hold["claimId"] = reference.into();
            hold["day"] = r.get::<_, i64>(7)?.into();
            hold["problem"] = r.get::<_, String>(8)?.into();
            if r.get::<_, Option<bool>>(9)? == Some(true) {
                hold["stage"] = json!("seller");
                hold["deadlineMs"] = r.get::<_, i64>(10)?.into();
            } else {
                hold["stage"] = json!("owner");
            }
        }
        Ok(hold)
    })?
    .collect::<Result<_, _>>()
    .map_err(db_error("read seller holds"))
}

async fn list_holds(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let user = session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(holds_tx(&conn, &user.user_id)?)))
}

#[cfg(test)]
pub(crate) fn checked_holds(conn: &Connection, seller: &str) -> Vec<serde_json::Value> {
    let holds = holds_tx(conn, seller).unwrap();
    let total = holds
        .iter()
        .map(|h| h["heldUnits"].as_str().unwrap().parse::<i64>().unwrap())
        .sum::<i64>();
    assert_eq!(
        total,
        finance_tx(conn, seller).unwrap().summary.restricted_units
    );
    holds
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const DAY_MS: i64 = 86_400_000;
    const DAILY_FEE: i64 = 432_000;

    #[test]
    fn client_cover_is_credited_income_for_the_seller_and_machine_only() {
        let c = crate::test_support::database().unwrap();
        let net = crate::market_platform_contracts::client_cover::tests::covered_hour(&c);
        c.execute("UPDATE online_client_leases SET host_label='east'", [])
            .unwrap();
        let f = finance_tx(&c, "provider").unwrap();
        assert!(f.has_finance_activity && f.next.is_none());
        assert_eq!(
            (f.summary.net_earned_units, f.summary.credited_units),
            (net, net)
        );
        assert_eq!(
            (f.summary.commission_units, f.summary.pending_units),
            (0, 0)
        );
        let days = days_tx(&c, "provider", None).unwrap();
        assert_eq!((days[0].client_units, days[0].credited_units), (net, net));
        let line = &days[0].items[0];
        assert_eq!(line.kind, "platform_cover");
        assert_eq!(line.label.as_deref(), Some("east"));
        assert_eq!(line.state, "credited");
        assert_eq!((line.refunded_units, line.commission_units), (0, 0));
        assert!(days_tx(&c, "buyer", None).unwrap().is_empty());
        assert!(
            income_days_tx(&c, "provider", None, false)
                .unwrap()
                .is_empty()
        );
    }

    fn day_text(day: i64) -> String {
        chrono::DateTime::from_timestamp(day * 86_400, 0)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string()
    }

    pub(crate) fn seed_daily(
        conn: &Connection,
        seller: &str,
        share: &str,
        lot: &str,
        day: i64,
        payout: &str,
        refund: i64,
    ) {
        conn.execute(
            "INSERT OR IGNORE INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
             total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
             VALUES(?1,?2,'client',?3,'seller@example.test','codex','codex_oauth',300,5,10,'active',1,1)",
            params![format!("offer-{share}"), share, seller],
        ).unwrap();
        let sub = format!("sub-{lot}");
        conn.execute(
            "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,provider_user_id,
             entitlement_id,status,created_ms,updated_ms)
             VALUES(?1,'paid',?2,?3,'client','buyer','buyer@example.test',?4,?1,'ended',1,1)",
            params![sub, format!("offer-{share}"), share, seller],
        ).unwrap();
        conn.execute(
            "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,daily_usd,rate_milli,first_day,days,
             amount_units,commission_bps,commission_version,request_key,debit_journal_id,status,applied_ms,created_ms,updated_ms)
             VALUES(?1,?2,'buyer',?3,1,'expand',5,10,?4,1,?5,1000,1,?1,'debit','active',1,1,1)",
            params![lot, sub, seller, day, DAILY_FEE],
        ).unwrap();
        conn.execute(
            "INSERT INTO share_daily_settlements(lot_id,day,subscription_id,fee_units,service_seconds,down_seconds,quota_usd,usage_source,
             refund_units,commission_units,payout,unlock_ms,settled_ms)
             VALUES(?1,?2,?3,?4,86400,0,5,'not_needed',?5,?6,?7,?8,?9)",
            params![
                lot,
                day,
                sub,
                DAILY_FEE,
                refund,
                (DAILY_FEE-refund)/10,
                payout,
                (day + 8) * DAY_MS,
                (day + 1) * DAY_MS + 1000,
            ],
        ).unwrap();
    }

    pub(crate) fn seed_token(
        conn: &Connection,
        seller: &str,
        order: &str,
        share: &str,
        day: i64,
        payout: &str,
    ) {
        use crate::market_wallet as wallet;
        let at = "2024-10-01T00:00:00Z";
        wallet::credit_verified_topup_tx(conn, "buyer", order, 100, order, at).unwrap();
        let hold = wallet::reserve_wallet_tx(
            conn,
            "buyer",
            "token_order",
            order,
            "generation",
            864000,
            None,
            at,
        )
        .unwrap();
        // Cross midnight between completion and settlement. The daily counters
        // are maintained by the settlement and payout UPDATE triggers.
        let settled = day * DAY_MS + 1000;
        conn.execute(
            "INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
             status,seller,share_id,completed_ms,input_estimate,input_cap,output_cap,reserve_units)
             VALUES(?1,'buyer','web',?1,'req','model','{}',?2,?3-3000,?3+1000,'active',?4,?5,?3-2000,0,1,1,864000)",
            params![order,hold,settled,seller,share],
        ).unwrap();
        conn.execute(
            "UPDATE token_market_orders SET status='success',settlement_seq=rowid,settled_ms=?2,due_units=100000,
             paid_units=100000,fee_units=10000,payout='pending',unlock_ms=?2+?3 WHERE id=?1",
            params![order,settled,MATURITY_MS],
        ).unwrap();
        if payout != "pending" {
            conn.execute(
                "UPDATE token_market_orders SET payout=?2 WHERE id=?1",
                params![order, payout],
            )
            .unwrap();
        }
    }

    fn assert_schedule(finance: &FinanceResponse, days: &[IncomeDay]) {
        let mut all = BTreeMap::<&str, i64>::new();
        for day in days {
            let mut by_date = BTreeMap::<&str, i64>::new();
            for item in &day.items {
                let mut pending = 0;
                for a in &item.arrivals {
                    assert!(a.amount_units > 0);
                    pending += a.amount_units;
                    *by_date.entry(&a.date).or_default() += a.amount_units;
                }
                assert_eq!(pending, item.pending_units);
                assert_eq!(
                    item.credited_units + pending + item.restricted_units,
                    item.net_units
                );
            }
            assert!(
                day.arrivals
                    .iter()
                    .map(|a| (a.date.as_str(), a.amount_units))
                    .eq(by_date)
            );
            let pending: i64 = day.arrivals.iter().map(|a| a.amount_units).sum();
            assert_eq!(pending, day.pending_units);
            assert_eq!(
                day.credited_units + pending + day.restricted_units,
                day.net_units
            );
            for a in &day.arrivals {
                *all.entry(&a.date).or_default() += a.amount_units;
            }
        }
        assert!(
            finance
                .upcoming
                .iter()
                .map(|a| (a.date.as_str(), a.amount_units))
                .eq(all)
        );
        assert_eq!(
            finance.upcoming.iter().map(|a| a.amount_units).sum::<i64>(),
            finance.summary.pending_units
        );
        assert_eq!(
            finance.next.as_ref().map(|n| (&n.at[..10], n.amount_units)),
            finance
                .upcoming
                .first()
                .map(|a| (a.date.as_str(), a.amount_units))
        );
    }

    #[test]
    fn one_source_splits_pending_by_utc_date_and_keeps_partial_credits_and_holds_separate() {
        let c = crate::test_support::database().unwrap();
        for (lot, payout) in [
            ("early", "pending"),
            ("same", "pending"),
            ("later", "pending"),
            ("paid", "credited"),
            ("held", "disputed"),
        ] {
            seed_daily(&c, "seller", "a", lot, 20_000, payout, 0);
        }
        c.execute(
            "UPDATE share_daily_settlements SET unlock_ms=unlock_ms+
            CASE lot_id WHEN 'later' THEN 86400000 WHEN 'same' THEN 5000 ELSE 123 END",
            [],
        )
        .unwrap();
        let days = days_tx(&c, "seller", None).unwrap();
        let f = finance_tx(&c, "seller").unwrap();
        assert_schedule(&f, &days);
        assert_eq!((days.len(), days[0].items.len()), (1, 1));
        let item = &days[0].items[0];
        assert_eq!(
            (item.count, item.credited_units, item.restricted_units),
            (5, 388_800, 388_800)
        );
        assert_eq!(json!(item)["creditedUnits"], "388800");
        assert_eq!(
            json!(item.arrivals),
            json!([
                {"date": day_text(20_008), "amountUnits": "777600"},
                {"date": day_text(20_009), "amountUnits": "388800"}
            ])
        );
        let at = format!("{}T00:00:00.123Z", day_text(20_008));
        assert_eq!(item.unlock_at.as_deref(), Some(at.as_str()));
        assert_eq!(days[0].unlock_at, item.unlock_at);
        assert_eq!(f.next.unwrap().at, at);
    }

    #[test]
    fn one_sellers_totals_use_the_seller_keys() {
        let c = crate::test_support::database().unwrap();
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {}", totals_sql(true)))
            .unwrap()
            .query_map(params!["seller"], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        for key in [
            "(audience=? AND subject=?)",
            "share_daily_cover_seller (seller_user_id=?)",
            "subject_id=?",
        ] {
            assert!(plan.contains(key), "{key}\n{plan}");
        }
    }

    #[test]
    fn legacy_rent_schedules_only_the_unheld_uncredited_remainder() {
        let c = crate::test_support::database().unwrap();
        let at = "2024-10-01T00:00:00Z";
        crate::market_wallet::credit_verified_topup_tx(&c, "buyer", "rent", 100, "rent", at)
            .unwrap();
        crate::market_finance::record_metered_delivery_tx(
            &c,
            "share",
            "old",
            "slice",
            "buyer",
            "seller",
            at,
            "2024-10-01T00:00:01Z",
            86_400,
            at,
        )
        .unwrap();
        c.execute("UPDATE market_provider_earning_lots SET unlocked_units=50000,held_units=20000,converted_units=10000", []).unwrap();
        let days = days_tx(&c, "seller", None).unwrap();
        let f = finance_tx(&c, "seller").unwrap();
        assert_schedule(&f, &days);
        assert_eq!(
            (days[0].credited_units, days[0].restricted_units),
            (10_000, 20_000)
        );
        assert_eq!(
            json!(f.upcoming),
            json!([{"date":"2024-10-08","amountUnits":"56400"}])
        );
        assert_eq!(f.next.unwrap().at, "2024-10-08T00:00:01+00:00");
    }

    #[test]
    fn weekly_window_starts_monday_at_six_utc_and_ends_after_wednesday() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 21);
        let week = |at: &str| income_week(at.parse().unwrap());
        assert_eq!(week("2026-12-28T05:59:59Z"), None);
        assert_eq!(week("2026-12-28T06:00:00Z"), start);
        assert_eq!(week("2026-12-30T23:59:59Z"), start);
        assert_eq!(week("2026-12-31T00:00:00Z"), None);
    }

    #[test]
    fn weekly_notice_matches_income_days_once_and_skips_empty_tiny_and_disabled_weeks() {
        let c = crate::test_support::database().unwrap();
        let at = "2026-12-28T06:00:00Z";
        let start = income_week(at.parse().unwrap()).unwrap();
        let day = start.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() / 86400;
        assert!(weekly_sellers_tx(&c, start).unwrap().is_empty());
        seed_daily(&c, "seller", "a", "mon", day, "credited", 0);
        seed_daily(&c, "seller", "a", "sun", day + 6, "pending", 43200);
        seed_token(&c, "seller", "token", "b", day + 2, "pending");
        seed_token(&c, "seller", "previous", "b", day - 7, "credited");
        seed_token(&c, "seller", "older", "b", day - 8, "credited");
        seed_token(&c, "seller", "today", "b", day + 7, "pending");
        seed_token(&c, "prior-only", "prior", "c", day - 1, "credited");
        seed_daily(&c, "tiny", "d", "tiny", day, "pending", DAILY_FEE - 1);
        seed_token(&c, "off", "off", "e", day, "pending");
        c.execute(
            "INSERT INTO market_notification_preferences VALUES('off','seller_income_week',0,?1)",
            params![at],
        )
        .unwrap();
        c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
             VALUES('a','pool','client','studio-pro','codex',-1,0,0,'active','t','2099-01-01T00:00:00Z','t')",[]).unwrap();

        let sellers = weekly_sellers_tx(&c, start).unwrap();
        assert_eq!(sellers, ["seller", "tiny"]);
        for _ in 0..2 {
            for seller in &sellers {
                queue_income_week_tx(&c, seller, start, at).unwrap();
            }
        }
        assert_eq!(weekly_sellers_tx(&c, start).unwrap(), ["tiny"]);
        let (n, seller, raw): (i64, String, String) = c.query_row(
            "SELECT count(*),recipient_user_id,payload_json FROM market_notification_outbox WHERE event_kind='seller_income_week'",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!((n, seller.as_str()), (1, "seller"));
        let p: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            p,
            json!({
                "netUnits":"828720", "shareUnits":"738720", "clientUnits":"0", "tokenUnits":"90000",
                "previousUnits":"90000", "creditedUnits":"388800", "pendingUnits":"439920",
                "unlockAt":"2026-12-30T00:00:00Z", "bestLabel":"studio-pro", "bestUnits":"738720"
            })
        );
        let days = days_tx(&c, &seller, Some(&day_text(day + 7))).unwrap();
        let week = &days[..3];
        for (key, sum) in [
            ("netUnits", week.iter().map(|d| d.net_units).sum::<i64>()),
            ("shareUnits", week.iter().map(|d| d.share_units).sum()),
            ("clientUnits", week.iter().map(|d| d.client_units).sum()),
            ("tokenUnits", week.iter().map(|d| d.token_units).sum()),
            ("pendingUnits", week.iter().map(|d| d.pending_units).sum()),
            ("creditedUnits", week.iter().map(|d| d.credited_units).sum()),
            ("previousUnits", days[3].net_units),
        ] {
            assert_eq!(p[key], sum.to_string(), "{key}");
        }
        assert_eq!(p["bestLabel"], "studio-pro");
        assert_eq!(p["bestUnits"], p["shareUnits"]);
        assert_eq!(p["unlockAt"], days[1].unlock_at.as_deref().unwrap());
    }

    #[test]
    fn paid_provider_needs_identity_but_never_a_payout_address() {
        let conn = crate::test_support::database().unwrap();
        assert!(require_paid_offer_setup_tx(&conn, "provider").is_err());
        conn.execute("INSERT INTO users (id,email_normalized,status,email_verified_at,created_at,last_login_at)
            VALUES ('provider','provider@example.test','active','t','t','t')",[]).unwrap();
        conn.execute("INSERT INTO market_provider_profiles(id,canonical_email,user_id,display_name,claim_state,status,created_at,updated_at)
            VALUES ('profile','provider@example.test','provider','Provider','claimed','active','t','t')",[]).unwrap();
        require_paid_offer_setup_tx(&conn, "provider").unwrap();
        let addresses: i64 = conn
            .query_row("SELECT COUNT(*) FROM market_payout_destinations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(addresses, 0);
        conn.execute("UPDATE market_provider_profiles SET status='paused'", [])
            .unwrap();
        assert!(require_paid_offer_setup_tx(&conn, "provider").is_err());
        assert!(can_manage_earnings_tx(&conn, "provider").unwrap());
    }

    #[test]
    fn display_income_keeps_the_legacy_columns_and_maps_every_daily_payout_state() {
        let conn = crate::test_support::database().unwrap();
        let names: Vec<String> = conn
            .prepare("PRAGMA table_info(market_provider_display_income)")
            .unwrap()
            .query_map([], |r| r.get(1))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            names[..18],
            [
                "id",
                "provider_user_id",
                "created_at",
                "net_amount_units",
                "amount_units",
                "commission_units",
                "commission_reversed_units",
                "commission_rate_bps",
                "commission_policy_version",
                "reversed_units",
                "unlocked_units",
                "held_units",
                "converted_units",
                "fulfilled_at",
                "unlock_at",
                "disputed",
                "income_kind",
                "paid_units",
            ]
        );
        assert_eq!(names[18..], ["source_kind", "source_id"]);

        for (i, payout) in ["pending", "disputed", "credited", "refunded"]
            .into_iter()
            .enumerate()
        {
            seed_daily(
                &conn,
                "seller",
                "share-a",
                &format!("lot-{i}"),
                20_000 + i as i64,
                payout,
                43_200,
            );
        }
        seed_daily(
            &conn, "seller", "share-a", "lot-none", 20_010, "none", DAILY_FEE,
        );

        let mut statement = conn
            .prepare(
                "SELECT id,amount_units,commission_units,commission_reversed_units,reversed_units,
                    unlocked_units,converted_units,net_amount_units-reversed_units,disputed,
                    source_kind,source_id,date(fulfilled_at),date(unlock_at)
             FROM market_provider_display_income WHERE income_kind='share_daily' ORDER BY id",
            )
            .unwrap();
        let rows = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (1..9)
                        .map(|i| r.get::<_, i64>(i))
                        .collect::<crate::db::Result<Vec<_>>>()?,
                    (9..13)
                        .map(|i| r.get::<_, String>(i))
                        .collect::<crate::db::Result<Vec<_>>>()?,
                ))
            })
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 4);
        let net = DAILY_FEE - 43_200 - 38_880;
        for (i, (id, amounts, source)) in rows.into_iter().enumerate() {
            let day = 20_000 + i as i64;
            let credited = if i == 2 { net } else { 0 };
            let refunded = i == 3;
            assert_eq!(id, format!("lot-{i}:{day}"));
            assert_eq!(
                amounts,
                [
                    DAILY_FEE,
                    38_880,
                    if refunded { 38_880 } else { 0 },
                    if refunded { DAILY_FEE - 38_880 } else { 43_200 },
                    credited,
                    credited,
                    if refunded { 0 } else { net },
                    i64::from(i == 1)
                ]
            );
            assert_eq!(
                source,
                [
                    "share".into(),
                    "share-a".into(),
                    day_text(day + 1),
                    day_text(day + 8)
                ]
            );
        }
    }

    #[test]
    fn finance_includes_a_seller_with_only_daily_subscriptions_and_the_next_payout() {
        let conn = crate::test_support::database().unwrap();
        seed_daily(&conn, "seller", "a", "pending", 20_000, "pending", 43_200);
        seed_daily(&conn, "seller", "a", "credited", 20_001, "credited", 0);
        seed_daily(&conn, "seller", "a", "disputed", 20_002, "disputed", 0);
        seed_daily(&conn, "seller", "a", "returned", 19_999, "refunded", 0);
        let finance = finance_tx(&conn, "seller").unwrap();
        assert!(finance.has_finance_activity);
        let pending = DAILY_FEE - 43_200 - 38_880;
        let credited = DAILY_FEE - 43_200;
        assert_eq!(finance.summary.pending_units, pending);
        assert_eq!(finance.summary.credited_units, credited);
        assert_eq!(finance.summary.restricted_units, credited);
        assert_eq!(finance.summary.gross_earned_units, DAILY_FEE * 3 - 43_200);
        assert_eq!(finance.summary.commission_units, 38_880 + 43_200 * 2);
        assert_eq!(finance.summary.net_earned_units, pending + credited * 2);
        let next = finance.next.unwrap();
        assert_eq!(next.amount_units, pending);
        assert!(next.at.starts_with(&day_text(20_008)));
        let buyer = finance_tx(&conn, "buyer").unwrap();
        assert!(!buyer.has_finance_activity && buyer.next.is_none() && buyer.show_start_selling);
        seed_daily(
            &conn,
            "new",
            "empty",
            "no-income",
            20_000,
            "none",
            DAILY_FEE,
        );
        let new = finance_tx(&conn, "new").unwrap();
        assert!(!new.has_finance_activity && !new.show_start_selling);
    }

    #[test]
    fn daily_cover_has_its_own_income_line_even_when_escrow_was_fully_refunded() {
        let c = crate::test_support::database().unwrap();
        let net = DAILY_FEE * 9 / 10;
        for (lot, day, payout, status, back) in [
            ("full", 20000, "none", "pending", DAILY_FEE),
            ("partial", 20001, "credited", "credited", DAILY_FEE / 2),
            ("lost", 20002, "refunded", "void", DAILY_FEE / 2),
        ] {
            seed_daily(&c, "seller", "a", lot, day, payout, back);
            c.execute(
                "INSERT INTO share_daily_covers SELECT lot_id,day,'seller',?2,43200,?3,settled_ms,
                    CASE WHEN ?3='credited' THEN unlock_ms END FROM share_daily_settlements WHERE lot_id=?1",
                params![lot,back*9/10,status],
            ).unwrap();
        }
        let f = finance_tx(&c, "seller").unwrap();
        assert_eq!(f.summary.net_earned_units, 2 * net);
        assert_eq!(
            (f.summary.credited_units, f.summary.pending_units),
            (net, net)
        );
        let days = days_tx(&c, "seller", None).unwrap();
        assert_schedule(&f, &days);
        assert_eq!(f.next.unwrap().amount_units, net);
        assert_eq!(
            json!(days[2].items[0].arrivals),
            json!([{"date":day_text(20_008),"amountUnits":"388800"}])
        );
        assert!(days[1].arrivals.is_empty());
        assert_eq!(days[0].net_units, 0);
        assert_eq!(days[1].credited_units, net);
        assert_eq!(days[1].items.len(), 2);
        assert_eq!(days[2].pending_units, net);
        assert_eq!(days[2].items[0].kind, "platform_cover");
        assert_eq!(days[2].items[0].commission_units, 0);
        assert!(days_tx(&c, "buyer", None).unwrap().is_empty());
    }

    #[test]
    fn seller_holds_cover_each_frozen_income_once_and_exclude_private_details() {
        use crate::market_finance::{
            active_earning_holds_tx, hold_contract_earnings_tx, record_metered_delivery_tx,
        };
        let c = crate::test_support::database().unwrap();
        let day = 20_001;
        for id in ["waiting", "manual", "declined", "orphan"] {
            seed_daily(&c, "seller", "a", id, day, "disputed", 32_000);
            if id != "orphan" {
                c.execute("INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms,note)
                    VALUES(?1,'sub-'||?1,'buyer',?2,'private-body',1,'internal-note')", params![id,day]).unwrap();
                c.execute("INSERT INTO market_claim_feedback(market,claim_id,seller,problem,deadline_ms,response,reply,note)
                    VALUES('share',?1,'seller','slow',1234,?1,'private-reply','internal-note')", params![id]).unwrap();
            }
        }
        for id in ["order", "check1", "check2"] {
            seed_token(&c, "seller", id, "a", day, "disputed");
            c.execute("INSERT INTO token_market_restrictions(id,order_id,kind,actor,reason,created_ms,review_ms)
                VALUES(?1,?1,'risk','private-actor','internal-cause',1,2)", params![id]).unwrap();
        }
        c.execute_batch("INSERT INTO token_market_claims(order_id,buyer,reason,created_ms)
                VALUES('order','buyer','private-body',1);
            INSERT INTO token_market_restrictions(id,order_id,kind,actor,reason,created_ms,review_ms)
                VALUES('also','order','claim','private-actor','internal-cause',1,2);
            INSERT INTO market_claim_feedback(market,claim_id,seller,problem,deadline_ms,facts_json)
                VALUES('token','order','seller','model',5678,'{\"secret\":1}');").unwrap();
        let at = "2024-10-01T00:00:00Z";
        let end = "2024-10-01T00:00:01Z";
        record_metered_delivery_tx(
            &c, "share", "old", "slice", "buyer", "seller", at, end, 86_400, at,
        )
        .unwrap();
        hold_contract_earnings_tx(&c, "old", "service_missing", at).unwrap();
        hold_contract_earnings_tx(&c, "old", "manual", end).unwrap();

        let f = finance_tx(&c, "seller").unwrap();
        assert_schedule(&f, &days_tx(&c, "seller", None).unwrap());
        assert!(f.upcoming.is_empty() && f.next.is_none());

        let holds = checked_holds(&c, "seller");
        assert_eq!(holds.len(), 7);
        let by_ref = |id: &str| {
            holds
                .iter()
                .find(|h| h["reasonRef"] == id && h["reasonKind"] != "other")
                .unwrap()
        };
        for id in ["waiting", "manual", "declined"] {
            let h = by_ref(id);
            assert_eq!(h["reasonKind"], "claim");
            assert_eq!(h["claimId"], id);
            assert_eq!(h["market"], "share");
            assert_eq!(h["day"], day);
            assert_eq!(h["problem"], "slow");
            assert_eq!(h["heldUnits"], "360000");
            if id == "waiting" {
                assert_eq!(h["stage"], "seller");
                assert_eq!(h["deadlineMs"], 1234);
            } else {
                assert_eq!(h["stage"], "owner");
                assert!(h.get("deadlineMs").is_none());
            }
        }
        let token = by_ref("order");
        assert_eq!(token["market"], "token");
        assert_eq!(token["stage"], "seller");
        assert_eq!(token["label"], "model");
        assert_eq!(token["heldUnits"], "90000");
        assert_eq!(by_ref("a")["reasonKind"], "review");
        assert_eq!(by_ref("a")["lots"], 2);
        assert_eq!(by_ref("a")["heldUnits"], "180000");
        assert!(
            holds
                .iter()
                .any(|h| h["reasonKind"] == "other" && h["heldUnits"] == "360000")
        );
        assert_eq!(by_ref("old")["reasonKind"], "service_missing");
        assert_eq!(by_ref("old")["heldUnits"], "86400");
        for scope in [None, Some("seller")] {
            let admin = active_earning_holds_tx(&c, scope).unwrap();
            assert_eq!(admin.len(), 2);
            assert_eq!(admin[1].reason_kind, "manual");
            assert!(admin.iter().all(|h| h.held_units == 86_400));
        }
        // A disputed payment without a hold record is still a buyer dispute.
        c.execute_batch(
            "SAVEPOINT dispute;
            UPDATE market_provider_earning_holds SET released_at='2024-10-02T00:00:00Z';
            UPDATE market_provider_earning_lots SET held_units=0,disputed=1;",
        )
        .unwrap();
        let dispute = checked_holds(&c, "seller")
            .into_iter()
            .find(|h| h["reasonRef"] == "income")
            .unwrap();
        assert_eq!(dispute["reasonKind"], "dispute");
        assert_eq!(dispute["heldUnits"], "86400");
        c.execute_batch("ROLLBACK TO dispute; RELEASE dispute;")
            .unwrap();
        assert!(checked_holds(&c, "another-seller").is_empty());
        let wire = json!(holds).to_string();
        for field in [
            "buyer",
            "buyer@example.test",
            "private-body",
            "private-reply",
            "private-actor",
            "internal-note",
            "internal-cause",
            "secret",
            "risk",
            "reason\"",
            "actor",
            "note\"",
            "email",
        ] {
            assert!(!wire.contains(field), "seller response contains {field}");
        }

        // Dismissing a claim can leave an independent restriction on the same order.
        c.execute_batch("UPDATE token_market_restrictions SET released_ms=3 WHERE kind='claim';
            UPDATE token_market_claims SET resolution='dismissed',resolved_ms=3 WHERE order_id='order';").unwrap();
        let holds = checked_holds(&c, "seller");
        assert!(!holds.iter().any(|h| h["claimId"] == "order"));
        assert!(
            holds
                .iter()
                .any(|h| h["reasonKind"] == "review" && h["lots"] == 3)
        );
    }

    #[test]
    fn seller_token_days_match_orders_and_share_the_next_credit_day() {
        let c = crate::test_support::database().unwrap();
        for payout in ["pending", "credited", "disputed", "refunded"] {
            seed_token(&c, "seller", payout, "a", 20_001, payout);
        }
        seed_token(&c, "seller", "second", "b", 20_001, "pending");
        seed_token(&c, "other", "unrelated", "c", 20_001, "pending");
        let direct: (i64,i64,i64,i64,i64) = c.query_row(
            "SELECT sum(paid_units),sum(fee_units),
                    sum((payout='pending')*(paid_units-fee_units)),
                    sum((payout='disputed')*(paid_units-fee_units)),
                    sum((payout='credited')*(paid_units-fee_units))
             FROM token_market_orders WHERE seller='seller' AND settled_ms/86400000=20001 AND payout!='refunded'",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).unwrap();
        let finance = finance_tx(&c, "seller").unwrap();
        assert!(finance.has_finance_activity);
        let s = finance.summary;
        assert_eq!(
            (
                s.gross_earned_units,
                s.commission_units,
                s.pending_units,
                s.restricted_units,
                s.credited_units
            ),
            direct
        );
        let days = days_tx(&c, "seller", None).unwrap();
        assert_eq!(days.len(), 1);
        let day = &days[0];
        assert_eq!(day.day, day_text(20_001));
        assert_eq!(day.items.len(), 2);
        assert_eq!(day.items[0].source_id.as_deref(), Some("a"));
        assert_eq!(day.items[0].count, 4);
        let partial = &day.items[0];
        assert_eq!(partial.state, "restricted");
        assert_eq!(partial.restricted_units, 90_000);
        assert_eq!(partial.pending_units, 90_000);
        assert_eq!(partial.credited_units, 90_000);
        assert_eq!(
            json!(partial.arrivals),
            json!([{"date":day_text(20_008),"amountUnits":"90000"}])
        );
        assert_eq!(partial.unlock_at, day.unlock_at);
        assert_eq!(
            partial.restricted_units + partial.pending_units + day.credited_units,
            partial.net_units
        );
        assert_eq!(day.token_units, direct.0 - direct.1);
        assert_eq!(
            (
                day.items.iter().map(|i| i.gross_units).sum::<i64>(),
                day.items.iter().map(|i| i.commission_units).sum::<i64>(),
                day.pending_units,
                day.restricted_units,
                day.credited_units
            ),
            direct
        );
        let next = finance.next.unwrap();
        assert_eq!(next.at, format!("{}T00:00:00Z", day_text(20_008)));
        assert_eq!(next.amount_units, direct.2);
        assert_eq!(day.unlock_at.as_deref(), Some(next.at.as_str()));
        assert!(
            next.at
                .starts_with(&day_text(20_001 + MATURITY_MS / DAY_MS))
        );
        seed_daily(&c, "seller", "a", "same-day", 20_000, "pending", 0);
        seed_daily(&c, "seller", "a", "later", 20_001, "pending", 0);
        assert_eq!(
            finance_tx(&c, "seller").unwrap().next.unwrap().amount_units,
            direct.2 + DAILY_FEE - 43_200
        );
    }

    #[test]
    fn income_days_group_sources_page_by_income_day_and_never_show_other_sellers() {
        let conn = crate::test_support::database().unwrap();
        for day in 20_000..20_031 {
            seed_daily(
                &conn,
                "seller",
                "share-a",
                &format!("day-{day}"),
                day,
                "pending",
                0,
            );
        }
        seed_daily(
            &conn, "seller", "share-a", "expand", 20_030, "pending", 43_200,
        );
        seed_daily(
            &conn,
            "seller",
            "share-b",
            "other-source",
            20_030,
            "pending",
            0,
        );
        seed_token(&conn, "seller", "token-1", "share-token", 20_030, "pending");
        seed_daily(
            &conn,
            "other",
            "share-x",
            "someone-else",
            20_030,
            "pending",
            0,
        );
        conn.execute(
            "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
             VALUES('share-a','pool','client','Blue','codex',-1,0,0,'active','t','2099-01-01T00:00:00Z','t')",[],
        ).unwrap();

        let mut first = days_tx(&conn, "seller", None).unwrap();
        assert_eq!(first.len(), 30);
        let latest = &first[0];
        assert_eq!(latest.day, day_text(20_030));
        assert_eq!(latest.items.len(), 3);
        assert_eq!(latest.share_units, (DAILY_FEE - 43_200) * 3 - 38_880);
        assert_eq!(latest.token_units, 90_000);
        assert_eq!(latest.net_units, latest.share_units + latest.token_units);
        assert_eq!(
            json!(latest.arrivals),
            json!([
                {"date":day_text(20_037),"amountUnits":"90000"},
                {"date":day_text(20_038),"amountUnits":latest.share_units.to_string()}
            ])
        );
        assert_eq!(
            latest.unlock_at,
            Some(format!("{}T00:00:00Z", day_text(20_037)))
        );
        let item = &latest.items[0];
        assert_eq!(item.label.as_deref(), Some("Blue"));
        assert_eq!(
            (
                item.count,
                item.gross_units,
                item.refunded_units,
                item.commission_units
            ),
            (2, DAILY_FEE * 2, 43_200, 43_200 + 38_880)
        );
        assert_eq!(latest.items[1].source_id.as_deref(), Some("share-b"));
        assert!(latest.items[1].label.is_none());
        assert_eq!(latest.items[2].kind, "token_order");
        assert_eq!(days_tx(&conn, "other", None).unwrap()[0].items.len(), 1);
        let second = days_tx(&conn, "seller", Some(&first.last().unwrap().day)).unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].day, day_text(20_000));
        let f = finance_tx(&conn, "seller").unwrap();
        assert_eq!(f.upcoming.len(), 31);
        assert_eq!(f.upcoming[29].amount_units, 388_800 + 90_000);
        assert_eq!(
            f.next.as_ref().unwrap().at,
            format!("{}T00:00:00.000Z", day_text(20_008))
        );
        first.extend(second);
        assert_schedule(&f, &first);
    }
}
