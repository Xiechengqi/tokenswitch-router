//! Can this Router reach its own public addresses? Only completed checks count.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, sleep_until};
use uuid::Uuid;

use crate::alerting::models::{AlertCondition, AlertConditions};
use crate::config::Config;

pub(crate) mod peers;
pub(crate) mod setup;
pub(crate) const KIND: &str = "router_entry_unreachable";
pub(crate) const PEER_KIND: &str = "router_peer_down";
const HEADER: &str = "x-tokenswitch-entry-probe";
const PATH: &str = "/v1/healthz";
const LIMIT: usize = 4096;
const WEB: usize = 0;
const API: usize = 1;
const SHARE: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", content = "httpStatus", rename_all = "snake_case")]
enum Failure {
    Dns,
    Tls,
    Connect,
    Timeout,
    Http(Option<u16>),
    WrongServer,
    RouterBusy,
}

type Outcome = Result<(), Failure>;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    id: &'static str,
    address: String,
    checked_at: Option<i64>,
    last_success_at: Option<i64>,
    #[serde(flatten)]
    failure: Option<Failure>,
    #[serde(skip)]
    streak: u32,
    #[serde(skip)]
    since: i64,
    #[serde(skip)]
    saved_at: Option<i64>,
    /// When the last confirmed interruption ended, 0 if there was none.
    #[serde(skip)]
    outage_end: i64,
}

impl Entry {
    fn new(id: &'static str, address: String, saved: &Record) -> Self {
        let saved_at = saved.get(&address).copied();
        Self {
            id,
            address,
            checked_at: None,
            last_success_at: saved_at,
            failure: None,
            streak: 0,
            since: 0,
            saved_at,
            outage_end: 0,
        }
    }

    // A change of error category is still a failure. Sampling a snapshot again
    // must never advance a streak or a recovery.
    fn observe(&mut self, outcome: Outcome, now: i64) -> bool {
        if self.checked_at.is_none() || self.failure.is_some() != outcome.is_err() {
            if self.interrupted() {
                self.outage_end = now;
            }
            self.since = now;
            self.streak = 0;
        }
        self.streak = self.streak.saturating_add(1);
        self.checked_at = Some(now);
        self.failure = outcome.err();
        if outcome.is_ok() {
            self.last_success_at = Some(now);
            return self
                .saved_at
                .is_none_or(|at| now.saturating_sub(at) >= 86_400);
        }
        false
    }

    /// Two failures in a row on an address that has worked before. A single
    /// failed check is too common to excuse a silent Client. The second comes
    /// 20 seconds later, well before a missed heartbeat counts as offline.
    fn interrupted(&self) -> bool {
        self.failure.is_some() && self.streak >= 2 && self.last_success_at.is_some()
    }

    fn add_condition(&self, conditions: &mut AlertConditions, kind: &str, ready: bool) {
        let (entity, id, title, message) = if kind == PEER_KIND {
            (
                "peer",
                self.address.as_str(),
                "Another Router is unreachable",
                "The watched Router has been unreachable for at least three minutes",
            )
        } else {
            (
                "entry",
                self.id,
                "Public address unreachable",
                "The public address failed three consecutive checks",
            )
        };
        let fingerprint = format!("{kind}:{entity}:{id}");
        if let Some(failure) = self.failure
            && ready
            && self.streak >= 3
            && self.last_success_at.is_some()
        {
            let mut details = json!(failure);
            details["address"] = json!(self.address);
            if kind == KIND {
                details["entry"] = self.id.into();
            }
            details["since"] = self.since.into();
            conditions.firing.push(AlertCondition {
                fingerprint,
                scope: "metrics".into(),
                kind: kind.into(),
                entity_kind: entity.into(),
                entity_id: Some(id.into()),
                severity: "critical".into(),
                title: title.into(),
                message: message.into(),
                details,
            });
        } else if ready && self.failure.is_none() && self.streak >= 2 {
            conditions.recovered_at.insert(fingerprint, self.since);
        } else {
            // After restart, neither silence, early failures nor a single
            // successful check prove that a previously open incident is over.
            conditions.unavailable.insert(fingerprint);
        }
    }
}

