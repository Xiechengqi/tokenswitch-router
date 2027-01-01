//! Client presence notifications run after the presence commit, on the same
//! connection. Only the bell, chat and operator signals share the grouping rule.
use super::*;
use serde_json::{Value, json};

mod share;

pub(super) fn best_effort<T>(result: Result<T, AppError>) -> Option<T> {
    result
        .map_err(|error| tracing::warn!(%error, "Client presence notification failed"))
        .ok()
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Down(&'static str),
    Back(DateTime<Utc>),
    Interrupted,
    Long,
    Stable,
}

fn provider_offline(
    conn: &Connection,
    state: &ClientPresenceScanRow,
    now: DateTime<Utc>,
    presence_floor: DateTime<Utc>,
    enabled: bool,
    cooldown_secs: i64,
    stats: &mut NotificationReconcileStats,
) -> Result<(), AppError> {
    let event_status = offline_notification_status(state.intentional_stop, enabled);
    let episode = state.offline_episode;
    let Some(last_seen) = state.last_heartbeat_at else {
        return Ok(());
    };
    let snapshot = serde_json::json!({
        "installationId": state.installation_id,
        "platform": state.platform,
        "appVersion": state.app_version,
        "ownerEmail": state.owner_email,
        "ownerVerified": state.owner_verified_at.is_some(),
        "countryCode": state.country_code,
        "tunnelSubdomain": state.tunnel_subdomain,
        "registeredAt": state.created_at,
        "lastHeartbeatAt": last_seen,
        "offlineSince": now,
    });
    insert_offline_notification_tx(
        conn,
        &state.installation_id,
        episode,
        event_status,
        snapshot,
        now,
        last_seen.max(presence_floor),
        state.last_offline_event_at,
        cooldown_secs,
    )?;
    if event_status == "pending" {
        stats.offline_events += 1;
    } else if event_status == "suppressed_disabled" {
        stats.suppressed_disabled += 1;
    }

    Ok(())
}

fn provider_recovery(
    conn: &Connection,
    state: &ClientPresenceScanRow,
    first: DateTime<Utc>,
    now: DateTime<Utc>,
    enabled: bool,
) -> Result<(), AppError> {
    // If recovery beat the first provider call, this queued
    // alert must not delay the next outage. A previous
    // episode's clock predates this event and stays intact.
    conn.execute(
        "UPDATE installation_notification_state AS ns
         SET last_offline_event_at=NULL
         WHERE installation_id=?1 AND EXISTS (
             SELECT 1 FROM client_notification_events e
             WHERE e.installation_id=?1 AND e.episode=?2
               AND e.kind='client_offline' AND e.status IN ('pending','batched')
               AND e.occurred_at<=ns.last_offline_event_at
               AND NOT EXISTS (
                   SELECT 1 FROM notification_delivery_items bi
                   JOIN notification_deliveries d ON d.id=bi.batch_id
                   WHERE bi.event_id=e.id AND (d.status='sent' OR d.attempts>0)
               )
         )",
        params![state.installation_id, state.offline_episode],
    )?;
    conn.execute(
        "UPDATE client_notification_events
         SET status='cancelled_recovered', updated_at=?3,
             suppression_reason='client recovered before delivery'
         WHERE installation_id=?1 AND episode=?2
           AND kind='client_offline' AND status='pending'",
        params![
            state.installation_id,
            state.offline_episode,
            now.to_rfc3339()
        ],
    )?;

    if enabled {
        enqueue_client_recovery_tx(conn, state, first, now)?;
    }
    Ok(())
}

// Every edge already has a unique outbox key, including silent observations.
// The extra notice for that edge uses the same key with a :notice suffix.
// An old signal has no count: it can resolve, but never starts a timer.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct History {
    outage_count: u64,
    offline_secs: i64,
    last_heartbeat_at: Option<DateTime<Utc>>,
    continuous_since: Option<DateTime<Utc>>,
    reason: String,
    notified: bool,
}

fn previous_key(s: &ClientPresenceScanRow, change: Change) -> String {
    let (edge, episode) = match change {
        Change::Down(_) => ("recovered", s.offline_episode - 1),
        Change::Stable => ("recovered", s.offline_episode),
        Change::Back(_) | Change::Interrupted | Change::Long => ("offline", s.offline_episode),
    };
    format!("client_presence:{edge}:{}:{episode}", s.installation_id)
}

