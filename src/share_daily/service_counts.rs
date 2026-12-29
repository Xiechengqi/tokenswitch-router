//! Router observations only. Never hold the request-side lock during database I/O.
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub served: usize,
    pub limited: usize,
    pub failed: usize,
    pub skipped: usize,
}

impl Counts {
    pub(crate) fn samples(self) -> usize {
        self.served + self.limited + self.failed
    }
}

// A Share-wide concurrency ceiling is not the caller's own limit.
pub(super) fn buyer_limit(code: &str) -> bool {
    matches!(
        code,
        "value_quota_busy"
            | "value_quota_exhausted"
            | "tokenswitch_user_quota_exceeded"
            | "tokenswitch_user_concurrency_limit_exceeded"
            | "tokenswitch_user_rate_limited"
    )
}

fn classify(worked: Option<bool>, status: u16, code: Option<&str>) -> Option<Counts> {
    let mut n = Counts::default();
    match worked {
        Some(true) => n.served = 1,
        Some(false) if outage::limited(status, code) => n.limited = 1,
        Some(false) => n.failed = 1,
        None if code.is_some_and(|s| buyer_limit(&s.to_ascii_lowercase())) => n.skipped = 1,
        None => return None,
    }
    Some(n)
}

const MAX_KEYS: usize = 16_384;
type Key = (String, i64, String);
type Batch = BTreeMap<Key, Counts>;

#[derive(Default)]
struct Pending {
    rows: Batch,
    // Leave room to restore the whole batch even if new requests arrive.
    writing: usize,
}

impl Pending {
    fn add(&mut self, key: Key, n: Counts) {
        if self.rows.len() + self.writing >= MAX_KEYS && !self.rows.contains_key(&key) {
            return;
        }
        let total = self.rows.entry(key).or_default();
        total.served += n.served;
        total.limited += n.limited;
        total.failed += n.failed;
        total.skipped += n.skipped;
    }
}

static PENDING: std::sync::LazyLock<Mutex<Pending>> = std::sync::LazyLock::new(Default::default);

pub(super) fn record(
    share: &str,
    email: &str,
    worked: Option<bool>,
    status: u16,
    code: Option<&str>,
) {
    let email = email.trim();
    if !email.is_empty()
        && let Some(n) = classify(worked, status, code)
    {
        let key = (
            share.to_owned(),
            now().div_euclid(HOUR_MS) * HOUR_MS,
            email.to_ascii_lowercase(),
        );
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add(key, n);
    }
}

fn save(c: &Connection, batch: &Batch, ts: i64) -> Result<()> {
    let values: Vec<_> = batch
        .iter()
        .map(|((share, hour, caller), n)| {
            (
                share, hour, caller, n.served, n.limited, n.failed, n.skipped,
            )
        })
        .collect();
    let cutoff = ts - 8 * DAY_MS;
    atomic(c, |c| {
        if !values.is_empty() {
            c.execute(
                "INSERT INTO share_service_hours(share_id,hour_ms,caller,served,limited,failed,skipped)
                 SELECT json_extract(value,'$[0]'),json_extract(value,'$[1]'),json_extract(value,'$[2]'),
                        json_extract(value,'$[3]'),json_extract(value,'$[4]'),json_extract(value,'$[5]'),json_extract(value,'$[6]')
                 FROM json_each(?1) WHERE 1
                 ON CONFLICT(share_id,hour_ms,caller) DO UPDATE SET
                    served=served+excluded.served, limited=limited+excluded.limited,
                    failed=failed+excluded.failed, skipped=skipped+excluded.skipped",
                params![json!(values).to_string()],
            )?;
        }
        c.execute(
            "DELETE FROM share_service_hours WHERE hour_ms<=?1",
            params![cutoff],
        )?;
        Ok(())
    })
}

