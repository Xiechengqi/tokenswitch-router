//! Entry outages affect billing and idle time. A healthy tunnel remains a healthy seller sample.
use super::*;
use crate::{proxy::ProxyRegistry, store::AppStore};

#[derive(Clone, Copy)]
struct Evidence {
    // Matching failures among the latest two observations within three minutes.
    recent_failures: i64,
    public_success: bool,
    previous_mark: bool,
    failure_since: i64,
    last_request: Option<i64>,
    // Online and heard since the main site went down, if it did.
    entry_heartbeats: Option<(i64, i64)>,
}

fn should_mark(e: Evidence) -> bool {
    if e.recent_failures != 2 {
        return false;
    }
    if !e.public_success && !e.previous_mark {
        return false;
    }
    if e.last_request.is_some_and(|at| at >= e.failure_since) {
        return false;
    }
    if let Some((online, heard)) = e.entry_heartbeats
        && heard > online / 2
    {
        return false;
    }
    true
}

fn evidence_tx(
    c: &Connection,
    host: &str,
    lease: &str,
    now: i64,
    last_request: Option<i64>,
    entry_heartbeats: Option<(i64, i64)>,
) -> Result<Evidence, AppError> {
    // Limit before testing the reason: a busy, forwarded or successful check
    // must break the pair. Look further back only for the baseline and the
    // start of the uninterrupted failure, which may predate both checks.
    c.query_row(
        "WITH recent AS (
            SELECT status,reason FROM installation_health_checks
            WHERE installation_id=?1 AND checked_at BETWEEN ?2-180 AND ?2
            ORDER BY checked_at DESC,id DESC LIMIT 2
         )
         SELECT count(*),
            EXISTS(SELECT 1 FROM installation_health_checks
                WHERE installation_id=?1 AND checked_at BETWEEN ?2-86400 AND ?2
                  AND status='healthy' AND reason='probe_succeeded'),
            EXISTS(SELECT 1 FROM online_client_events
                WHERE lease_id=?4 AND event_key='entry_down:'||(?2/300-1)),
            coalesce((SELECT min(checked_at) FROM installation_health_checks
                WHERE installation_id=?1 AND status='unknown' AND reason=?3
                  AND checked_at BETWEEN coalesce((
                    SELECT checked_at FROM installation_health_checks
                    WHERE installation_id=?1 AND checked_at<=?2 AND (status!='unknown' OR reason IS NOT ?3)
                    ORDER BY checked_at DESC,id DESC LIMIT 1),0) AND ?2),0)
         FROM recent WHERE status='unknown' AND reason=?3",
        params![host, now, crate::client_web_probe::ENTRY_FAILURE, lease],
        |r| Ok(Evidence {
            recent_failures: r.get(0)?,
            public_success: r.get(1)?,
            previous_mark: r.get(2)?,
            failure_since: r.get(3)?,
            last_request,
            entry_heartbeats,
        }),
    ).market()
}

pub(super) fn mark_tx(
    c: &Connection,
    store: &AppStore,
    proxy: &ProxyRegistry,
    host: &str,
    lease: &str,
    now: i64,
) -> Result<bool, AppError> {
    let evidence = store.entry_heartbeats_tx(c).and_then(|counts| {
        evidence_tx(c, host, lease, now, proxy.last_client_request(host), counts)
    });
    let evidence = match evidence {
        Ok(e) => e,
        Err(error) => {
            tracing::warn!(installation_id=host, %error, "could not verify Client entry outage");
            return Ok(false);
        }
    };
    if should_mark(evidence) {
        record_tx(c, lease, now)?;
    }
    Ok(true)
}