// One batch of primary-key lookups even if many Clients have reached a deadline.
fn history(conn: &Connection, keys: &[String]) -> Result<HashMap<String, History>, AppError> {
    let mut stmt = conn.prepare(
        "SELECT k.value, o.details_json, EXISTS(
             SELECT 1 FROM operator_alert_signal_outbox n WHERE n.source_event_id=k.value||':notice')
         FROM json_each(?1) k CROSS JOIN operator_alert_signal_outbox o
         WHERE o.source_event_id=k.value")?;
    let rows = stmt.query_map(params![json!(keys).to_string()], |row| {
        let raw: String = row.get(1)?;
        let mut prior: History = serde_json::from_str(&raw).unwrap_or_default();
        prior.notified = row.get(2)?;
        Ok((row.get(0)?, prior))
    })?;
    Ok(rows.collect::<crate::db::Result<_>>()?)
}

pub(super) fn dispatch(
    conn: &Connection,
    changes: Vec<(ClientPresenceScanRow, Change)>,
    now: DateTime<Utc>,
    floor: DateTime<Utc>,
    enabled: bool,
    cooldown: i64,
    stats: &mut NotificationReconcileStats,
    long_ready: impl FnOnce() -> Result<bool, AppError>,
) {
    if changes.is_empty() {
        return;
    }
    let keys: Vec<_> = changes
        .iter()
        .map(|(s, change)| previous_key(s, *change))
        .collect();
    let mut prior = best_effort(history(conn, &keys)).unwrap_or_default();
    // Check grace once, only if an unreported long outage survives deduplication.
    let long_ready = std::cell::LazyCell::new(|| best_effort(long_ready()) == Some(true));
    for ((s, change), key) in changes.into_iter().zip(keys) {
        let history = prior.remove(&key).unwrap_or_default();
        // A brief heartbeat interrupts the continuous outage but does not
        // create a new episode or confirm a recovery.
        if matches!(change, Change::Interrupted) {
            if history.outage_count >= 2 && !history.notified {
                best_effort(conn.execute(
                    "UPDATE operator_alert_signal_outbox SET details_json=json_set(details_json,'$.continuousSince',?2)
                     WHERE source_event_id=?1",
                    params![key,s.last_heartbeat_at.map(|at|at.to_rfc3339())]).map_err(AppError::from));
            }
            continue;
        }
        let stopped = match change {
            Change::Down(_) => s.intentional_stop,
            Change::Back(_) => {
                history.reason == INTENTIONAL_STOP_REASON
                    || best_effort(
                        conn.query_row(
                            "SELECT EXISTS(SELECT 1 FROM client_notification_events
                      WHERE dedupe_key=?1 AND status='suppressed_intentional')",
                            params![format!(
                                "offline:{}:{}",
                                s.installation_id, s.offline_episode
                            )],
                            |r| r.get::<_, bool>(0),
                        )
                        .map_err(AppError::from),
                    )
                    .unwrap_or(s.intentional_stop)
            }
            _ => false,
        };
        let events = decide(s.offline_episode, s.last_recovered_at, change, history, now);
        if events.is_empty() || (matches!(change, Change::Long) && !*long_ready) {
            continue;
        }
        let counts = if !stopped && events.iter().any(Event::needs_impact) {
            best_effort(impact(conn, &s.installation_id, now))
        } else {
            None
        };
        // A failing destination must not prevent the other destinations.
        let write = || -> Result<(), AppError> {
            let tx = conn
                .is_autocommit()
                .then(|| conn.transaction_with_behavior(TransactionBehavior::Immediate))
                .transpose()?;
            let db = tx.as_deref().unwrap_or(conn);
            match change {
                Change::Down(_) => {
                    best_effort(provider_offline(
                        db, &s, now, floor, enabled, cooldown, stats,
                    ));
                }
                Change::Back(first) => {
                    best_effort(provider_recovery(db, &s, first, now, enabled && !stopped));
                }
                _ => {}
            }
            if stopped {
                best_effort(enqueue_client_presence_operator_signal_tx(
                    db,
                    &s.installation_id,
                    s.offline_episode,
                    if matches!(change, Change::Down(_)) {
                        "firing"
                    } else {
                        "resolved"
                    },
                    INTENTIONAL_STOP_REASON,
                    &s.platform,
                    &s.app_version,
                    s.tunnel_subdomain.as_deref(),
                    s.last_heartbeat_at.map(|at| at.to_rfc3339()).as_deref(),
                    now,
                ));
            } else {
                for event in events {
                    event.emit(db, &s, now, counts.as_ref());
                }
            }
            if let Some(tx) = tx {
                tx.commit()?;
            }
            Ok(())
        };
        best_effort(write());
    }
}