fn drain(pending: &Mutex<Pending>, c: &Connection, ts: i64) -> Result<()> {
    let lock = || pending.lock().unwrap_or_else(|e| e.into_inner());
    let batch = {
        let mut p = lock();
        let batch = std::mem::take(&mut p.rows);
        p.writing += batch.len();
        batch
    };
    let result = save(c, &batch, ts);
    if result.is_ok() {
        lock().writing -= batch.len();
    } else {
        // A failed write must not block requests behind a large merge.
        for (key, n) in batch {
            let mut p = lock();
            p.writing -= 1;
            p.add(key, n);
        }
    }
    result
}

pub(crate) fn flush(c: &Connection, ts: i64) {
    if let Err(error) = drain(&PENDING, c, ts) {
        tracing::warn!(%error, "Share service counts deferred");
    }
}

// The input maps Share IDs to seller (public) or buyer (personal) emails.
// Drive one primary-key range per Share, even on a mostly empty page.
pub(super) const TOTALS: &str = "
    SELECT q.key, sum(h.served), sum(h.limited), sum(h.failed), sum(h.skipped)
    FROM json_each(?1) q CROSS JOIN share_service_hours h
    WHERE h.share_id=q.key AND h.hour_ms>?2 AND h.hour_ms<=?3
      AND (h.caller=lower(trim(q.value)))=?4
    GROUP BY q.key";

pub(crate) fn batch(
    c: &Connection,
    shares: &str,
    personal: bool,
    ts: i64,
    window: i64,
) -> Result<HashMap<String, Counts>> {
    Ok(
        rows(c, TOTALS, params![shares, ts - window, ts, personal], |r| {
            Ok((
                r.get(0)?,
                Counts {
                    served: r.get(1)?,
                    limited: r.get(2)?,
                    failed: r.get(3)?,
                    skipped: r.get(4)?,
                },
            ))
        })?
        .into_iter()
        .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_restores_one_batch_and_expires_only_old_hours() {
        let c = crate::test_support::database().unwrap();
        let ts = 10 * DAY_MS;
        c.execute(
            "INSERT INTO share_service_hours VALUES
             ('a',?1,'ann@example.org',100,0,0,0), ('a',?2,'ann@example.org',100,0,0,0),
             ('a',?3,'ann@example.org',1,0,0,0), ('a',?4,'ann@example.org',0,1,0,0)",
            params![ts - 8 * DAY_MS, ts - WEEK_MS, ts - WEEK_MS + HOUR_MS, ts],
        )
        .unwrap();
        let pending = Mutex::new(Pending::default());
        let key = ("a".to_owned(), ts, "ann@example.org".to_owned());
        let add = || {
            pending.lock().unwrap().add(
                key.clone(),
                Counts {
                    served: 1,
                    ..Default::default()
                },
            )
        };
        let read = || batch(&c, r#"{"a":"ANN@example.org"}"#, true, ts, WEEK_MS).unwrap()["a"];
        add();
        // Fail the cleanup after the UPSERT. Both operations must roll back.
        c.execute_batch(
            "CREATE TRIGGER refuse_prune BEFORE DELETE ON share_service_hours
            BEGIN SELECT RAISE(ABORT, 'retry'); END;",
        )
        .unwrap();
        assert!(drain(&pending, &c, ts).is_err());
        assert_eq!(read().served, 1);
        c.execute_batch("DROP TRIGGER refuse_prune").unwrap();
        add();
        drain(&pending, &c, ts).unwrap();
        drain(&pending, &c, ts).unwrap();
        assert_eq!(
            read(),
            Counts {
                served: 3,
                limited: 1,
                failed: 0,
                skipped: 0
            }
        );
        assert_eq!(
            c.query_row("SELECT min(hour_ms) FROM share_service_hours", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            ts - WEEK_MS
        );
    }

    #[test]
    fn capacity_includes_in_flight_keys_and_existing_counters_still_advance() {
        let mut p = Pending {
            writing: MAX_KEYS - 1,
            ..Default::default()
        };
        let key = ("a".to_owned(), 0, "a@example.org".to_owned());
        let served = Counts {
            served: 1,
            ..Default::default()
        };
        p.add(key.clone(), served);
        p.add(("b".into(), 0, "b@example.org".into()), served);
        p.add(key.clone(), served);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[&key].served, 2);
    }
}
