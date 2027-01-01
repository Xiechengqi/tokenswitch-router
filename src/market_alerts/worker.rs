//! The sixty-second scanner. Each round costs one indexed existence query
//! when nobody waits for anything; matching itself reuses the exact catalog
//! projections the shop pages render, never a parallel copy of their rules.
use super::*;
use crate::ServerState;
use crate::online_client_market::ListingViewer;
use crate::share_daily::orders::Buyer;
use std::time::Duration;

const ROUND_SECS: u64 = 60;

pub(crate) fn start(state: ServerState) {
    let health = state.metrics.run_health.clone();
    health.spawn_loop("Market alert scanner", async move {
        let mut interval = tokio::time::interval(Duration::from_secs(ROUND_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = round(&state).await {
                tracing::warn!(error = %error, "market alert scan round failed");
            }
        }
    });
}

/// True when this buyer could order right now, by the same projection the
/// token market's public catalog endpoint serves.
/// Price is cents per 30 days where one scalar price exists; token pricing
/// is usage-based, so a token match never carries one.
pub(crate) type Match = (bool, Option<i64>, bool);

pub(crate) async fn token_available(state: &ServerState, criteria: &Criteria) -> Result<Match> {
    let miss = || Ok((false, None, false));
    let catalog = crate::token_market::control::cached_catalog(state).await?;
    if catalog["enabled"].as_bool() != Some(true) || catalog["open"].as_bool() != Some(true) {
        return miss();
    }
    let Criteria::Token { model } = criteria else {
        return miss();
    };
    let Some(models) = catalog["models"].as_array() else {
        return miss();
    };
    Ok((
        models.iter().any(|row| {
            row["available"].as_i64().unwrap_or(0) > 0
                && match model {
                    Some(model) => row["model"].as_str() == Some(model.as_str()),
                    None => true,
                }
        }),
        None,
        false,
    ))
}

/// The shop's grouping rule, copied from `family()` in
/// `frontend/components/market/daily/model.ts`: a known identity category
/// wins, otherwise the raw provider type is the family.
pub(crate) fn share_item_family(item: &Value) -> &str {
    match item["providerIdentity"]["category"].as_str() {
        Some(category) if category != "unknown" => category,
        _ => item["providerType"].as_str().unwrap_or(""),
    }
}

/// True when the share catalog holds at least one offer this buyer could
/// purchase right now: nothing blocks it, it is not their own, they have no
/// live subscription on it, and the whole/quota shape matches the criteria.
/// The wanted amount is part of the projection, so `blockedReason` already
/// answers "could buy this much here".
pub(crate) fn share_available_tx(
    c: &Connection,
    buyer: &Buyer,
    criteria: &Criteria,
    ts: i64,
) -> Result<Match> {
    let Criteria::Share {
        whole,
        daily_usd,
        provider,
    } = criteria
    else {
        return Ok((false, None, false));
    };
    let wanted = daily_usd.unwrap_or(0);
    // The catalog's own provider parameter knows raw provider types only; the
    // condition is a family, so filtering happens here by the shop's rule.
    let catalog = crate::share_daily::views::catalog(c, Some(buyer), wanted, None, ts)?;
    if catalog["rentalsPaused"] == true {
        return Ok((false, None, false));
    }
    let Some(items) = catalog["items"].as_array() else {
        return Ok((false, None, false));
    };
    // The lowest price follows the shop's own rule for it.
    let mut open = Vec::new();
    for item in items {
        let buyable = item["blockedReason"].is_null()
            && item["own"].as_bool() == Some(false)
            && item["subscriptionId"].is_null()
            && item["whole"].as_bool() == Some(*whole)
            && provider
                .as_deref()
                .is_none_or(|provider| share_item_family(item) == provider);
        if buyable {
            open.push(item);
        }
    }
    let lowest = crate::market_guide::lowest(&open).map(|price| price.cents);
    Ok((!open.is_empty(), lowest, false))
}

/// True when the client shop holds at least one listing this viewer could
/// rent or trial immediately, by the same action the shop's rent button uses.
pub(crate) async fn client_available(
    state: &ServerState,
    viewer: ListingViewer,
    criteria: &Criteria,
) -> Result<Match> {
    let value = crate::online_client_market::listings_value_for_viewer(state, viewer).await?;
    Ok(client_matches(&value, criteria))
}

/// The pure half of client matching, so one buyer's catalog answer can serve
/// every one of their alerts in a round.
pub(crate) fn client_matches(value: &Value, criteria: &Criteria) -> Match {
    let Criteria::Client { continent, country } = criteria else {
        return (false, None, false);
    };
    if value["rentalsPaused"] == true {
        return (false, None, false);
    }
    let Some(listings) = value["listings"].as_array() else {
        return (false, None, false);
    };
    let inside = |item: &Value| {
        let code = item["country"].as_str().unwrap_or("");
        if let Some(country) = country {
            code.eq_ignore_ascii_case(country)
        } else if let Some(continent) = continent {
            continent_for_country(code) == continent.as_str()
        } else {
            true
        }
    };
    let stock =
        crate::online_client_market::rental_stock(listings.iter().filter(|item| inside(item)));
    if stock.available > 0 {
        (true, stock.from_cents, stock.approval)
    } else {
        (false, None, false)
    }
}

/// Voucher criteria match the total face stock the buyer could purchase now.
/// With no amount any purchasable card is enough; with one, stock may be
/// split across sellers because the buyer can place several orders.
pub(crate) fn voucher_matches(total_minor: i64, criteria: &Criteria) -> Match {
    let Criteria::Voucher { amount_usd } = criteria else {
        return (false, None, false);
    };
    let needed = amount_usd.map_or(1, |amount| amount.saturating_mul(100));
    (total_minor >= needed, None, false)
}

async fn voucher_stock(state: &ServerState, user: &str) -> Result<i64> {
    let admins = state.dynamic.read().await.admin_emails.clone();
    let time = crate::market_wallet::now();
    let c = state.store.conn.lock().await;
    crate::market_vouchers::purchasable_face_minor_tx(
        &c,
        user,
        state.config.router_owner_email.as_deref(),
        &admins,
        &time,
    )
}

async fn voucher_available(state: &ServerState, user: &str, criteria: &Criteria) -> Result<Match> {
    Ok(voucher_matches(voucher_stock(state, user).await?, criteria))
}

pub(crate) async fn available(state: &ServerState, alert: &Alert, email: &str) -> Result<bool> {
    Ok(probe(state, alert, email).await?.0)
}

async fn probe(state: &ServerState, alert: &Alert, email: &str) -> Result<Match> {
    match alert.market.as_str() {
        "token" => token_available(state, &alert.criteria).await,
        "share" => {
            let buyer = Buyer {
                id: alert.user_id.clone(),
                email: email.trim().to_ascii_lowercase(),
            };
            let ts = now();
            let c = state.store.conn.lock().await;
            share_available_tx(&c, &buyer, &alert.criteria, ts)
        }
        "client" => {
            client_available(
                state,
                ListingViewer {
                    user_id: alert.user_id.clone(),
                    email: email.trim().to_ascii_lowercase(),
                },
                &alert.criteria,
            )
            .await
        }
        "voucher" => voucher_available(state, &alert.user_id, &alert.criteria).await,
        _ => Ok((false, None, false)),
    }
}

pub(crate) struct Pending {
    pub alert: Alert,
    pub email: String,
}

/// Sweep expired rows once per round, before paging.
pub(crate) fn retire_expired(c: &Connection, ts: i64) -> Result<()> {
    c.execute(
        "UPDATE market_alerts SET status='expired' WHERE status='active' AND expires_ms<=?1",
        params![ts],
    )?;
    Ok(())
}

/// One page of active alerts after `after` (a created_ms,id cursor), oldest
/// first. Only users who still exist, are active and have a verified email
/// take part in matching; everyone else is skipped by the join, so a disabled
/// account silently stops scanning rather than erroring every round.
pub(crate) fn load_due(c: &Connection, after: Option<(i64, &str)>) -> Result<Vec<Pending>> {
    let (created_ms, id) = after.unwrap_or((-1, ""));
    // Every column carries its table name: unqualified `id`/`status` exist in
    // both tables of the join and SQLite refuses them as ambiguous.
    rows(
        c,
        &format!(
            "SELECT {ALERT_ROW_JOINED}, users.email_normalized FROM market_alerts
             JOIN users ON users.id=market_alerts.user_id
             WHERE market_alerts.status='active' AND users.status='active' AND users.email_verified_at IS NOT NULL
               AND (market_alerts.created_ms, market_alerts.id) > (?1, ?2)
             ORDER BY market_alerts.created_ms, market_alerts.id LIMIT {SCAN_BATCH}"
        ),
        params![created_ms, id],
        |r| {
            Ok(Pending {
                alert: alert_row(r)?,
                email: r.get::<_, String>(10)?,
            })
        },
    )
}

/// One round: expire, then match. Anything active shares one cheap indexed
/// scan query; each alert then matches outside the database lock and writes
/// back in its own short transaction, so no alert can stall the others.
/// Paging walks the whole table by a (created_ms,id) cursor, so alerts beyond
/// the first page are not starved no matter how many people wait.
async fn round(state: &ServerState) -> Result<()> {
    let ts = now();
    {
        let c = state.store.conn.lock().await;
        let waiting: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_alerts WHERE status='active')",
            [],
            |r| r.get(0),
        )?;
        if !waiting {
            return Ok(());
        }
        retire_expired(&c, ts)?;
    }
    // Token availability is buyer-independent and one buyer's client catalog
    // serves all of their alerts: both are cached for the round.
    let mut token_cache: std::collections::HashMap<String, bool> = Default::default();
    let mut client_cache: std::collections::HashMap<String, std::sync::Arc<Value>> =
        Default::default();
    let mut voucher_cache: std::collections::HashMap<String, i64> = Default::default();
    let mut cursor: Option<(i64, String)> = None;
    loop {
        let due: Vec<Pending> = {
            let c = state.store.conn.lock().await;
            load_due(&c, cursor.as_ref().map(|(ms, id)| (*ms, id.as_str())))?
        };
        if due.is_empty() {
            return Ok(());
        }
        cursor = due
            .last()
            .map(|pending| (pending.alert.created_ms, pending.alert.id.clone()));
        for pending in due {
            if let Err(error) = scan_one(
                state,
                &pending,
                ts,
                &mut token_cache,
                &mut client_cache,
                &mut voucher_cache,
            )
            .await
            {
                tracing::warn!(alert = %pending.alert.id, error = %error, "market alert scan item failed");
            }
        }
    }
}