struct Event {
    phase: &'static str,
    reason: &'static str,
    episode: i64,
    count: u64,
    seconds: i64,
}

pub(super) fn long_offline(since: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - since >= Duration::seconds(crate::notification_kinds::CLIENT_LONG_OFFLINE_SECS)
}

// The only grouping decision. Once reopened, an incident stays open through
// both kinds of silent updates until a full hour of confirmed recovery.
fn decide(
    episode: i64,
    last_recovered_at: Option<DateTime<Utc>>,
    change: Change,
    prior: History,
    now: DateTime<Utc>,
) -> Vec<Event> {
    let mut count = prior.outage_count;
    let mut seconds = prior.offline_secs;
    let mut events = Vec::new();
    let elapsed = last_recovered_at.is_some_and(|at| {
        now - at >= Duration::seconds(crate::notification_kinds::CLIENT_STABLE_SECS)
    });
    if matches!(change, Change::Stable | Change::Down(_)) && elapsed {
        if count >= 2 && !prior.notified {
            events.push(Event {
                phase: "stable",
                reason: "stable_heartbeats",
                episode: episode - i64::from(matches!(change, Change::Down(_))),
                count,
                seconds,
            });
        }
        count = 0;
        seconds = 0;
    }
    match change {
        Change::Stable | Change::Interrupted => {}
        Change::Down(reason) => {
            if prior.notified || last_recovered_at.is_none() {
                count = 0;
                seconds = 0;
            }
            count = count.saturating_add(1);
            let phase = match count {
                1 => "offline",
                2 => "again",
                _ => "update",
            };
            events.push(Event {
                phase,
                reason,
                episode,
                count,
                seconds,
            });
        }
        Change::Back(first) => {
            let duration = prior
                .last_heartbeat_at
                .map_or(0, |t| (first - t).num_seconds().max(0));
            events.push(Event {
                phase: if count >= 2 { "watching" } else { "recovered" },
                reason: "stable_heartbeats",
                episode,
                count,
                seconds: seconds.saturating_add(duration),
            });
        }
        Change::Long => {
            let since = prior.continuous_since.or(prior.last_heartbeat_at);
            if count >= 2 && !prior.notified && since.is_some_and(|at| long_offline(at, now)) {
                events.push(Event {
                    phase: "long",
                    reason: "heartbeat_timeout",
                    episode,
                    count,
                    seconds,
                });
            }
        }
    }
    events
}

impl Event {
    fn needs_impact(&self) -> bool {
        matches!(self.phase, "offline" | "again" | "long")
    }

