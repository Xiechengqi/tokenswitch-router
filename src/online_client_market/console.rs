//! Read the existing public console probes. A control reply alone does not
//! tell us whether the tenant can reach the workspace through Router.
use super::*;

pub(super) const ERROR: &str = "console_unreachable";
pub(crate) const FAILURES: &str = "('public_probe_failed_backend_reachable',
                 'probe_failure_confirmed','route_offline','route_reconnecting')";

// The caller supplies SQL expressions for the host and the previous verdict.
// Keep the range bounded even when a failure has lasted for days.
pub(crate) fn verdict_sql(host: &str, was_down: &str) -> String {
    format!(
        "SELECT CASE WHEN {was_down}
            THEN count(*) FILTER (WHERE reason='probe_succeeded' AND checked_at>=?1-180)=0
            ELSE count(*) FILTER (WHERE reason='probe_succeeded')=0
             AND count(*) FILTER (WHERE reason IN {FAILURES})>=15 END
         FROM installation_health_checks
         WHERE installation_id={host} AND checked_at BETWEEN ?1-600 AND ?1"
    )
}

pub(super) fn unreachable(c: &Connection, host: &str, previous: Option<&str>, now: i64) -> bool {
    c.query_row(
        &verdict_sql("?2", "?3"),
        params![now, host, previous == Some(ERROR)],
        |r| r.get(0),
    )
    .unwrap_or_else(|error| {
        tracing::warn!(installation_id=host, %error, "could not check Client console");
        false
    })
}

// Match entry_heartbeats_tx's population, including Clients outside the
// market. Count each online installation once, regardless of probe frequency.
pub(crate) fn widespread(c: &Connection, now: i64) -> crate::db::Result<bool> {
    let verdict = verdict_sql("i.id", "l.probe_error='console_unreachable'");
    c.query_row(
        &format!(
            "SELECT failed>=2 AND failed*2>=online FROM (
                SELECT count(*) AS online, count(*) FILTER (WHERE ({verdict})) AS failed
                FROM installation_notification_state ns
                JOIN installations i ON i.id=ns.installation_id
                LEFT JOIN online_client_listings l ON l.installation_id=i.id
                WHERE ns.monitoring_enabled=1 AND ns.presence_state='online'
                  AND i.client_activated_at IS NOT NULL)"
        ),
        params![now],
        |r| r.get(0),
    )
}

#[cfg(test)]
pub(super) fn failures(c: &Connection, id: &str, now: i64) {
    c.execute(
        "WITH RECURSIVE checks(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM checks WHERE n<14)
         INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason)
         SELECT ?1,?2-n*30,0,'public_probe_failed_backend_reachable' FROM checks",
        params![id, now],
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 100_000;

    fn check(c: &Connection, at: i64, reason: &str) {
        c.execute(
            "INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason)
             VALUES('host',?1,?2,?3)",
            params![at, reason == "probe_succeeded", reason],
        )
        .unwrap();
    }

    #[test]
    fn only_conclusive_failures_count_and_one_success_vetoes_the_window() {
        let c = crate::test_support::database().unwrap();
        let down = || unreachable(&c, "host", None, NOW);
        for n in 0..20 {
            check(&c, NOW - n * 30, crate::client_web_probe::ENTRY_FAILURE);
        }
        assert!(!down());
        failures(&c, "other", NOW);
        check(&c, NOW - 601, "route_offline");
        check(&c, NOW - 300, "probe_busy");
        check(&c, NOW - 310, "route_changed");
        for n in 0..14 {
            let reason = [
                "route_offline",
                "route_reconnecting",
                "probe_failure_confirmed",
                "public_probe_failed_backend_reachable",
            ][n % 4];
            check(&c, NOW - n as i64 * 30, reason);
        }
        assert!(!down());
        check(&c, NOW - 600, "route_offline");
        check(&c, NOW + 1, "probe_succeeded");
        assert!(down());
        check(&c, NOW - 270, "probe_succeeded");
        assert!(!down());
    }

    #[test]
    fn short_production_run_with_successes_on_either_side_stays_rentable() {
        let c = crate::test_support::database().unwrap();
        check(&c, NOW - 480, "probe_succeeded");
        failures(&c, "host", NOW - 30);
        check(&c, NOW, "public_probe_failed_backend_reachable");
        assert!(!unreachable(&c, "host", None, NOW));
        check(&c, NOW + 30, "probe_succeeded");
        assert!(!unreachable(&c, "host", None, NOW + 30));
    }

    #[test]
    fn a_restart_preserves_the_previous_verdict_until_recent_success() {
        let c = crate::test_support::database().unwrap();
        let down = || unreachable(&c, "host", Some(ERROR), NOW);
        assert!(!unreachable(&c, "host", None, NOW));
        assert!(down());
        check(&c, NOW - 181, "probe_succeeded");
        assert!(down());
        check(&c, NOW - 180, "probe_succeeded");
        assert!(!down());
        let empty = Connection::open_in_memory().unwrap();
        assert!(!unreachable(&empty, "host", None, NOW));
    }

    #[test]
    fn widespread_requires_two_and_at_least_half_of_monitored_online_activated_clients() {
        let c = crate::test_support::database().unwrap();
        for n in 1..=5 {
            let id = format!("host-{n}");
            crate::test_support::online_listing(&c, &id, "seller", "s@example.test");
            c.execute(
                "INSERT INTO installation_notification_state
                (installation_id,monitoring_enabled,presence_state,created_at,updated_at)
                VALUES(?1,1,'online','now','now')",
                params![id],
            )
            .unwrap();
            if n <= 2 {
                failures(&c, &id, NOW);
            }
            assert_eq!(widespread(&c, NOW).unwrap(), (2..=4).contains(&n));
        }
        c.execute(
            "UPDATE installation_notification_state SET presence_state='offline'
                   WHERE installation_id='host-5'",
            [],
        )
        .unwrap();
        assert!(widespread(&c, NOW).unwrap());
        c.execute(
            "UPDATE installation_notification_state SET monitoring_enabled=0
                   WHERE installation_id='host-2'",
            [],
        )
        .unwrap();
        assert!(!widespread(&c, NOW).unwrap());
    }

    #[test]
    fn check_seeks_the_host_and_time_range() {
        let c = crate::test_support::database().unwrap();
        let sql = format!("EXPLAIN QUERY PLAN {}", verdict_sql("?2", "?3"));
        let plan = c
            .prepare(&sql)
            .unwrap()
            .query_map(params![NOW, "host", false], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(
            plan.contains("idx_installation_health_checks (installation_id=? AND checked_at")
                && !plan.contains("SCAN installation_health_checks"),
            "{plan}"
        );
    }
}