async fn scan_one(
    state: &ServerState,
    pending: &Pending,
    ts: i64,
    token_cache: &mut std::collections::HashMap<String, bool>,
    client_cache: &mut std::collections::HashMap<String, std::sync::Arc<Value>>,
    voucher_cache: &mut std::collections::HashMap<String, i64>,
) -> Result<()> {
    let alert = &pending.alert;
    let found = match alert.market.as_str() {
        "token" => {
            if let Some(matched) = token_cache.get(&alert.criteria_key) {
                (*matched, None, false)
            } else {
                let found = token_available(state, &alert.criteria).await?;
                token_cache.insert(alert.criteria_key.clone(), found.0);
                found
            }
        }
        "client" => {
            // One buyer may wait for several regions; their catalog answer is
            // the same projection for all of them, so fetch it once a round.
            let catalog = match client_cache.get(&alert.user_id) {
                Some(catalog) => catalog.clone(),
                None => {
                    let viewer = ListingViewer {
                        user_id: alert.user_id.clone(),
                        email: pending.email.trim().to_ascii_lowercase(),
                    };
                    let value = std::sync::Arc::new(
                        crate::online_client_market::listings_value_for_viewer(state, viewer)
                            .await?,
                    );
                    client_cache.insert(alert.user_id.clone(), value.clone());
                    value
                }
            };
            client_matches(&catalog, &alert.criteria)
        }
        "voucher" => {
            // One buyer's public stock total serves both their any-card alert
            // and every amount they are waiting for.
            let total = match voucher_cache.get(&alert.user_id) {
                Some(total) => *total,
                None => {
                    let total = voucher_stock(state, &alert.user_id).await?;
                    voucher_cache.insert(alert.user_id.clone(), total);
                    total
                }
            };
            voucher_matches(total, &alert.criteria)
        }
        _ => probe(state, alert, &pending.email).await?,
    };
    let c = state.store.conn.lock().await;
    atomic(&c, |c| writeback_tx(c, alert, found, ts))
}

