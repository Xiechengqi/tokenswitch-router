//! Capture before the first new heartbeat or outage evaluation. In particular,
//! a long maintenance stop must not age out an otherwise current heartbeat.
use super::*;

#[derive(Clone, Debug, Default, Serialize, serde::Deserialize)]
pub(crate) struct Recovery(BTreeMap<String, String>);

const WINDOW_MS: i64 = 90_000;

impl Recovery {
    pub(crate) fn load(c: &Connection, started: i64) -> Result<Self> {
        // A Router without daily subscriptions may have only route probes.
        let stopped = last_seen_ms(c)?;
        let stopped = if stopped == 0 {
            c.query_row(
                "SELECT 1000 * max(coalesce((SELECT max(checked_at) FROM installation_health_checks),0),
                coalesce((SELECT max(checked_at) FROM share_health_checks),0))",
                [],
                |r| r.get(0),
            )?
        } else {
            stopped
        };
        if stopped <= 0 || stopped > started {
            return Ok(Self::default());
        }
        let shares = rows(
            c,
            "SELECT s.share_id,s.subdomain,n.last_heartbeat_at,s.expires_at
             FROM shares s JOIN installations i ON i.id=s.installation_id
             JOIN installation_notification_state n ON n.installation_id=i.id
             WHERE s.share_status='active' AND i.lifecycle='active'
             AND s.subdomain NOT IN ('','-') AND n.last_heartbeat_at IS NOT NULL
             AND NOT EXISTS(SELECT 1 FROM share_daily_outages o
                WHERE o.share_id=s.share_id AND o.ended_ms IS NULL)",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?;
        let millis = |s: &str| {
            DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|d| d.timestamp_millis())
        };
        Ok(Self(
            shares
                .into_iter()
                .filter_map(|(id, subdomain, heartbeat, expiry)| {
                    // The last watch can precede the last heartbeat by one worker tick.
                    ((stopped - RECENT_MS..=started).contains(&millis(&heartbeat)?)
                        && millis(&expiry)? > started)
                        .then_some((id, subdomain))
                })
                .collect(),
        ))
    }

    pub(crate) fn during(&self, share: &str, elapsed_ms: i64) -> Option<&str> {
        if !(0..=WINDOW_MS).contains(&elapsed_ms) {
            return None;
        }
        self.0.get(share).map(String::as_str)
    }

    // Persist only watched IDs. No subdomain or Token inventory is needed
    // for settlement by a later process.
    pub(super) fn watched(&self, c: &Connection) -> Result<Self> {
        let mut watched = Self::default();
        for id in rows(c, "SELECT share_id FROM share_daily_watch", [], |r| {
            r.get::<_, String>(0)
        })? {
            if self.0.contains_key(&id) {
                watched.0.insert(id, String::new());
            }
        }
        Ok(watched)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn fixture(share: &str, subdomain: &str) -> Self {
        Self(BTreeMap::from([(share.to_owned(), subdomain.to_owned())]))
    }
}

impl crate::ServerState {
    pub(crate) fn restart_age_ms(&self) -> i64 {
        tokio::time::Instant::from_std(self.start_instant)
            .elapsed()
            .as_millis() as i64
    }

    pub(crate) fn recovering(&self, share: &str) -> Option<&str> {
        self.recovery.during(share, self.restart_age_ms())
    }
}
