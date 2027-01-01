use super::*;
use crate::share_daily::tests::{T, market, share};

fn fixture(id: &str) -> Connection {
    let (c, _) = market();
    share(&c, id);
    c.execute("UPDATE share_daily_offers SET share_id=?1", params![id])
        .unwrap();
    watch_test_buyer(id, "buyer");
    route(&c, id, T, "healthy", "probe_succeeded");
    c
}

fn route(c: &Connection, id: &str, at: i64, status: &str, reason: &str) {
    c.execute(
        "INSERT INTO share_health_checks(share_id,checked_at,is_healthy,status,reason)
         VALUES(?1,?2,?3='healthy',?3,?4)",
        params![id, at / 1000, status, reason],
    )
    .unwrap();
}

fn failures(id: &str, from: i64, offline: &[bool]) {
    let mut seen = SEEN.lock().unwrap();
    for (i, &offline) in offline.iter().enumerate() {
        let failure = Failure {
            at: from + i as i64 * 1000,
            offline,
            status: if offline { 503 } else { 502 },
        };
        seen.entry(id.into())
            .or_default()
            .failed(failure, 3, 5 * MINUTE_MS);
    }
}

#[test]
fn only_a_newer_public_success_ends_each_offline_streak() {
    let id = "reconnecting";
    let c = fixture(id);
    let tick = |at| {
        evaluate(&c, id, at).unwrap();
        current(&c, id).unwrap()
    };
    let first = T + 1000;
    failures(id, first, &[true; 3]);
    let down = Some((first, OFFLINE.into()));
    assert_eq!(tick(T + 5_000), down);
    // Even after reaching the threshold, every missing tunnel still counts.
    route(&c, id, T + 10_000, "healthy", "probe_succeeded");
    failures(id, T + 11_000, &[true]);
    assert_eq!(tick(T + 15_000), down);
    route(&c, id, T + 20_000, "unhealthy", "probe_public_transport");
    assert_eq!(tick(T + 25_000), down);
    route(&c, id, T + 30_000, "healthy", "probe_succeeded");
    assert_eq!(tick(T + 40_000), None);
    assert_eq!(last_failure(id), None);

    let second = T + 50_000;
    failures(id, second, &[true; 3]);
    assert_eq!(tick(T + 60_000), Some((second, OFFLINE.into())));
    route(&c, id, T + 70_000, "healthy", "probe_succeeded");
    assert_eq!(tick(T + 80_000), None);
    assert_eq!(
        spans(&c, id, T).unwrap(),
        [
            Span {
                from: first,
                to: Some(T + 40_000)
            },
            Span {
                from: second,
                to: Some(T + 80_000)
            },
        ]
    );
}

#[test]
fn a_short_offline_streak_between_ticks_is_still_recorded_once() {
    let id = "brief-disconnect";
    let c = fixture(id);
    failures(id, T + 1000, &[true; 3]);
    route(&c, id, T + 10_000, "healthy", "probe_succeeded");
    for offset in [20_000, 40_000] {
        evaluate(&c, id, T + offset).unwrap();
    }
    assert_eq!(
        spans(&c, id, T).unwrap(),
        [Span {
            from: T + 1000,
            to: Some(T + 20_000)
        }]
    );
}

#[test]
fn reconnecting_only_removes_the_offline_part_of_a_mixed_streak() {
    for (id, enough) in [("mixed-two", false), ("mixed-three", true)] {
        let c = fixture(id);
        failures(id, T + 1000, &[true, false, false]);
        evaluate(&c, id, T + 5000).unwrap();
        assert_eq!(current(&c, id).unwrap(), Some((T + 1000, REQUESTS.into())));
        if enough {
            failures(id, T + 6000, &[false, true]);
            evaluate(&c, id, T + 8000).unwrap();
            assert_eq!(last_failure(id), Some(503));
        }
        route(&c, id, T + 10_000, "healthy", "probe_succeeded");
        evaluate(&c, id, T + 20_000).unwrap();
        assert_eq!(last_failure(id), Some(502));
        assert_eq!(failure_count(id), if enough { 3 } else { 2 });
        assert_eq!(open(&c, id).unwrap(), enough);
        if enough {
            assert_eq!(current(&c, id).unwrap(), Some((T + 1000, REQUESTS.into())));
        }
    }
}