/// The scan writeback, one alert in one transaction. A miss clears any
/// earlier match; a first match only arms the debounce; a second consecutive
/// match ends the alert and queues its single notification atomically with
/// that state change.
pub(crate) fn writeback_tx(c: &Connection, alert: &Alert, found: Match, ts: i64) -> Result<()> {
    let (matched, lowest_cents, needs_approval) = found;
    // The row may have been cancelled while matching ran outside the lock.
    let live: Option<(String, Option<i64>)> = c
        .query_row(
            "SELECT status, matched_ms FROM market_alerts WHERE id=?1",
            params![alert.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((status, matched_ms)) = live else {
        return Ok(());
    };
    if status != "active" {
        return Ok(());
    }
    // The site owner can pause rentals after the catalog was read.
    if !matched
        || (matches!(alert.market.as_str(), "share" | "client")
            && crate::market_payments::rentals_paused_tx(c)?)
        || (alert.market == "token"
            && !crate::token_market::buyer_open_tx(c, &alert.user_id).unwrap_or(false))
    {
        if matched_ms.is_some() {
            c.execute(
                "UPDATE market_alerts SET matched_ms=NULL WHERE id=?1",
                params![alert.id],
            )?;
        }
        return Ok(());
    }
    if matched_ms.is_none() {
        c.execute(
            "UPDATE market_alerts SET matched_ms=?2 WHERE id=?1",
            params![alert.id, ts],
        )?;
        return Ok(());
    }
    let changed = c.execute(
        "UPDATE market_alerts SET status='notified', notified_ms=?2 WHERE id=?1 AND status='active'",
        params![alert.id, ts],
    )?;
    if changed != 1 {
        return Ok(());
    }
    let mut payload = json!({
        "market": alert.market,
        "alertId": alert.id,
        "criteria": alert.criteria_json,
        "link": deep_link(&alert.market, &alert.criteria),
    });
    // The notification tells the cheapest match for the wanted shape, since
    // the criteria deliberately carry no price cap of their own.
    if let Some(cents) = lowest_cents {
        payload["lowestPrice"] = json!(format!("${}.{:02}", cents / 100, cents % 100));
    }
    if needs_approval {
        payload["needsApproval"] = json!(true);
    }
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        &alert.user_id,
        "market_alert_matched",
        "market_alert",
        &alert.id,
        &format!("market_alert:{}", alert.id),
        payload,
        &time(ts)?,
    )
}
