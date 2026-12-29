use super::*;
use crate::share_market::daily;
use outage::{OFFLINE, ROUTER_ENTRY};

const PUBLIC: &str = "probe_public_transport";
const CLIENT: &str = "probe_client_unreachable";

fn route(c: &Connection, ts: i64, status: &str, reason: &str) {
    c.execute(
        "INSERT INTO share_health_checks(share_id,checked_at,is_healthy,status,reason)
         VALUES(?1,?2,?3='healthy',?3,?4)",
        params![SHARE, ts / 1000, status, reason],
    )
    .unwrap();
}

fn reason(c: &Connection, ts: i64) -> Option<String> {
    daily::blocking_reason_tx(
        c,
        SHARE,
        "codex",
        DateTime::from_timestamp_millis(ts).unwrap(),
    )
    .unwrap()
}

#[test]
fn inactive_limits_are_specific_but_offline_still_comes_first() {
    let (c, _) = market();
    let at = T + MINUTE_MS;
    c.execute("UPDATE shares SET share_status='paused'", [])
        .unwrap();
    assert_eq!(reason(&c, at).as_deref(), Some("share_inactive"));
    c.execute(
        "UPDATE shares SET share_status='exhausted',token_limit=50,tokens_used=50",
        [],
    )
    .unwrap();
    assert_eq!(reason(&c, at).as_deref(), Some("share_tokens_exhausted"));
    route(&c, at, "unhealthy", PUBLIC);
    assert_eq!(reason(&c, at).as_deref(), Some("share_tokens_exhausted"));
    c.execute(
        "UPDATE shares SET share_status='expired',expires_at=?1,token_limit=-1",
        params![time(at).unwrap()],
    )
    .unwrap();
    assert_eq!(reason(&c, at).as_deref(), Some("share_expired"));
    route(&c, at, "unhealthy", "route_offline");
    assert_eq!(reason(&c, at).as_deref(), Some(OFFLINE));
}

#[test]
fn only_two_recent_verdicts_count_and_orders_use_the_same_reason() {
    let (c, id) = market();
    let at = T + MINUTE_MS;
    route(&c, at - 30_000, "unknown", PUBLIC);
    assert_eq!(reason(&c, at), None);
    route(&c, at, "unhealthy", PUBLIC);
    assert_eq!(reason(&c, at).as_deref(), Some(ROUTER_ENTRY));
    let error = offers::ready(&c, &offer(&c, &id).unwrap(), at)
        .err()
        .unwrap();
    assert_eq!(client_lease_reason(&error), ROUTER_ENTRY);
    route(&c, at + 10_000, "unknown", "probe_busy");
    route(&c, at + 30_000, "unhealthy", CLIENT);
    assert_eq!(reason(&c, at + 30_000).as_deref(), Some(ROUTER_ENTRY));
    assert_eq!(
        reason(&c, at + 5 * MINUTE_MS + 1000).as_deref(),
        Some(OFFLINE)
    );
    route(&c, at + MINUTE_MS, "unhealthy", "probe_client_error");
    assert_eq!(reason(&c, at + MINUTE_MS).as_deref(), Some(OFFLINE));
    route(&c, at + 2 * MINUTE_MS, "healthy", "probe_succeeded");
    assert_eq!(reason(&c, at + 2 * MINUTE_MS), None);
    assert_eq!(reason(&c, at + 8 * MINUTE_MS).as_deref(), Some(OFFLINE));
}

#[test]
fn an_entry_failure_never_hides_a_seller_block_even_with_a_stale_runtime() {
    for age in [1, 20] {
        let (c, _) = market();
        let at = T + age * MINUTE_MS;
        route(&c, at, "unhealthy", "probe_public_timeout");
        let check = |wanted| assert_eq!(reason(&c, at).as_deref(), Some(wanted));
        check(ROUTER_ENTRY);
        c.execute("UPDATE shares SET token_limit=0", []).unwrap();
        check("share_tokens_exhausted");
        c.execute("UPDATE shares SET token_limit=-1", []).unwrap();
        interruptions::block_account(&c, None);
        check("quota_blocked");
        interruptions::report_auth_failure(&c);
        check("authentication_failed");
        route(&c, at, "unhealthy", "route_offline");
        check(OFFLINE);
    }
}

fn evaluate(c: &Connection, ts: i64, status: &str, cause: &str) -> Option<(i64, String)> {
    route(c, ts, status, cause);
    atomic(c, |c| outage::evaluate(c, SHARE, ts)).unwrap();
    outage::current(c, SHARE).unwrap()
}