type Record = BTreeMap<String, i64>;

fn read_record(path: &Path) -> Option<Record> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return None;
    }
    let record: Record = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    record.values().all(|&at| at >= 0).then_some(record)
}

fn write_record(path: &Path, record: &Record) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(record)?;
    anyhow::ensure!(bytes.len() <= LIMIT);
    let temp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let mut file = fs::File::create_new(&temp)?;
    if let Err(error) = file.write_all(&bytes).and_then(|_| fs::rename(&temp, path)) {
        let _ = fs::remove_file(temp);
        return Err(error.into());
    }
    Ok(())
}

// Refresh only the address that just succeeded, never its neighbours.
fn save_success<'a>(
    path: &Path,
    entries: impl Iterator<Item = &'a Entry>,
    address: &str,
    now: i64,
) -> bool {
    let mut saved: Record = entries
        .filter_map(|e| Some((e.address.clone(), e.saved_at?)))
        .collect();
    saved.insert(address.to_owned(), now);
    write_record(path, &saved).is_ok()
}

#[derive(Debug)]
pub(crate) struct EntryHealth {
    entries: Mutex<[Entry; 3]>,
    path: PathBuf,
    pending: Pending,
    setup: setup::Checks,
}

impl EntryHealth {
    pub(crate) fn new(config: &Config) -> Option<Arc<Self>> {
        if config.use_localhost {
            return None;
        }
        let path = config.data_dir.join("router-entry.json");
        let saved = read_record(&path).unwrap_or_default();
        let domain = &config.tunnel_domain;
        Some(Arc::new(Self {
            entries: Mutex::new([
                Entry::new("web", domain.clone(), &saved),
                Entry::new("api", format!("api.{domain}"), &saved),
                Entry::new("share", format!("*.{domain}"), &saved),
            ]),
            path,
            pending: Pending::default(),
            setup: setup::Checks::new(config),
        }))
    }

    pub(crate) fn snapshot(&self) -> [Entry; 3] {
        self.entries.lock().unwrap().clone()
    }

    /// For the two addresses Clients send heartbeats to: when the latest
    /// running interruption began, and when the last finished one ended.
    pub(crate) fn heartbeat_outage(&self) -> (Option<i64>, i64) {
        let entries = self.entries.lock().unwrap();
        let paths = || [WEB, API].into_iter().map(|index| &entries[index]);
        (
            paths().filter(|e| e.interrupted()).map(|e| e.since).max(),
            paths().map(|e| e.outage_end).max().unwrap_or_default(),
        )
    }

    pub(crate) fn main_site_outage_since(&self) -> Option<i64> {
        let entries = self.entries.lock().unwrap();
        let web = &entries[WEB];
        web.interrupted().then_some(web.since)
    }

    pub(crate) fn add_conditions(&self, conditions: &mut AlertConditions) {
        for entry in self.entries.lock().unwrap().iter() {
            entry.add_condition(conditions, KIND, true);
        }
    }

    fn record(&self, index: usize, outcome: Outcome, now: i64) {
        let mut entries = self.entries.lock().unwrap();
        if entries[index].observe(outcome, now) {
            // Serialize the rare, bounded writes so concurrent first successes
            // cannot overwrite one another or refresh a different address.
            if save_success(&self.path, entries.iter(), &entries[index].address, now) {
                entries[index].saved_at = Some(now);
            } else {
                tracing::warn!("could not save Router entry health");
            }
        }
    }

    pub(crate) fn record_shares(&self, reasons: impl Iterator<Item = &'static str>, now: i64) {
        if let Some(outcome) = share_outcome(reasons) {
            self.record(SHARE, outcome, now);
        }
    }

    pub(crate) fn received(
        &self,
        headers: &HeaderMap,
        status: StatusCode,
        body: &crate::models::HealthResponse,
    ) {
        self.pending.received(headers, status, body);
    }

