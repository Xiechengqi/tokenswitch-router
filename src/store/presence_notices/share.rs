//! Fold the confirmed Share edges once the entire probe cycle has committed.
use super::*;

// One row per active room. Look up the room's state by the complete outbox key,
// and the timestamps by event id, never by scanning the market event history.
const ROOMS: &str = "
SELECT r.installation_id, o.payload_json,
    (SELECT json_group_array(json_object(
        'id', s.share_id, 'label', s.subdomain,
        'since', CASE WHEN p.state='offline'
                      THEN coalesce(json_extract(e.detail_json,'$.offlineSince'), e.created_at, p.updated_at) END,
        'candidate', p.healthy_since,
        'back', CASE WHEN p.state='online' AND e.installation_id=s.installation_id
                           AND json_extract(e.detail_json,'$.episode')=p.offline_episode
                     THEN coalesce(json_extract(e.detail_json,'$.firstHealthyAt'), e.created_at) END,
        'legacy', CASE WHEN o.id IS NULL AND p.state='offline' THEN
            EXISTS(SELECT 1 FROM chat_messages m
                   WHERE m.source_event_id='share_market:'||e.id||':'||s.installation_id
                     AND m.room_id=r.id)
            OR EXISTS(SELECT 1 FROM client_chat_system_outbox old
                      WHERE old.source_kind='share_market' AND old.source_event_id=e.id
                        AND old.installation_id=s.installation_id AND old.status IN ('pending','processing'))
            ELSE 0 END))
     FROM shares s JOIN share_presence_state p ON p.share_id=s.share_id
     LEFT JOIN share_market_events e ON e.id=CASE WHEN p.state='offline'
         THEN p.last_offline_event_id ELSE p.last_recovered_event_id END
     WHERE s.installation_id=r.installation_id AND s.share_status='active'
       AND julianday(s.expires_at)>julianday(?1) AND trim(s.subdomain) NOT IN ('','-')
       AND (p.state='offline' OR (p.state='online' AND p.last_recovered_event_id IS NOT NULL
                                  AND json_extract(o.payload_json,'$.since') IS NOT NULL)))
FROM chat_rooms r JOIN installations i ON i.id=r.installation_id
LEFT JOIN client_chat_system_outbox o ON o.source_kind='share_presence_state'
    AND o.source_event_id=r.installation_id AND o.installation_id=r.installation_id
WHERE r.status='active' AND i.lifecycle='active' AND i.client_activated_at IS NOT NULL
  AND i.owner_verified_at IS NOT NULL AND trim(i.owner_email)!=''
  AND (json_extract(o.payload_json,'$.count')>0 OR EXISTS(
      SELECT 1 FROM shares s JOIN share_presence_state p ON p.share_id=s.share_id
      WHERE s.installation_id=r.installation_id AND p.state='offline'))";

#[derive(PartialEq)]
struct Snapshot {
    installation: String,
    previous: Option<String>,
    shares: String,
}

impl Snapshot {
    fn read(r: &Row<'_>) -> crate::db::Result<Self> {
        Ok(Self {
            installation: r.get(0)?,
            previous: r.get(1)?,
            shares: r.get(2)?,
        })
    }
}

#[derive(Deserialize)]
struct Share {
    id: String,
    label: String,
    since: Option<DateTime<Utc>>,
    candidate: Option<DateTime<Utc>>,
    back: Option<DateTime<Utc>>,
    legacy: i64,
}

#[derive(Default, Deserialize, Serialize, PartialEq, Clone)]
struct Room {
    // Episode never resets: even after a stable hour, the next message needs a new key.
    episode: i64,
    count: u64,
    seconds: i64,
    last_recovered_at: Option<DateTime<Utc>>,
    named: BTreeSet<String>,
    since: Option<DateTime<Utc>>,
    // A healthy candidate interrupts a Share's timer without closing the outage.
    down: BTreeMap<String, Option<DateTime<Utc>>>,
    long_sent: bool,
    recovered: BTreeSet<String>,
}

struct Notice {
    phase: &'static str,
    payload: Value,
}

