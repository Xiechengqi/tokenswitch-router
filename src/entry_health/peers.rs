//! One cancellable worker probes only the HTTPS origins chosen by the owner.
use super::*;
use crate::server_state::ServerState;
use futures_util::{StreamExt, stream::FuturesUnordered};

pub(crate) const TASK: &str = "Router peer watch";
const WINDOW: Duration = Duration::from_secs(180);
// Stay below WINDOW so the probe after the last conclusive failure returns before alerting.
const EVIDENCE_TTL: Duration = Duration::from_secs(120);
const RECORD: &str = "router-peers.json";

fn conclusive(failure: Failure, now: i64, successes: [Option<i64>; 3]) -> bool {
    !matches!(failure, Failure::Dns | Failure::Connect | Failure::Timeout)
        || successes
            .into_iter()
            .flatten()
            .any(|at| (0..=EVIDENCE_TTL.as_secs() as i64).contains(&now.saturating_sub(at)))
}

async fn check(address: &str) -> Outcome {
    let (status, body) = request(probe_client()?.get(format!("{address}{PATH}"))).await?;
    classify(
        status,
        body["ok"].is_boolean() && body["database"]["available"].is_boolean(),
    )
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerStatus {
    address: String,
    checked_at: Option<i64>,
    last_success_at: Option<i64>,
    since: Option<i64>,
    #[serde(flatten)]
    failure: Option<Failure>,
    unknown: bool,
    skipped: bool,
}

#[derive(Debug)]
struct Peer {
    entry: Entry,
    generation: u64,
    skipped: bool,
    inconclusive_at: Option<i64>,
    failed_at: Option<Instant>,
    started: Option<Instant>,
    retrying: bool,
    logged: bool,
}

impl Peer {
    fn status(&self) -> PeerStatus {
        let entry = &self.entry;
        PeerStatus {
            address: entry.address.clone(),
            checked_at: self.inconclusive_at.or(entry.checked_at),
            last_success_at: entry.last_success_at,
            since: entry.failure.map(|_| entry.since),
            failure: entry.failure,
            unknown: self.inconclusive_at.is_some(),
            skipped: self.skipped,
        }
    }

    fn observe(
        &mut self,
        outcome: Outcome,
        now: i64,
        at: Instant,
        successes: [Option<i64>; 3],
    ) -> bool {
        if let Err(reason) = outcome {
            self.retrying = true;
            if !conclusive(reason, now, successes) {
                self.inconclusive_at = Some(now);
                return false;
            }
            self.failed_at.get_or_insert(at);
            if !self.logged {
                tracing::warn!(address = %self.entry.address, ?reason, "Router unreachable");
                self.logged = true;
            }
        } else {
            self.failed_at = None;
        }
        self.inconclusive_at = None;
        let save = self.entry.observe(outcome, now);
        if outcome.is_ok() && self.entry.streak >= 2 {
            self.retrying = false;
            if self.logged {
                tracing::info!(address = %self.entry.address, "Router reachable again");
                self.logged = false;
            }
        }
        save
    }

    fn ready(&self, now: Instant) -> bool {
        !self.skipped
            && self.inconclusive_at.is_none()
            && self
                .failed_at
                .is_none_or(|start| now.saturating_duration_since(start) >= WINDOW)
    }
}

#[derive(Debug, Default)]
struct Watches {
    peers: Vec<Peer>,
    valid: bool,
    // A new address cannot inherit an open incident after a quick remove/add.
    // Only a committed metrics sample can consume that change.
    generation: Option<u64>,
    committed: u64,
}

#[derive(Debug, Default)]
pub(crate) struct PeerHealth(Mutex<Watches>);

impl PeerHealth {
    pub(crate) fn configure(&self, config: &Config, addresses: Option<&[String]>) {
        let mut state = self.0.lock().unwrap();
        let Some(addresses) = addresses else {
            state.valid = false;
            return;
        };
        state.valid = true;
        if state.generation.is_some() && state.peers.iter().map(|p| &p.entry.address).eq(addresses)
        {
            return;
        }
        let path = config.data_dir.join(RECORD);
        let generation = state.generation.map_or(0, |n| n + 1);
        let mut saved = read_record(&path).unwrap_or_default();
        let before = saved.len();
        saved.retain(|address, _| addresses.contains(address));
        if saved.len() != before {
            let _ = write_record(&path, &saved);
        }
        if generation != 0 {
            saved.clear();
        }
        let local = crate::config::local_watch_origins(&config.tunnel_domain);
        let mut old = std::mem::take(&mut state.peers);
        for address in addresses {
            if let Some(index) = old.iter().position(|p| p.entry.address == *address) {
                state.peers.push(old.swap_remove(index));
            } else {
                state.peers.push(Peer {
                    entry: Entry::new("peer", address.clone(), &saved),
                    generation,
                    skipped: local.as_ref().is_none_or(|own| own.contains(address)),
                    inconclusive_at: None,
                    failed_at: None,
                    started: None,
                    retrying: false,
                    logged: false,
                });
            }
        }
        state.generation = Some(generation);
    }

    pub(crate) fn snapshot(&self) -> Option<Vec<PeerStatus>> {
        let state = self.0.lock().unwrap();
        state
            .valid
            .then(|| state.peers.iter().map(Peer::status).collect())
    }

    pub(crate) fn add_conditions(
        &self,
        conditions: &mut AlertConditions,
        now: Instant,
    ) -> Option<u64> {
        let state = self.0.lock().unwrap();
        if !state.valid {
            return None;
        }
        let continuing = conditions.continuing_peers.get_or_insert_default();
        for peer in &state.peers {
            if peer.generation <= state.committed {
                continuing.insert(peer.entry.address.clone());
            }
        }
        for peer in &state.peers {
            peer.entry
                .add_condition(conditions, PEER_KIND, peer.ready(now));
        }
        state.generation
    }

    pub(crate) fn committed(&self, generation: u64) {
        self.0.lock().unwrap().committed = generation;
    }

    fn due(&self, now: Instant) -> Vec<(String, u64)> {
        let mut state = self.0.lock().unwrap();
        let mut due = Vec::new();
        if state.valid {
            for peer in &mut state.peers {
                let interval = Duration::from_secs(if peer.retrying { 20 } else { 60 });
                if !peer.skipped && peer.started.is_none_or(|last| now >= last + interval) {
                    peer.started = Some(now);
                    due.push((peer.entry.address.clone(), peer.generation));
                }
            }
        }
        due
    }

    fn record(
        &self,
        path: &Path,
        (address, generation): (String, u64),
        outcome: Outcome,
        now: i64,
        at: Instant,
        [clock, federation]: [Option<i64>; 2],
    ) {
        let mut state = self.0.lock().unwrap();
        let peers = &mut state.peers;
        let other = peers
            .iter()
            .filter(|peer| peer.entry.address != address && !peer.skipped)
            .filter_map(|peer| peer.entry.last_success_at)
            .filter(|&t| t <= now)
            .max();
        // A late response from an earlier watch must never seed a new streak.
        let Some(index) = peers
            .iter()
            .position(|p| p.entry.address == address && p.generation == generation)
        else {
            return;
        };
        if peers[index].observe(outcome, now, at, [other, clock, federation])
            && save_success(path, peers.iter().map(|p| &p.entry), &address, now)
        {
            peers[index].entry.saved_at = Some(now);
        }
    }
}

pub(crate) async fn run(state: ServerState) -> anyhow::Result<()> {
    let health = &state.metrics.peers;
    let path = state.config.data_dir.join(RECORD);
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut probes = FuturesUnordered::new();
    loop {
        tokio::select! {
            now = tick.tick() => {
                match state.dynamic.try_read() {
                    Ok(settings) => health.configure(&state.config, settings.alerting.watch_routers.as_deref()),
                    Err(_) => health.configure(&state.config, None),
                }
                for watch in health.due(now) {
                    probes.push(async move {
                        let result = check(&watch.0).await;
                        (watch, result)
                    });
                }
            }
            Some((watch, outcome)) = probes.next(), if !probes.is_empty() => {
                let clock = state.clock_health.last_success_at().await;
                let federation = state.federation.last_verified_at();
                health.record(&path, watch, outcome, Utc::now().timestamp(), Instant::now(), [clock, federation]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerting::models::{AlertChannelPolicy, AlertDeliveryPolicy, AlertTransition};
    use crate::alerting::store::AlertStore;
    use crate::test_support::TestDirectory;

    const B: &str = "https://b.example:8443";
    const C: &str = "https://c.example";

    fn config(dir: &TestDirectory) -> Config {
        let mut config = Config::from_env();
        config.data_dir = dir.path().into();
        config.tunnel_domain = "a.example".into();
        config
    }

    fn watch(config: &Config) -> PeerHealth {
        let health = PeerHealth::default();
        health.configure(config, Some(&[B.into()]));
        health
    }

    fn conditions(health: &PeerHealth, at: Instant) -> AlertConditions {
        let mut result = AlertConditions::default();
        health.add_conditions(&mut result, at);
        result
    }

    #[test]
    fn only_recent_independent_successes_confirm_network_failures() {
        for reason in [Failure::Dns, Failure::Connect, Failure::Timeout] {
            assert!(!conclusive(reason, 500, [None; 3]));
            assert!(!conclusive(reason, 500, [Some(379), Some(501), None]));
            for index in 0..3 {
                let mut evidence = [None; 3];
                evidence[index] = Some(380);
                assert!(conclusive(reason, 500, evidence));
                assert!(!conclusive(reason, 501, evidence));
                assert!(!conclusive(reason, 379, evidence));
            }
        }
        for reason in [Failure::Tls, Failure::Http(Some(502)), Failure::WrongServer] {
            assert!(conclusive(reason, 500, [None; 3]));
        }
    }

    #[test]
    fn losing_connectivity_just_after_the_first_failure_never_fires_a_peer_alert() {
        let dir = TestDirectory::new().unwrap();
        let health = watch(&config(&dir));
        let path = dir.path().join(RECORD);
        let start = Instant::now();
        let at = |t| start + Duration::from_secs(t);
        let record = |t, outcome, clock| {
            health.record(
                &path,
                (B.into(), 0),
                outcome,
                t as i64,
                at(t),
                [clock, None],
            );
        };
        record(0, Ok(()), None);
        let first = 60;
        record(first, Err(Failure::Connect), Some(50));
        let last_clock = (first + 5) as i64;
        let mut next_timeout = first + 20 + 10;
        for t in (first..=first + 300).step_by(5) {
            if t == next_timeout {
                record(t, Err(Failure::Timeout), Some(last_clock));
                next_timeout += 20;
            }
            assert!(
                conditions(&health, at(t)).firing.is_empty(),
                "alert at +{}s",
                t - first
            );
        }
        assert!(health.snapshot().unwrap()[0].unknown);
    }

    #[test]
    fn peer_timeouts_fire_at_three_minutes_when_federation_succeeds_every_minute() {
        let dir = TestDirectory::new().unwrap();
        let health = watch(&config(&dir));
        let path = dir.path().join(RECORD);
        let start = Instant::now();
        let at = |t| start + Duration::from_secs(t);
        health.record(&path, (B.into(), 0), Ok(()), 0, start, [None; 2]);
        let first = 60;
        let mut verified = None;
        for t in (first..=first + 180).step_by(5) {
            if (t - first) % 60 == 0 {
                verified = Some(t as i64);
            }
            if (t - first) % 20 == 0 {
                health.record(
                    &path,
                    (B.into(), 0),
                    Err(Failure::Timeout),
                    t as i64,
                    at(t),
                    [None, verified],
                );
            }
            let fired = conditions(&health, at(t)).firing;
            if t < first + 180 {
                assert!(fired.is_empty());
            } else {
                assert_eq!(fired.len(), 1);
                assert_eq!(fired[0].kind, PEER_KIND);
                assert_eq!(fired[0].details["since"], first);
            }
        }
    }

    #[test]
    fn three_minutes_and_three_failures_require_a_working_address_and_a_continuous_streak() {
        let dir = TestDirectory::new().unwrap();
        let config = config(&dir);
        let health = watch(&config);
        let path = dir.path().join(RECORD);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let sample = |s| conditions(&health, at(s)).firing;
        let record =
            |s, wall, result| health.record(&path, (B.into(), 0), result, wall, at(s), [None; 2]);
        for t in [0, 20, 180] {
            record(t, t as i64, Err(Failure::Tls));
        }
        assert!(sample(200).is_empty());
        record(210, 210, Ok(()));
        record(220, 220, Err(Failure::Tls));
        record(240, 240, Err(Failure::Http(Some(502))));
        record(260, 600, Err(Failure::Tls));
        assert!(sample(399).is_empty()); // wall clock jumped forward
        record(399, 601, Ok(()));
        record(400, 602, Err(Failure::Tls));
        record(420, 622, Err(Failure::WrongServer));
        record(440, 642, Err(Failure::Dns)); // B itself is not evidence
        assert!(health.snapshot().unwrap()[0].unknown);
        assert_eq!(health.snapshot().unwrap()[0].checked_at, Some(642));
        assert_eq!(health.0.lock().unwrap().peers[0].entry.streak, 2);
        assert!(sample(580).is_empty());
        record(580, 700, Err(Failure::Tls)); // wall clock advanced less than 180 seconds
        let fired = sample(580);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].kind, PEER_KIND);
        assert_eq!(fired[0].details["since"], 602);
        assert_eq!(fired[0].details["address"], B);
        assert_eq!(fired[0].severity, "critical");
        record(600, 720, Ok(()));
        assert!(
            conditions(&health, at(600))
                .unavailable
                .contains(&fired[0].fingerprint)
        );
        record(620, 740, Ok(()));
        assert_eq!(
            conditions(&health, at(620)).recovered_at[&fired[0].fingerprint],
            720
        );
    }

    #[test]
    fn independent_schedules_ignore_self_and_discard_results_after_removal() {
        let dir = TestDirectory::new().unwrap();
        let mut config = config(&dir);
        let health = PeerHealth::default();
        let path = dir.path().join(RECORD);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let addresses = [B.into(), C.into(), "https://a.example".into()];
        health.configure(&config, Some(&addresses));
        assert!(health.snapshot().unwrap()[2].skipped);
        let first = health.due(start);
        assert_eq!(first, [(B.into(), 0), (C.into(), 0)]);
        health.record(&path, first[1].clone(), Ok(()), 100, start, [None; 2]);
        health.record(
            &path,
            first[0].clone(),
            Err(Failure::Connect),
            110,
            at(10),
            [None; 2],
        );
        assert!(!health.snapshot().unwrap()[0].unknown);
        assert!(health.due(at(15)).is_empty());
        for t in [20, 40] {
            assert_eq!(health.due(at(t)), first[..1]);
            health.record(
                &path,
                first[0].clone(),
                Ok(()),
                100 + t as i64,
                at(t),
                [None; 2],
            );
        }
        assert_eq!(health.due(at(60)), first[1..]);
        assert!(health.due(at(80)).is_empty());
        assert_eq!(health.due(at(100)), first[..1]);
        health.configure(&config, Some(&addresses[1..]));
        assert!(!read_record(&path).unwrap().contains_key(B));
        health.configure(&config, Some(&addresses));
        health.record(&path, first[0].clone(), Ok(()), 201, at(101), [None; 2]);
        assert!(health.snapshot().unwrap()[0].last_success_at.is_none());
        assert_eq!(health.snapshot().unwrap()[1].last_success_at, Some(100));
        config.tunnel_domain.clear();
        let unknown = watch(&config);
        assert!(unknown.snapshot().unwrap()[0].skipped);
        assert!(unknown.due(at(120)).is_empty());
    }

    fn channels() -> AlertDeliveryPolicy {
        AlertDeliveryPolicy {
            enabled: true,
            channels: ["telegram", "bark"]
                .map(|name| AlertChannelPolicy {
                    channel: name.into(),
                    min_severity: "action".into(),
                })
                .into(),
            ..Default::default()
        }
    }

    async fn sample(
        store: &AlertStore,
        health: &PeerHealth,
        start: Instant,
        now: i64,
        policy: AlertDeliveryPolicy,
    ) -> Vec<AlertTransition> {
        let mut conditions = AlertConditions::default();
        let generation =
            health.add_conditions(&mut conditions, start + Duration::from_secs(now as u64));
        let changes = store
            .reconcile_conditions("metrics".into(), conditions, now, 3600, policy)
            .await
            .unwrap();
        if let Some(generation) = generation {
            health.committed(generation);
        }
        changes
    }

    #[tokio::test]
    async fn a_restart_keeps_the_original_start_and_outage_duration() {
        let dir = TestDirectory::new().unwrap();
        let config = config(&dir);
        let store = AlertStore::new(dir.path().join("alerts.db"));
        let path = dir.path().join(RECORD);
        let start = Instant::now();
        let record = |health: &PeerHealth, t: u64, outcome| {
            health.record(
                &path,
                (B.into(), 0),
                outcome,
                t as i64,
                start + Duration::from_secs(t),
                [None; 2],
            );
        };
        let health = watch(&config);
        record(&health, 50, Ok(()));
        for t in [100, 120, 140] {
            record(&health, t, Err(Failure::Tls));
        }
        assert!(
            sample(&store, &health, start, 279, channels())
                .await
                .is_empty()
        );
        let open = sample(&store, &health, start, 280, channels()).await;
        assert_eq!(open.len(), 1);
        let id = &open[0].incident_id;
        assert_eq!(open[0].transition, "firing");
        assert_eq!(store.list_deliveries(10).await.unwrap().len(), 2);
        let email = store.owner_alerts(280, channels(), None).await.unwrap();
        assert_eq!(email[0].entry["path"], "/metrics/?tab=router");
        assert!(email[0].entry["zh"].as_str().unwrap().contains(B));

        let restarted = PeerHealth::default();
        assert!(
            sample(&store, &restarted, start, 290, channels())
                .await
                .is_empty()
        );
        restarted.configure(&config, Some(&[B.into()]));
        assert_eq!(restarted.snapshot().unwrap()[0].last_success_at, Some(50));
        assert!(
            sample(&store, &restarted, start, 300, channels())
                .await
                .is_empty()
        );
        for t in [310, 330, 490] {
            record(&restarted, t, Err(Failure::Http(Some(502))));
        }
        assert!(
            sample(&store, &restarted, start, 490, channels())
                .await
                .is_empty()
        );
        let active = store.incident(id.clone()).await.unwrap().unwrap();
        assert_eq!(active.status, "firing");
        assert_eq!(active.link.unwrap().href, "/metrics/?tab=router");
        assert_eq!(active.details["since"], 100);
        assert_eq!(active.details["httpStatus"], 502);
        record(&restarted, 520, Ok(()));
        assert!(
            sample(&store, &restarted, start, 520, channels())
                .await
                .is_empty()
        );
        record(&restarted, 540, Ok(()));
        let closed = sample(&store, &restarted, start, 545, channels()).await;
        assert_eq!(closed.len(), 1);
        assert_eq!(&closed[0].incident_id, id);
        assert_eq!(closed[0].transition, "resolved");
        assert_eq!(closed[0].details["outageSecs"], 420);
        assert_eq!(closed[0].details["trigger"]["since"], 100);
    }

    #[tokio::test]
    async fn removal_retires_the_watch_in_place_even_if_added_back_before_sampling() {
        for readd in [false, true] {
            let dir = TestDirectory::new().unwrap();
            let config = config(&dir);
            let store = AlertStore::new(dir.path().join("alerts.db"));
            let path = dir.path().join(RECORD);
            let start = Instant::now();
            let health = watch(&config);
            for t in [50, 100, 120, 280] {
                let result = if t == 50 { Ok(()) } else { Err(Failure::Tls) };
                health.record(
                    &path,
                    (B.into(), 0),
                    result,
                    t,
                    start + Duration::from_secs(t as u64),
                    [None; 2],
                );
            }
            let open = sample(&store, &health, start, 280, Default::default()).await;
            let id = &open[0].incident_id;
            health.configure(&config, None);
            assert!(
                sample(&store, &health, start, 290, channels())
                    .await
                    .is_empty()
            );
            assert_eq!(
                store.incident(id.clone()).await.unwrap().unwrap().status,
                "firing"
            );
            health.configure(&config, Some(&[]));
            if readd {
                health.configure(&config, Some(&[B.into()]));
                assert!(health.snapshot().unwrap()[0].last_success_at.is_none());
            }
            assert!(
                sample(&store, &health, start, 300, channels())
                    .await
                    .is_empty()
            );
            let old = store.incident(id.clone()).await.unwrap().unwrap();
            assert_eq!(old.resolved_at, Some(300));
            assert_eq!(old.details["reason"], "watch_removed");
            assert_eq!(old.details["address"], B);
            assert_eq!(old.copy.summary_zh, format!("已不再看着 {B}。"));
            assert_eq!(old.copy.summary_en, format!("No longer watching {B}."));
            assert!(store.list_deliveries(10).await.unwrap().is_empty());
            assert!(
                store
                    .owner_alerts(1000, channels(), None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let events = store.pending_in_app_events().await.unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[1].transition, "resolved");
            assert_eq!(events[1].incident_id, events[0].incident_id);
            let app = crate::store::AppStore::new_in_memory_for_tests().unwrap();
            crate::user_notifications::store_owner_alerts(&app, &events)
                .await
                .unwrap();
            let (count, payload): (i64, String) = app.conn.lock().await.query_row(
                "SELECT count(*), payload_json FROM user_notification_events WHERE object_id=?1",
                crate::db::params![id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert_eq!(count, 1);
            assert!(payload.contains("watch_removed") && !payload.contains("已恢复"));
        }
    }

    #[tokio::test]
    async fn anonymous_health_checks_limit_bodies_and_never_follow_redirects() {
        use axum::{Router, routing::get};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let ok = r#"{"ok":true,"database":{"available":true}}"#;
        let cases = [
            (200, ok.to_owned(), Ok(())),
            (
                503,
                r#"{"ok":false,"database":{"available":false}}"#.into(),
                Ok(()),
            ),
            (
                200,
                r#"{"ok":false,"database":{"available":true}}"#.into(),
                Ok(()),
            ),
            (502, ok.into(), Err(Failure::Http(Some(502)))),
            (302, String::new(), Err(Failure::Http(Some(302)))),
            (
                200,
                format!("{ok}{}", " ".repeat(LIMIT)),
                Err(Failure::WrongServer),
            ),
            (200, "not JSON".into(), Err(Failure::WrongServer)),
            (
                200,
                r#"{"ok":true,"database":{"available":1}}"#.into(),
                Err(Failure::WrongServer),
            ),
        ];
        let replies = Arc::new(Mutex::new(cases.clone().into_iter()));
        let app = Router::new().route(
            PATH,
            get(move |headers: HeaderMap| {
                let (status, body, _) = replies.lock().unwrap().next().unwrap();
                async move {
                    for key in [HEADER, "authorization", "cookie", "referer"] {
                        assert!(!headers.contains_key(key));
                    }
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [("location", "/redirect")],
                        body,
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (_, _, result) in cases {
            assert_eq!(check(&origin).await, result);
        }
        server.abort();
    }
}
