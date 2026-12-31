//! Only an installation's authenticated tunnel requests and its own ingress
//! replies can change its clock. Public request headers are never samples.
//! Only issuedAtMs changes. The Client still checks the same replay window
//! against its own clock. Readers and writers wait for in-memory updates.
//! If the sample lock is poisoned, signing falls back to Router time.
use std::{collections::HashMap, sync::Mutex};

use chrono::Utc;

use crate::{
    alerting::models::{AlertCondition, AlertConditions},
    metrics::models::ClientMetricsItem,
};

pub(crate) const KIND: &str = "client_entry_failing";
const ENTRY_FAILURE_SECS: i64 = 600;

pub(crate) const LIMIT: usize = 4096;
const WINDOW_MS: i64 = 5 * 60 * 1000;

#[derive(Default)]
pub(crate) struct ClientClock {
    samples: Mutex<HashMap<String, Samples>>,
    entries: Mutex<HashMap<String, Entry>>,
}

#[derive(Default)]
struct Samples {
    latest: i64,
    reset_at: i64,
    // (Router receipt time, Client minus Router). Keep only possible maxima.
    values: Vec<(i64, i64)>,
}

impl ClientClock {
    pub(crate) fn record_tunnel(&self, id: &str, client_ms: i64, received_ms: i64) {
        self.record(id, client_ms, received_ms, false);
    }

    pub(crate) fn record_rejection(&self, id: &str, reason: &str, server_ms: Option<i64>) {
        if matches!(reason, "expired" | "future_timestamp")
            && let Some(time) = server_ms
        {
            self.record(id, time, Utc::now().timestamp_millis(), true);
        }
    }

    // Direct management and interrupt requests have their own error responses.
    pub(crate) fn observe_response(&self, id: &str, response: &reqwest::Response) {
        use crate::ingress_context::{
            INTERNAL_INGRESS_ERROR_HEADER, INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
        };
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return;
        }
        let header = |name| response.headers().get(name)?.to_str().ok();
        if let Some(reason) = header(INTERNAL_INGRESS_ERROR_HEADER) {
            self.record_rejection(
                id,
                reason.trim(),
                header(INTERNAL_INGRESS_SERVER_TIME_MS_HEADER).and_then(|s| s.parse().ok()),
            );
        }
    }

    fn record(&self, id: &str, client_ms: i64, received_ms: i64, reset: bool) {
        if id.is_empty()
            || client_ms <= 0
            || received_ms <= 0
            || client_ms.abs_diff(received_ms) > crate::store::SIGNED_REQUEST_MAX_SKEW_MS as u64
        {
            return;
        }
        let Some(mut map) = self.samples.lock().ok() else {
            return;
        };
        if map.len() >= LIMIT
            && !map.contains_key(id)
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.latest)
                .map(|(id, _)| id.clone())
        {
            map.remove(&oldest);
        }
        let s = map.entry(id.to_owned()).or_default();
        if reset {
            s.values.clear();
            s.latest = received_ms;
            s.reset_at = received_ms;
        } else if received_ms <= s.reset_at {
            // A tunnel request queued on the database before a newer reply.
            return;
        }
        let offset = client_ms - received_ms;
        s.latest = s.latest.max(received_ms);
        s.values.retain(|&(at, value)| {
            at >= s.latest - WINDOW_MS && (at > received_ms || value > offset)
        });
        if !s
            .values
            .iter()
            .any(|&(at, value)| at >= received_ms && value >= offset)
        {
            s.values.push((received_ms, offset));
        }
    }

    pub(crate) fn offset(&self, id: &str, now: i64) -> Option<i64> {
        let map = self.samples.lock().ok()?;
        map.get(id)?
            .values
            .iter()
            .filter(|(at, _)| *at <= now && now.abs_diff(*at) <= WINDOW_MS as u64)
            .map(|(_, value)| *value)
            .max()
    }

    fn at(&self, id: &str, now: i64) -> i64 {
        self.offset(id, now)
            .filter(|offset| offset.unsigned_abs() > 2_000)
            .and_then(|offset| now.checked_add(offset))
            .filter(|time| *time > 0)
            .unwrap_or(now)
    }

    pub(crate) fn issued_at_ms(&self, id: &str) -> i64 {
        self.at(id, Utc::now().timestamp_millis())
    }
}