    pub(crate) async fn run(
        self: Arc<Self>,
        web: String,
        api: String,
        mut local: SocketAddr,
        store: crate::store::AppStore,
    ) -> anyhow::Result<()> {
        if local.ip().is_unspecified() {
            local.set_ip(match local.ip() {
                IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
                IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
            });
        }
        let local = format!("http://{local}{PATH}");
        tokio::join!(
            async {
                sleep(Duration::from_secs(30)).await;
                tokio::join!(self.watch(WEB, &web, &local), self.watch(API, &api, &local));
            },
            self.watch_setup(&store, &web, &api, &local)
        );
        Ok(())
    }

    async fn watch(&self, index: usize, origin: &str, local: &str) {
        let url = format!("{origin}{PATH}");
        let mut confirming = false;
        loop {
            let started = Instant::now();
            let outcome = self.pending.check(&url, local).await;
            self.record(index, outcome, Utc::now().timestamp());
            let seconds = if outcome.is_err() || confirming {
                20
            } else {
                60
            };
            confirming = outcome.is_err();
            sleep_until(started + Duration::from_secs(seconds)).await;
        }
    }
}

// Share observations already distinguish a public failure from a broken
// tunnel. Their HTTP classification does not carry a status code.
fn share_outcome(reasons: impl Iterator<Item = &'static str>) -> Option<Outcome> {
    let mut failure = None;
    for reason in reasons {
        if reason == "probe_succeeded" {
            return Some(Ok(()));
        }
        if crate::share_route_probe::public_path_failure(reason) {
            let current = match reason {
                "probe_public_timeout" => Failure::Timeout,
                "probe_public_http_error" => Failure::Http(None),
                "probe_public_unverified" => Failure::WrongServer,
                _ => Failure::Connect,
            };
            failure = Some(match failure {
                Some(previous) if previous != current => Failure::Connect,
                _ => current,
            });
        }
    }
    failure.map(Err)
}

// A response is evidence only if this process handled that exact request.
// Keep the expected JSON here so a cached or substituted body cannot pass.
type Reply = (StatusCode, Value);

#[derive(Debug, Default)]
struct Pending(Mutex<HashMap<HeaderValue, Option<Reply>>>);

impl Pending {
    fn received(&self, headers: &HeaderMap, status: StatusCode, body: &impl Serialize) {
        if let Some(key) = headers.get(HEADER)
            && let Some(slot) = self.0.lock().unwrap().get_mut(key)
            && slot.is_none()
        {
            *slot = Some((status, json!(body)));
        }
    }

    async fn check(&self, url: &str, local: &str) -> Outcome {
        let client = probe_client()?;
        let mut key = HeaderValue::from_str(&Uuid::new_v4().simple().to_string()).unwrap();
        key.set_sensitive(true);
        self.0.lock().unwrap().insert(key.clone(), None);
        let result = request(client.get(url).header(HEADER, key.clone())).await;
        let expected = self.0.lock().unwrap().remove(&key).flatten();
        let result = result.and_then(|reply| {
            let (status, body) = &reply;
            classify(
                *status,
                expected.as_ref() == Some(&reply)
                    && body["ok"] == status.is_success()
                    && body["database"]["available"] == status.is_success(),
            )
        });
        if result.is_err()
            && client
                .get(local)
                .timeout(Duration::from_secs(3))
                .send()
                .await
                .is_err()
        {
            return Err(Failure::RouterBusy);
        }
        result
    }
}

// A new client also avoids reusing TLS sessions between checks.
fn probe_client() -> Result<reqwest::Client, Failure> {
    crate::client_web_probe::http_builder()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| Failure::Connect)
}

async fn request(req: reqwest::RequestBuilder) -> Result<Reply, Failure> {
    let mut response = req.send().await.map_err(transport_failure)?;
    let status = response.status();
    let mut bytes = Vec::new();
    if matches!(status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE) {
        while let Some(chunk) = response.chunk().await.map_err(transport_failure)? {
            if bytes.len() + chunk.len() > LIMIT {
                return Ok((status, Value::Null));
            }
            bytes.extend_from_slice(&chunk);
        }
    }
    Ok((status, serde_json::from_slice(&bytes).unwrap_or_default()))
}