#[test]
fn switching_sides_closes_then_opens_without_resetting_the_exit_clock() {
    let (c, id) = market();
    let subscription = subscribed(&c, &buyer("ann"), &id, 30, T);
    let check = |ts, cause| evaluate(&c, ts, "unhealthy", cause).unwrap();
    let first = T + 30_000;
    let second = first + MINUTE_MS;
    let third = second + 30_000;
    assert_eq!(check(first, PUBLIC), (first, ROUTER_ENTRY.into()));
    assert_eq!(check(first + 30_000, CLIENT), (first, ROUTER_ENTRY.into()));
    assert_eq!(check(second, CLIENT), (second, OFFLINE.into()));
    assert_eq!(check(third, PUBLIC), (third, ROUTER_ENTRY.into()));
    assert_eq!(check(third, PUBLIC), (third, ROUTER_ENTRY.into()));
    assert_eq!(
        outage::spans(&c, SHARE, T).unwrap(),
        [
            Span {
                from: first,
                to: Some(second)
            },
            Span {
                from: second,
                to: Some(third)
            },
            Span {
                from: third,
                to: None
            },
        ]
    );
    let clock = settle::exit_view(&c, &sub(&c, &subscription).unwrap(), first + EXIT_MS)
        .unwrap()
        .unwrap();
    assert_eq!((clock.continuous_ms, clock.week_ms), (EXIT_MS, EXIT_MS));
    assert!(clock.allowed());
}

#[test]
fn only_the_runtime_that_aged_during_the_incident_gets_a_refresh_window() {
    let last = T + 20 * MINUTE_MS;
    for fresh in [true, false] {
        let (c, _) = market();
        let start = T + MINUTE_MS;
        let entry = Some((start, ROUTER_ENTRY.into()));
        assert_eq!(evaluate(&c, start, "unhealthy", PUBLIC), entry);
        assert_eq!(evaluate(&c, last, "unhealthy", PUBLIC), entry);
        let end = last + 10 * MINUTE_MS;
        assert_eq!(
            evaluate(&c, last + MINUTE_MS, "healthy", "probe_succeeded"),
            entry
        );
        assert_eq!(
            evaluate(&c, end - 1000, "healthy", "probe_succeeded"),
            entry
        );
        if fresh {
            alive(&c, end - 500);
            outage::evaluate(&c, SHARE, end - 500).unwrap();
            assert!(!outage::open(&c, SHARE).unwrap());
        } else {
            assert_eq!(
                evaluate(&c, end, "healthy", "probe_succeeded"),
                Some((end, "runtime_stale".into()))
            );
            assert_eq!(outage::spans(&c, SHARE, T).unwrap()[0].to, Some(end));
        }
    }
    let (c, _) = market();
    let stale = Some((last, "runtime_stale".into()));
    assert_eq!(evaluate(&c, last, "healthy", "probe_succeeded"), stale);
    assert_eq!(evaluate(&c, last + MINUTE_MS, "unhealthy", PUBLIC), stale);
}

#[test]
fn a_seller_block_takes_over_at_detection_even_during_refresh_grace() {
    for recovered in [false, true] {
        let (c, _) = market();
        let last = T + 20 * MINUTE_MS;
        evaluate(&c, last, "unhealthy", PUBLIC);
        if recovered {
            route(&c, last + 20_000, "healthy", "probe_succeeded");
        }
        interruptions::report_auth_failure(&c);
        let at = last + MINUTE_MS;
        outage::evaluate(&c, SHARE, at).unwrap();
        assert_eq!(
            outage::current(&c, SHARE).unwrap(),
            Some((at, "authentication_failed".into()))
        );
    }
}

#[test]
fn failing_requests_win_even_after_restart_and_never_relabel_an_interval() {
    let (c, _) = market();
    let judge = |since, ts| outage::judge_for_test(&c, SHARE, Some(ROUTER_ENTRY), since, 0, ts);
    judge(None, T);
    judge(Some(T - 10_000), T + MINUTE_MS);
    judge(None, T + 2 * MINUTE_MS);
    assert_eq!(
        outage::current(&c, SHARE).unwrap(),
        Some((T + MINUTE_MS, "requests_failing".into()))
    );
    assert_eq!(
        outage::spans(&c, SHARE, 0).unwrap()[0],
        Span {
            from: T,
            to: Some(T + MINUTE_MS)
        }
    );
}

#[test]
fn serving_a_request_or_model_after_the_earlier_failure_prevents_or_ends_entry_downtime() {
    for started in [false, true] {
        let (c, _) = market();
        let first = T + MINUTE_MS;
        if started {
            evaluate(&c, first, "unhealthy", PUBLIC);
            model_probe(&c, "gpt-5", "success", first + 10_000);
        } else {
            route(&c, first, "unhealthy", PUBLIC);
            c.execute("INSERT INTO share_request_health_evidence(
                share_id,scope_key,last_success_at,last_request_id,last_app_type,last_source,updated_at)
                VALUES(?1,'scope',?2,'r','codex','router_proxy',?2)",
                params![SHARE, first / 1000 + 10]).unwrap();
        }
        let second = first + 30_000;
        assert_eq!(evaluate(&c, second, "unhealthy", PUBLIC), None);
        let spans = outage::spans(&c, SHARE, 0).unwrap();
        assert_eq!(spans.len(), usize::from(started));
        if started {
            assert_eq!(spans[0].to, Some(second));
        }
        let third = second + 30_000;
        assert_eq!(
            evaluate(&c, third, "unhealthy", PUBLIC),
            Some((third, ROUTER_ENTRY.into()))
        );
    }
}