#[derive(Default)]
struct Entry {
    failure: Option<(i64, &'static str)>,
    success: Option<i64>,
}

impl ClientClock {
    pub(crate) fn record_probe(&self, id: &str, reason: &'static str, now: i64) {
        let failed = match reason {
            "public_probe_failed_backend_reachable"
            | "probe_failure_confirmed"
            | "route_offline"
            | "route_reconnecting" => true,
            "probe_succeeded" => false,
            _ => return,
        };
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let entry = entries.entry(id.to_owned()).or_default();
        if failed {
            let since = entry.failure.map_or(now, |(start, _)| start);
            entry.failure = Some((since, reason));
        } else {
            entry.failure = None;
            entry.success = Some(now);
        }
    }

    /// Current unsuccessful streak (Unix seconds, last conclusive reason),
    /// including the first ten minutes. Wait for alert sampling so contention
    /// cannot hide an ongoing failure from the Client market.
    pub(crate) fn entry_failure(&self, installation_id: &str) -> Option<(i64, &'static str)> {
        self.entries.lock().ok()?.get(installation_id)?.failure
    }

    pub(crate) fn describe(&self, client: &mut ClientMetricsItem, now_ms: i64) {
        client.clock_offset_ms = self.offset(&client.installation_id, now_ms);
        client.entry_failing_since =
            if client.entry_enabled && client.monitoring_enabled && client.status == "online" {
                self.entry_failure(&client.installation_id)
                    .map(|(since, _)| since)
            } else {
                None
            };
    }