fn classify(status: StatusCode, verified: bool) -> Outcome {
    if verified && matches!(status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE) {
        Ok(())
    } else if status.is_success() {
        Err(Failure::WrongServer)
    } else {
        Err(Failure::Http(Some(status.as_u16())))
    }
}

fn transport_failure(error: reqwest::Error) -> Failure {
    use std::error::Error;
    if error.is_timeout() {
        return Failure::Timeout;
    }
    // reqwest exposes DNS and TLS as connect errors. Inspect only the cause
    // chain, never log it or save it as a fact.
    let mut cause = error.source();
    while let Some(source) = cause {
        if let Some(failure) = transport_cause(&source.to_string().to_ascii_lowercase()) {
            return failure;
        }
        cause = source.source();
    }
    Failure::Connect
}

fn transport_cause(text: &str) -> Option<Failure> {
    if text.contains("dns")
        || text.contains("lookup address")
        || text.contains("name or service not known")
    {
        return Some(Failure::Dns);
    }
    // A proxy without a certificate for this name answers with a TLS alert.
    ["certificate", "tls", "ssl", "fatal alert", "handshake"]
        .iter()
        .any(|word| text.contains(word))
        .then_some(Failure::Tls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerting::store::AlertStore;
    use crate::test_support::TestDirectory;

    fn config(dir: &TestDirectory) -> Config {
        let mut config = Config::from_env();
        config.data_dir = dir.path().to_owned();
        config.use_localhost = false;
        config.tunnel_domain = "router.example:8443".into();
        config
    }

    fn conditions(health: &EntryHealth) -> AlertConditions {
        let mut conditions = AlertConditions::default();
        health.add_conditions(&mut conditions);
        conditions
    }

    #[test]
    fn certificate_errors_are_tls_failures() {
        assert_eq!(
            transport_cause("invalid peer certificate: expired"),
            Some(Failure::Tls)
        );
        assert_eq!(transport_cause("connection refused"), None);
    }

    #[test]
    fn heartbeat_paths_need_two_failures_and_ignore_share_and_never_working_addresses() {
        let dir = TestDirectory::new().unwrap();
        let health = EntryHealth::new(&config(&dir)).unwrap();
        health.record(SHARE, Ok(()), 10);
        for at in [20, 40] {
            health.record(SHARE, Err(Failure::Connect), at);
            health.record(WEB, Err(Failure::Dns), at);
        }
        assert_eq!(health.heartbeat_outage(), (None, 0));
        health.record(SHARE, Ok(()), 50);
        health.record(WEB, Ok(()), 50);
        assert_eq!(health.heartbeat_outage(), (None, 0));

        // One failed check, however often, is no interruption.
        for at in [60, 120, 180] {
            health.record(API, Ok(()), at);
            health.record(API, Err(Failure::Timeout), at + 20);
            assert_eq!(health.heartbeat_outage(), (None, 0));
        }
        health.record(API, Err(Failure::Connect), 220);
        assert_eq!(health.heartbeat_outage(), (Some(200), 0));
        assert_eq!(health.main_site_outage_since(), None);
        for at in [240, 260] {
            health.record(API, Ok(()), at);
            assert_eq!(health.heartbeat_outage(), (None, 240));
        }
        for at in [300, 320] {
            health.record(WEB, Err(Failure::Dns), at);
        }
        assert_eq!(health.heartbeat_outage(), (Some(300), 240));
        assert_eq!(health.main_site_outage_since(), Some(300));
    }

    #[test]
    fn an_interruption_that_ran_through_a_restart_has_an_end() {
        let dir = TestDirectory::new().unwrap();
        let health = EntryHealth::new(&config(&dir)).unwrap();
        health.record(WEB, Ok(()), 100);
        let health = EntryHealth::new(&config(&dir)).unwrap();
        for at in [200, 220] {
            health.record(WEB, Err(Failure::Connect), at);
        }
        assert_eq!(health.heartbeat_outage(), (Some(200), 0));
        health.record(WEB, Ok(()), 240);
        assert_eq!(health.heartbeat_outage(), (None, 240));
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_main_database_still_records_host_and_router_and_pages_for_the_site() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let dir = TestDirectory::new().unwrap();
        let mut cfg = proxy_test_config("entry-sample");
        cfg.data_dir = dir.path().into();
        cfg.database.path = dir.path().join("main.db");
        cfg.metrics.db_path = dir.path().join("metrics.db");
        cfg.metrics.enabled = true;
        cfg.metrics.alerting.telegram_enabled = true;
        cfg.metrics.alerting.telegram_bot_token = Some("fixture".into());
        cfg.metrics.alerting.telegram_chat_id = Some("fixture".into());
        cfg.use_localhost = false;
        let state = proxy_test_state(&cfg, Arc::default());
        let health = EntryHealth::new(&cfg).unwrap();
        health.record(WEB, Ok(()), 50);
        for at in [60, 80, 100] {
            health.record(WEB, Err(Failure::Connect), at);
        }
        let metrics =
            crate::metrics::MetricsRegistry::with_entries(cfg.metrics.clone(), Some(health));
        metrics.init().await.unwrap();
        let _busy = state.store.conn.lock().await;
        tokio::time::timeout(
            Duration::from_secs(4),
            metrics.sample_and_store(&cfg, &state.proxy, &state.store, &state.alerting),
        )
        .await
        .unwrap()
        .unwrap();
        let store = state.alerting.store();
        assert!(
            metrics
                .store()
                .latest_host_status()
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            metrics
                .store()
                .latest_sample_timestamps()
                .await
                .unwrap()
                .1
                .is_none()
        );
        let incidents = store.list_incidents(100, true).await.unwrap();
        assert!(
            !incidents
                .iter()
                .any(|i| i.kind == "client_metrics_unavailable")
        );
        let site = incidents.iter().find(|i| i.kind == KIND).unwrap();
        assert_eq!(site.details["entry"], "web");
        assert_eq!(site.severity, "critical");
        assert!(
            store
                .list_deliveries(100)
                .await
                .unwrap()
                .iter()
                .any(|d| d.incident_id == site.id
                    && d.channel == "telegram"
                    && d.status == "pending")
        );
        // A single error sample would start a candidate before firing.
        let conn = rusqlite::Connection::open(&cfg.metrics.db_path).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM router_metrics", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM alert_condition_candidates WHERE fingerprint='client_metrics_unavailable:router:router'", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
    }

    #[test]
    fn only_consecutive_results_count_and_each_address_has_its_own_incident() {
        let dir = TestDirectory::new().unwrap();
        let health = EntryHealth::new(&config(&dir)).unwrap();
        for t in [10, 30, 50, 70] {
            health.record(WEB, Err(Failure::Connect), t);
        }
        assert!(conditions(&health).firing.is_empty());
        let web = &json!(health.snapshot())[WEB];
        assert_eq!(web["checkedAt"], 70);
        assert!(web["lastSuccessAt"].is_null());
        assert_eq!(web["reason"], "connect");
        for index in [WEB, API] {
            health.record(index, Ok(()), 80);
            health.record(index, Err(Failure::Connect), 100);
            health.record(index, Err(Failure::Timeout), 120);
        }
        // Many samples of one check must not count as more checks.
        for _ in 0..5 {
            assert!(conditions(&health).firing.is_empty());
        }
        health.record(WEB, Err(Failure::Connect), 140);
        let fired = conditions(&health).firing;
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].details["entry"], "web");
        assert_eq!(fired[0].details["since"], 100);
        health.record(API, Err(Failure::Connect), 141);
        let both = conditions(&health).firing;
        assert_eq!(both.len(), 2);
        assert_ne!(both[0].fingerprint, both[1].fingerprint);
        health.record(WEB, Ok(()), 160);
        assert!(
            conditions(&health)
                .unavailable
                .contains(&fired[0].fingerprint)
        );
        health.record(WEB, Err(Failure::Connect), 180);
        health.record(WEB, Ok(()), 200);
        assert!(
            conditions(&health)
                .unavailable
                .contains(&fired[0].fingerprint)
        );
        health.record(WEB, Ok(()), 220);
        let recovered = conditions(&health);
        assert_eq!(recovered.recovered_at[&fired[0].fingerprint], 200);
        assert_eq!(recovered.firing.len(), 1);
        assert_eq!(recovered.firing[0].details["entry"], "api");
    }

    #[tokio::test]
    async fn restart_neither_forgets_a_working_domain_nor_closes_an_open_incident() {
        let dir = TestDirectory::new().unwrap();
        let config = config(&dir);
        let store = AlertStore::new(dir.path().join("entries.db"));
        let tick = |now, health: &EntryHealth| {
            store.reconcile_conditions(
                "metrics".into(),
                conditions(health),
                now,
                3600,
                Default::default(),
            )
        };
        EntryHealth::new(&config).unwrap().record(WEB, Ok(()), 50);
        let first = EntryHealth::new(&config).unwrap();
        for now in [100, 120] {
            first.record(WEB, Err(Failure::Connect), now);
            assert!(tick(now, &first).await.unwrap().is_empty());
        }
        first.record(WEB, Err(Failure::Connect), 140);
        let open = tick(140, &first).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].transition, "firing");
        assert_eq!(open[0].severity, "critical");
        let restarted = EntryHealth::new(&config).unwrap();
        assert_eq!(restarted.snapshot()[WEB].checked_at, None);
        assert!(tick(250, &restarted).await.unwrap().is_empty());
        let active = store
            .incident(open[0].incident_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(active.status, "firing");
        assert_eq!(active.details["evaluation"], "unavailable");
        assert_eq!(active.link.unwrap().href, "/metrics/?tab=router");
        for now in [260, 280, 300] {
            restarted.record(WEB, Err(Failure::Connect), now);
            assert!(tick(now, &restarted).await.unwrap().is_empty());
        }
        restarted.record(WEB, Ok(()), 340);
        assert!(tick(340, &restarted).await.unwrap().is_empty());
        restarted.record(WEB, Ok(()), 360);
        let resolved = tick(365, &restarted).await.unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].incident_id, open[0].incident_id);
        assert_eq!(resolved[0].transition, "resolved");
        assert_eq!(resolved[0].details["outageSecs"], 240);
        assert_eq!(resolved[0].details["durationSecs"], 225);
        assert_eq!(resolved[0].details["trigger"]["since"], 100);
    }

    #[test]
    fn bounded_journal_tracks_full_addresses_and_only_refreshes_daily() {
        let dir = TestDirectory::new().unwrap();
        let mut config = config(&dir);
        config.use_localhost = true;
        assert!(EntryHealth::new(&config).is_none());
        config.use_localhost = false;
        let health = EntryHealth::new(&config).unwrap();
        health.record(WEB, Ok(()), 1);
        health.record(WEB, Ok(()), 86_400);
        health.record(API, Ok(()), 86_400);
        let saved = read_record(&health.path).unwrap();
        assert_eq!(saved["router.example:8443"], 1);
        assert_eq!(saved["api.router.example:8443"], 86_400);
        health.record(WEB, Ok(()), 86_401);
        assert_eq!(
            read_record(&health.path).unwrap()["router.example:8443"],
            86_401
        );
        config.tunnel_domain = "other.example:8443".into();
        let changed = EntryHealth::new(&config).unwrap();
        for t in [90_000, 90_020, 90_040] {
            changed.record(WEB, Err(Failure::Tls), t);
        }
        assert!(conditions(&changed).firing.is_empty());
        config.tunnel_domain = "router.example:8443".into();
        for bytes in [
            b"{bad".to_vec(),
            [br#"{"router.example:8443":1}"#.as_slice(), &[b' '; LIMIT]].concat(),
        ] {
            fs::write(&health.path, bytes).unwrap();
            let entries = EntryHealth::new(&config).unwrap();
            assert!(
                entries
                    .snapshot()
                    .iter()
                    .all(|e| e.last_success_at.is_none())
            );
        }
    }

    #[test]
    fn shares_need_unanimous_public_failures_and_ignore_inconclusive_rounds() {
        let failed = "probe_public_transport";
        let ok = "probe_succeeded";
        let offline = "route_offline";
        assert_eq!(
            share_outcome([failed, offline, failed].into_iter()),
            Some(Err(Failure::Connect))
        );
        assert_eq!(share_outcome([failed, ok].into_iter()), Some(Ok(())));
        assert_eq!(
            share_outcome([offline, "probe_client_timeout", "probe_busy"].into_iter()),
            None
        );
        assert_eq!(share_outcome([].into_iter()), None);
        let dir = TestDirectory::new().unwrap();
        let health = EntryHealth::new(&config(&dir)).unwrap();
        health.record_shares([ok].into_iter(), 1);
        for t in [30, 60, 90] {
            health.record_shares([failed].into_iter(), t);
        }
        health.record_shares([offline].into_iter(), 120);
        health.record_shares([].into_iter(), 150);
        assert_eq!(health.snapshot()[SHARE].checked_at, Some(90));
        assert_eq!(
            conditions(&health).firing[0].details["address"],
            "*.router.example:8443"
        );
    }

    #[tokio::test]
    async fn loopback_probes_require_both_receipt_and_the_original_json() {
        use axum::{Json, Router, http::Uri, routing::get};
        use tokio::net::{TcpListener, TcpSocket};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let pending = Arc::new(Pending::default());
        let incoming = pending.clone();
        let app = Router::new().fallback(get(move |uri: Uri, mut headers: HeaderMap| {
            let pending = incoming.clone();
            async move {
                let ok = uri.path() != "/database";
                let status = if ok {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                };
                let mut body = json!({"ok":ok, "database":{"available":ok}});
                if uri.path() == "/wrong" {
                    headers.insert(HEADER, HeaderValue::from_static("unrelated"));
                }
                pending.received(&headers, status, &body);
                match uri.path() {
                    "/substituted" => body["extra"] = true.into(),
                    "/proxy" => return (StatusCode::BAD_GATEWAY, Json(Value::Null)),
                    _ => {}
                }
                (status, Json(body))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let local = format!("{origin}{PATH}");
        for (path, expected) in [
            (PATH, Ok(())),
            ("/database", Ok(())),
            ("/wrong", Err(Failure::WrongServer)),
            ("/substituted", Err(Failure::WrongServer)),
            ("/proxy", Err(Failure::Http(Some(502)))),
        ] {
            assert_eq!(
                pending.check(&format!("{origin}{path}"), &local).await,
                expected
            );
            assert!(pending.0.lock().unwrap().is_empty());
        }
        // Reserve a port without listening. No sleep or race with another test.
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let refused = format!("http://{}{PATH}", socket.local_addr().unwrap());
        assert_eq!(pending.check(&refused, &local).await, Err(Failure::Connect));
        assert_eq!(
            pending.check(&refused, &refused).await,
            Err(Failure::RouterBusy)
        );
        // A running proxy without a certificate for the name sends a fatal alert.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unnamed = format!("https://{}{PATH}", listener.local_addr().unwrap());
        let proxy = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut hello = [0; 4096];
            assert!(peer.read(&mut hello).await.unwrap() > 0);
            peer.write_all(&[21, 3, 3, 0, 2, 2, 80]).await.unwrap();
            let _ = peer.read(&mut hello).await;
        });
        assert_eq!(pending.check(&unnamed, &local).await, Err(Failure::Tls));
        proxy.await.unwrap();
        server.abort();
    }
}