    fn emit(
        &self,
        conn: &Connection,
        s: &ClientPresenceScanRow,
        now: DateTime<Utc>,
        impact: Option<&Value>,
    ) {
        let id = &s.installation_id;
        let label = s
            .tunnel_subdomain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        let resolved = matches!(self.phase, "stable" | "recovered");
        let online = resolved || self.phase == "watching";
        let notify = !matches!(self.phase, "watching" | "update");
        let transition = if resolved { "resolved" } else { "firing" };
        let edge = if online { "recovered" } else { "offline" };
        let suffix = if matches!(self.phase, "long" | "stable") {
            ":notice"
        } else {
            ""
        };
        let key = format!("{edge}:{id}:{}{suffix}", self.episode);
        let mut facts = json!({
            "installationId":id,"clientLabel":label,"episode":self.episode,
            "state":if resolved {"stable_heartbeats"} else if online {"watching"} else {"offline"},
            "reason":self.reason,"platform":s.platform,"appVersion":s.app_version,
            "lastHeartbeatAt":s.last_heartbeat_at.map(|t|t.to_rfc3339()),"occurredAt":now,
            "presenceEvent":self.phase,"outageCount":self.count,"offlineSecs":self.seconds,
        });
        // Renters can read chat. Only the bell and operator alert get Share counts.
        let render = |facts: &Value| {
            crate::notification_compose::alert_copy("client_offline", "", transition, facts)
        };
        let chat_copy = render(&facts);
        let private_copy = impact.filter(|_| self.needs_impact()).map(|counts| {
            facts["impact"] = counts.clone();
            render(&facts)
        });
        let copy = private_copy.as_ref().unwrap_or(&chat_copy);
        best_effort(enqueue_operator_alert_signal_tx(
            conn,
            &format!("client_presence:{key}"),
            &format!("client_offline:client:{id}"),
            transition,
            "client_offline",
            "client",
            Some(id),
            crate::notification_kinds::severity_for_level(crate::notification_kinds::level_for(
                "client_offline",
            )),
            &copy.title_en,
            &copy.summary_en,
            facts,
            now,
        ));
        if !notify {
            return;
        }
        let kind = if online {
            "client_recovered"
        } else {
            "client_offline"
        };
        best_effort(crate::user_notifications::client_notice_tx(
            conn,
            id,
            kind,
            &format!("{}{suffix}", self.episode),
            Some(copy),
            now,
        ));
        if self.phase != "recovered"
            && s.owner_verified_at.is_some()
            && let Some(owner) = s
                .owner_email
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            best_effort(chat(conn, s, owner, &key, kind, &chat_copy, now));
        }
    }
}

fn chat(
    conn: &Connection,
    s: &ClientPresenceScanRow,
    owner: &str,
    key: &str,
    kind: &str,
    copy: &crate::notification_compose::AlertCopy,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let id = &s.installation_id;
    let room = client_chat::ensure_room_for_verified_owner_tx(conn, id, owner, now)?;
    let label: String = conn.query_row(
        "SELECT client_label_snapshot FROM chat_rooms WHERE id=?1",
        params![room],
        |row| row.get(0),
    )?;
    let mut payload =
        json!({"clientLabel":label,"summary":{"en":copy.summary_en,"zh":copy.summary_zh}});
    if kind == "client_offline" {
        payload["lastHeartbeatAt"] = json!(s.last_heartbeat_at.map(|at| at.to_rfc3339()));
        payload["confirmedOfflineAt"] = now.to_rfc3339().into();
    }
    client_chat::enqueue_client_system_event_tx(
        conn,
        id,
        "client_presence",
        key,
        kind,
        payload,
        &[],
        &now.to_rfc3339(),
    )
}

// Count each Share once per category. Only the active-seat partial index lacks
// a share_id prefix, so read it once, independently of the outer Share count.
fn impact(c: &Connection, id: &str, now: DateTime<Utc>) -> Result<Value, AppError> {
    use crate::share_daily::views::ACTIVE_OFFER;
    use client_subdomain_change::{LIVE_DAILY, LIVE_SEAT};
    let public = crate::share_market::publicly_listed_sql("s");
    Ok(c.query_row(&format!(
        "SELECT count(*),
            count(*) FILTER (WHERE s.share_status='active' AND s.expires_at>?2
                AND (s.enabled_claude OR s.enabled_codex OR s.enabled_gemini)),
            count(*) FILTER (WHERE EXISTS(
                SELECT 1 FROM share_market_listings listing WHERE listing.share_id=s.share_id
                  AND listing.deleted_at IS NULL AND {public})
                OR EXISTS(SELECT 1 FROM share_daily_offers WHERE share_id=s.share_id
                  AND status!='closed' AND {ACTIVE_OFFER})),
            count(*) FILTER (WHERE EXISTS(
                SELECT 1 FROM share_daily_subscriptions WHERE share_id=s.share_id
                  AND installation_id=?1 AND {LIVE_DAILY})
                OR s.share_id IN (SELECT share_id FROM share_market_subscriptions
                   INDEXED BY idx_share_market_active_renter_share WHERE {LIVE_SEAT} AND installation_id=?1))
         FROM shares s INDEXED BY idx_shares_installation_id
         WHERE s.installation_id=?1 AND s.share_status!='deleted'"),
        params![id,now.to_rfc3339()],|r| Ok(json!({"total":r.get::<_,i64>(0)?,
            "accepting":r.get::<_,i64>(1)?,"listed":r.get::<_,i64>(2)?,"rented":r.get::<_,i64>(3)?})))?)
}