    pub(crate) fn add_conditions(
        &self,
        conditions: &mut AlertConditions,
        clients: Option<&[ClientMetricsItem]>,
        now: i64,
    ) {
        let (Some(clients), Ok(mut entries)) = (clients, self.entries.lock()) else {
            conditions.unavailable_kinds.insert(KIND.into());
            return;
        };
        let watched: std::collections::HashSet<_> = clients
            .iter()
            .filter(|c| c.monitoring_enabled && c.entry_enabled && c.status != "offline")
            .map(|c| c.installation_id.as_str())
            .collect();
        entries.retain(|id, _| watched.contains(id.as_str()));
        for client in clients {
            let id = &client.installation_id;
            if !watched.contains(id.as_str()) {
                continue;
            }
            let fingerprint = format!("{KIND}:client:{id}");
            let Some(entry) = entries.get(id).filter(|_| client.status == "online") else {
                conditions.unavailable.insert(fingerprint);
                continue;
            };
            if let Some((since, reason)) = entry.failure
                && now.saturating_sub(since) >= ENTRY_FAILURE_SECS
            {
                let category = if matches!(reason, "route_offline" | "route_reconnecting") {
                    "tunnel"
                } else {
                    "entry"
                };
                conditions.firing.push(AlertCondition {
                    fingerprint,
                    scope: "metrics".into(),
                    kind: KIND.into(),
                    entity_kind: "client".into(),
                    entity_id: Some(id.clone()),
                    severity: "warning".into(),
                    title: "Client online but unreachable".into(),
                    message: "The Client console is unreachable despite heartbeats.".into(),
                    details: serde_json::json!({
                        "name": client_name(&client.client_label),
                        "failedSecs": now.saturating_sub(since),
                        "reason": category,
                    }),
                });
            } else if let Some(success) = entry.success {
                // A success followed by a new failure between samples still
                // closes the previous incident.
                conditions.recovered_at.insert(fingerprint, success);
            } else {
                conditions.unavailable.insert(fingerprint);
            }
        }
    }
}

// Only the Client subdomain is suitable for alert copy.
pub(crate) fn client_name(label: &str) -> &str {
    crate::metrics::alert_label(label)
        .filter(|name| {
            name.len() <= crate::namespace::DNS_LABEL_MAX_LEN
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .unwrap_or("Client")
}

#[cfg(test)]
mod entry_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn best_sample_expires_individually_and_is_private_to_installation() {
        let clock = ClientClock::default();
        clock.record_tunnel("a", NOW - 11_200, NOW);
        clock.record_tunnel("a", NOW + 20_000 - 12_000, NOW + 20_000);
        assert_eq!(clock.offset("a", NOW + 30_000), Some(-11_200));
        assert_eq!(clock.offset("b", NOW + 30_000), None);
        assert_eq!(clock.offset("a", NOW + 300_001), Some(-12_000));
        assert_eq!(clock.at("a", NOW + 320_001), NOW + 320_001);
    }

    #[test]
    fn signing_thresholds_and_invalid_observations() {
        for delta in [-60_000, -2_001, -2_000, 0, 2_000, 2_001, 60_000] {
            let clock = ClientClock::default();
            clock.record_tunnel("a", NOW + delta, NOW);
            for invalid in [NOW + 60_001, NOW - 60_001, i64::MAX, i64::MIN, 0] {
                clock.record_tunnel("a", invalid, NOW);
                clock.record("a", invalid, NOW, true);
            }
            assert_eq!(clock.offset("a", NOW), Some(delta));
            assert_eq!(
                clock.at("a", NOW),
                if delta.abs() <= 2_000 {
                    NOW
                } else {
                    NOW + delta
                }
            );
        }
        let clock = ClientClock::default();
        clock.record_tunnel("a", i64::MAX, i64::MAX - 5_000);
        assert_eq!(clock.at("a", i64::MAX), i64::MAX);
    }

    #[test]
    fn an_authoritative_reply_discards_even_a_better_queued_tunnel_sample() {
        let clock = ClientClock::default();
        clock.record_tunnel("a", NOW + 40_000, NOW);
        clock.record("a", NOW + 100, NOW + 100, true);
        clock.record_tunnel("a", NOW + 40_050, NOW + 50);
        assert_eq!(clock.offset("a", NOW + 101), Some(0));
    }

    #[test]
    fn poisoned_clock_falls_back_to_router_time() {
        let clock = ClientClock::default();
        clock.record_tunnel("a", NOW - 11_200, NOW);
        assert_eq!(clock.at("a", NOW), NOW - 11_200);
        let _ = std::panic::catch_unwind(|| {
            let _guard = clock.samples.lock().unwrap();
            panic!("poison clock");
        });
        assert!(clock.samples.is_poisoned());
        clock.record_tunnel("a", NOW, NOW);
        assert_eq!(clock.at("a", NOW), NOW);
    }

    #[test]
    fn concurrent_reads_and_writes_always_use_the_client_offset() {
        const THREADS: usize = 8;
        let clock = ClientClock::default();
        let start = std::sync::Barrier::new(THREADS);
        clock.record_tunnel("a", NOW - 11_200, NOW);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..1_000 {
                        clock.record_tunnel("a", NOW - 11_200, NOW);
                        assert_eq!(clock.at("a", NOW), NOW - 11_200);
                        clock.record_probe("a", "route_offline", 100);
                        assert_eq!(clock.entry_failure("a"), Some((100, "route_offline")));
                    }
                });
            }
        });
    }

    #[test]
    fn bounded_by_last_observation() {
        let clock = ClientClock::default();
        for id in 0..LIMIT {
            clock.record_tunnel(&id.to_string(), NOW, NOW + id as i64);
        }
        clock.record_tunnel("0", NOW, NOW + 5_000);
        clock.record_tunnel("next", NOW, NOW + 5_001);
        assert_eq!(clock.offset("1", NOW + 5_002), None);
        assert_eq!(clock.offset("0", NOW + 5_002), Some(0));
        assert_eq!(clock.samples.lock().unwrap().len(), LIMIT);
    }

    #[test]
    fn receipt_precedes_the_database_wait_and_recording_follows_nonce_consumption() {
        let store = include_str!("store.rs");
        for (method, verify) in [
            ("issue_lease_unboxed", "verify_issue_lease_request("),
            ("renew_lease", "verify_signed_tunnel_request("),
            ("activate_tunnel", "verify_signed_tunnel_request("),
        ] {
            let code = store
                .split_once(&format!("async fn {method}("))
                .unwrap()
                .1
                .split("\n    }")
                .next()
                .unwrap();
            let lock = code.find("self.conn.lock().await").unwrap();
            assert!(
                code.find("let now = Utc::now();").unwrap() < lock,
                "{method}"
            );
            let (_, after_verify) = code[lock..].split_once(verify).unwrap();
            let (_, after_success) = after_verify.split_once(")?;").unwrap();
            let recording = after_success
                .split_once(".record_tunnel(")
                .unwrap()
                .1
                .split_once(");")
                .unwrap()
                .0;
            assert!(recording.contains("now.timestamp_millis()"), "{method}");
        }
        // Simulate completing authentication after a 30 s database queue.
        let clock = ClientClock::default();
        clock.record_tunnel("a", NOW - 11_200, NOW);
        assert_eq!(clock.at("a", NOW + 30_000), NOW + 30_000 - 11_200);
    }

    #[tokio::test]
    async fn invalid_signature_and_resigned_duplicate_nonce_cannot_set_offset() {
        use crate::{
            models::{ClientMetadata, IssueLeaseRequest},
            proxy::ProxyRegistry,
            store::tests::*,
        };
        let (store, config) = setup_store("clock-lease-auth").await;
        let id = "inst-clock";
        let key = insert_signed_installation(&store, id).await;
        let subdomain = "clocktest--client-alpha";
        insert_share(&store, id, "share-clock", subdomain, "active").await;
        let proxy = ProxyRegistry::default();
        let issue = |req| {
            store.issue_lease(
                &config,
                &proxy,
                req,
                ClientMetadata {
                    ip: None,
                    country_code: None,
                },
                None,
            )
        };
        let now = || Utc::now().timestamp_millis();
        let mut req = IssueLeaseRequest {
            protocol_epoch: crate::namespace::PROTOCOL_EPOCH.into(),
            router_id: "127.0.0.1".into(),
            installation_id: id.into(),
            route_id: "share:share-clock".into(),
            rotation_id: uuid::Uuid::new_v4().to_string(),
            generation: 1,
            expected_generation: 0,
            requested_subdomain: subdomain.into(),
            tunnel_type: "http".into(),
            timestamp_ms: now() - 11_200,
            nonce: uuid::Uuid::new_v4().to_string(),
            signature: String::new(),
            share: Some(test_share_descriptor("share-clock", subdomain)),
            signed_share: None,
        };
        req.signature = sign_issue_lease_request(&key, &req);
        let mut bad = req.clone();
        bad.timestamp_ms += 20_000;
        assert!(issue(bad).await.is_err());
        assert_eq!(store.client_clock.offset(id, now()), None);
        let guard = store.conn.lock().await;
        let mut pending = issue(req.clone());
        assert!(futures_util::poll!(&mut pending).is_pending());
        let queued_by = now();
        assert_eq!(store.client_clock.offset(id, now()), None);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        drop(guard);
        pending.await.unwrap();
        let first = store.client_clock.offset(id, now()).unwrap();
        assert!((req.timestamp_ms - queued_by..=-11_200).contains(&first));
        req.timestamp_ms = now() + 20_000;
        req.signature = sign_issue_lease_request(&key, &req);
        assert!(
            issue(req)
                .await
                .unwrap_err()
                .to_string()
                .contains("nonce already used")
        );
        assert_eq!(store.client_clock.offset(id, now()), Some(first));
    }
}