pub(super) fn record_tx(c: &Connection, lease: &str, now: i64) -> Result<(), AppError> {
    c.execute(
        "INSERT OR IGNORE INTO online_client_events(lease_id,event_key,kind,recorded_at)
         SELECT id,'entry_down:'||?2,'entry_down',?3 FROM online_client_leases
         WHERE id=?1 AND state='active' AND activated_at<=?3 AND released_at IS NULL AND cutoff_at IS NULL",
        params![lease, now/300, now],
    ).market()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_web_probe::ENTRY_FAILURE;

    fn check(c: &Connection, at: i64, reason: &str) {
        c.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status,reason)
                   VALUES('host-1',?1,?2,CASE WHEN ?2 THEN 'healthy' ELSE 'unknown' END,?3)",
            params![at, reason=="probe_succeeded", reason]).unwrap();
    }

    #[test]
    fn only_the_latest_pair_counts_but_an_earlier_request_in_the_same_outage_vetoes_it() {
        let c = crate::test_support::database().unwrap();
        let now = 100_000;
        let mark =
            |request| should_mark(evidence_tx(&c, "host-1", "lease", now, request, None).unwrap());
        assert!(!mark(None));
        check(&c, now - 86_401, "probe_succeeded");
        check(&c, now - 900, ENTRY_FAILURE);
        check(&c, now - 600, ENTRY_FAILURE);
        assert!(!mark(None));
        check(&c, now - 180, ENTRY_FAILURE);
        assert!(!mark(None));
        check(&c, now - 150, ENTRY_FAILURE);
        assert!(!mark(None)); // Never proven within the last day.
        check(&c, now - 86_400, "probe_succeeded");
        assert!(mark(None));
        assert!(!mark(Some(now - 500)));
        assert!(mark(Some(now - 901)));
        check(&c, now - 120, "public_probe_failed_backend_reachable");
        check(&c, now - 90, ENTRY_FAILURE);
        assert!(!mark(None));
        check(&c, now - 60, ENTRY_FAILURE);
        assert!(mark(Some(now - 500)));
        check(&c, now - 30, "probe_busy");
        assert!(!mark(None));
    }

    #[test]
    fn missing_evidence_does_not_fail_the_market_probe() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let empty = Connection::open_in_memory().unwrap();
        mark_tx(
            &empty,
            &store,
            &crate::proxy::ProxyRegistry::default(),
            "host",
            "lease",
            900,
        )
        .unwrap();
    }

    #[test]
    fn stale_or_single_failure_after_startup_is_inconclusive_even_with_a_baseline() {
        let c = crate::test_support::database().unwrap();
        check(&c, 100, "probe_succeeded");
        check(&c, 200, ENTRY_FAILURE);
        check(&c, 230, ENTRY_FAILURE);
        for (now, mark) in [(380, true), (381, false), (411, false)] {
            assert_eq!(
                should_mark(evidence_tx(&c, "host-1", "lease", now, None, None).unwrap()),
                mark
            );
        }
    }

    #[test]
    fn only_corroborated_public_failures_count_against_the_platform() {
        let wildcard = Evidence {
            recent_failures: 2,
            public_success: true,
            previous_mark: false,
            failure_since: 100,
            last_request: None,
            entry_heartbeats: None,
        };
        assert!(should_mark(wildcard));
        for recent_failures in [0, 1] {
            assert!(!should_mark(Evidence {
                recent_failures,
                ..wildcard
            }));
        }
        let unproven = Evidence {
            public_success: false,
            ..wildcard
        };
        assert!(!should_mark(unproven));
        assert!(should_mark(Evidence {
            previous_mark: true,
            ..unproven
        }));
        for (at, mark) in [(99, true), (100, false), (150, false)] {
            assert_eq!(
                should_mark(Evidence {
                    last_request: Some(at),
                    ..wildcard
                }),
                mark
            );
        }
        // No elapsed-time exception for billing, including after an hour.
        for (online, heard, mark) in [
            (3, 2, false),
            (3, 1, true),
            (2, 1, true),
            (1, 1, false),
            (0, 0, true),
        ] {
            assert_eq!(
                should_mark(Evidence {
                    entry_heartbeats: Some((online, heard)),
                    ..wildcard
                }),
                mark
            );
        }
    }
}