impl Room {
    fn advance(&mut self, shares: &[Share], now: DateTime<Utc>) -> Vec<Notice> {
        let was_down = !self.down.is_empty();
        let mut offline = Vec::new();
        let mut recovered = Vec::new();
        let mut down = BTreeMap::new();
        for share in shares {
            if let Some(since) = share.since {
                let continuous = match self.down.get(&share.id) {
                    Some(None) => now,
                    Some(Some(start)) => since.max(*start),
                    None => since,
                };
                down.insert(
                    share.id.clone(),
                    share.candidate.is_none().then_some(continuous),
                );
                offline.push(share);
            } else if share.back.is_some()
                && (self.down.contains_key(&share.id) || self.recovered.contains(&share.id))
            {
                recovered.push(share);
            }
        }
        self.down = down;
        self.recovered = recovered.iter().map(|s| s.id.clone()).collect();
        let change = match (was_down, !self.down.is_empty()) {
            (false, false) => Change::Stable,
            (false, true) => {
                self.episode += 1;
                self.since = offline.iter().filter_map(|s| s.since).min();
                Change::Down("service_offline")
            }
            (true, true) => Change::Long,
            (true, false) => {
                let Some(first) = recovered.iter().filter_map(|s| s.back).max() else {
                    // The last affected Share disappeared. There was no recovery.
                    *self = Self {
                        episode: self.episode,
                        ..Self::default()
                    };
                    return Vec::new();
                };
                Change::Back(first)
            }
        };
        let prior = History {
            outage_count: self.count,
            offline_secs: self.seconds,
            last_heartbeat_at: if matches!(change, Change::Back(_)) {
                self.since
            } else {
                None
            },
            continuous_since: self.down.values().filter_map(|t| *t).min(),
            notified: self.long_sent && matches!(change, Change::Long),
            ..History::default()
        };
        let mut notices = Vec::new();
        let mut announce = |phase, labels: Vec<&str>, total, count, seconds| {
            let payload = crate::notification_compose::share_presence_copy(
                phase, &labels, total, count, seconds,
            );
            notices.push(Notice { phase, payload });
        };
        for event in decide(self.episode, self.last_recovered_at, change, prior, now) {
            match event.phase {
                "stable" => {
                    // A late scan can close a previous window and open another at once.
                    if offline.is_empty() {
                        announce(
                            "stable",
                            vec![],
                            self.named.len(),
                            event.count,
                            event.seconds,
                        );
                        *self = Self {
                            episode: self.episode,
                            ..Self::default()
                        };
                    }
                }
                "offline" | "again" | "update" => {
                    self.count = event.count;
                    self.seconds = event.seconds;
                    self.last_recovered_at = None;
                    if event.phase == "offline" {
                        self.named.clear();
                    }
                    let labels: Vec<_> = offline
                        .iter()
                        .filter(|s| s.legacy == 0)
                        .map(|s| s.label.as_str())
                        .collect();
                    if event.phase != "update" && !labels.is_empty() {
                        let phase = if labels.len() < offline.len() {
                            "joined"
                        } else {
                            event.phase
                        };
                        announce(phase, labels, offline.len(), event.count, event.seconds);
                    }
                    if event.phase != "update" {
                        self.named.extend(self.down.keys().cloned());
                    }
                }
                "watching" | "recovered" => {
                    if event.phase == "recovered" {
                        announce(
                            "recovered",
                            recovered.iter().map(|s| s.label.as_str()).collect(),
                            0,
                            event.count,
                            event.seconds,
                        );
                    }
                    self.seconds = event.seconds;
                    self.last_recovered_at = Some(now);
                    self.since = None;
                    self.long_sent = false;
                    self.recovered.clear();
                }
                "long" => {
                    let labels: Vec<_> = offline
                        .iter()
                        .filter(|s| self.down[&s.id].is_some_and(|t| long_offline(t, now)))
                        .map(|s| s.label.as_str())
                        .collect();
                    if !labels.is_empty() {
                        announce("long", labels, offline.len(), event.count, event.seconds);
                        self.long_sent = true;
                    }
                }
                _ => unreachable!(),
            }
        }
        let joined: Vec<_> = offline
            .iter()
            .filter(|s| self.named.insert(s.id.clone()))
            .map(|s| s.label.as_str())
            .collect();
        if !joined.is_empty() {
            announce("joined", joined, offline.len(), self.count, self.seconds);
        }
        notices
    }
}

impl AppStore {
    pub(crate) async fn reconcile_share_presence_chat(
        &self,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let rooms = self
            .read(move |conn| {
                let mut stmt = conn.prepare(ROOMS)?;
                let rows = stmt.query_map(params![now.to_rfc3339()], Snapshot::read)?;
                Ok(rows.collect::<crate::db::Result<Vec<_>>>()?)
            })
            .await?;
        let mut result = Ok(());
        for snapshot in rooms {
            if let Err(error) = self.write_share_presence(&snapshot, now).await {
                // A failed room can retry from its last committed state next cycle.
                result = Err(error);
            }
        }
        result
    }

    async fn write_share_presence(
        &self,
        snapshot: &Snapshot,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let decode = |e| AppError::Internal(format!("invalid Share chat state: {e}"));
        let mut room: Room = snapshot
            .previous
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(decode)?
            .unwrap_or_default();
        let shares: Vec<Share> = serde_json::from_str(&snapshot.shares).map_err(decode)?;
        let previous = room.clone();
        let notices = room.advance(&shares, now);
        if room == previous {
            return Ok(());
        }
        let state = serde_json::to_string(&room).map_err(decode)?;
        let id = &snapshot.installation;
        let at = now.to_rfc3339();
        let conn = self.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A Share may have moved or the room may have closed since the batch read.
        let current = tx
            .query_row(
                &format!("{ROOMS} AND r.installation_id=?2"),
                params![at, id],
                Snapshot::read,
            )
            .optional()?;
        if current.as_ref() != Some(snapshot) {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO client_chat_system_outbox
                (id,installation_id,source_kind,source_event_id,event_type,payload_json,status,
                 created_at,updated_at,completed_at)
             VALUES (?1,?2,'share_presence_state',?2,'share_presence_state',?3,'completed',?4,?4,?4)
             ON CONFLICT(source_kind,source_event_id,installation_id) DO UPDATE SET
                payload_json=excluded.payload_json, updated_at=excluded.updated_at,
                completed_at=excluded.completed_at, status='completed'",
            params![Uuid::new_v4().to_string(), id, state, at],
        )?;
        for Notice { phase, payload } in notices {
            let mut key = format!("{id}:{}:{phase}", room.episode);
            if phase == "joined" {
                key.push_str(&format!(":{}", room.named.len()));
            }
            let kind = if matches!(phase, "recovered" | "stable") {
                "service_recovered"
            } else {
                "service_offline"
            };
            client_chat::enqueue_client_system_event_tx(
                &tx,
                id,
                "share_presence",
                &key,
                kind,
                payload,
                &[],
                &at,
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
