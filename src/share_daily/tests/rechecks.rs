use super::*;
use crate::store::tests::{model_health_slot_result, model_probe_epoch_input};

#[test]
fn only_unresolved_upstream_outages_on_reachable_usable_accounts_are_rechecked() {
    let (c, _) = market();
    let waiting = || {
        outage::pending_rechecks(&c.page(), T / 1000, T / 1000 + 60)
            .unwrap()
            .contains_key(SHARE)
    };
    assert!(!waiting());
    outage::judge_for_test(&c, SHARE, None, Some(T), 0, T + 1);
    assert!(waiting());
    for cause in [
        "share_offline",
        "authentication_failed",
        "quota_blocked",
        "router_entry",
        "model_unavailable",
    ] {
        c.execute("UPDATE share_daily_outages SET reason=?1", params![cause])
            .unwrap();
        assert_eq!(waiting(), cause == "model_unavailable");
    }
    c.execute("DELETE FROM share_health_checks", []).unwrap();
    assert!(!waiting());
    alive(&c, T + 1000);
    assert!(waiting());
    interruptions::report_auth_failure(&c);
    assert!(!waiting());
    interruptions::block_account(&c, None);
    assert!(!waiting());
    interruptions::block_account(&c, Some(T + HOUR_MS));
    c.execute(
        "UPDATE shares SET app_runtimes_json=json_set(app_runtimes_json,
        '$.codex.quotaBlocked',json('false'),'$.codex.quota.availability','rate_limited')",
        [],
    )
    .unwrap();
    assert!(!waiting());
    c.execute("UPDATE shares SET app_runtimes_json='{}'", [])
        .unwrap();
    model_probe(&c, "model", "failed", T + 10_000);
    assert!(waiting());
    model_probe(&c, "model", "success", T + 20_000);
    assert!(!waiting(), "stop before the next outage sweep");
}

#[tokio::test]
async fn rechecks_restore_service_without_advancing_failures_or_rewriting_the_calendar() {
    let slot = (Utc::now().timestamp().div_euclid(1800) - 1) * 1800;
    for count in [2, 3] {
        let (c, _) = market();
        let store = order_failures::router(&c);
        let input = model_probe_epoch_input(SHARE, "health-fingerprint");
        let epoch = store
            .sync_share_model_probe_epoch(SHARE, slot, Some(&input))
            .await
            .unwrap()
            .unwrap();
        let result =
            |status, offset| model_health_slot_result(status, slot + offset, "client-a", SHARE);
        let regular = result("failed", 0);
        for i in 1..count {
            model_probe(
                &c,
                &input.requested_model,
                "failed",
                (slot - i * 1800) * 1000,
            );
        }
        let token = store
            .claim_share_model_health_slot(
                SHARE,
                slot,
                &epoch,
                "codex",
                "openai",
                &input.requested_model,
                &regular.source,
                slot,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            store
                .finish_share_model_health_slot(SHARE, slot, &token, regular)
                .await
                .unwrap()
        );
        let at = slot * 1000;
        alive(&c, at);
        if count == 2 {
            outage::judge_for_test(&c, SHARE, None, Some(at), 0, at + 1);
        }
        outage::evaluate(&c, SHARE, at + 2000).unwrap();
        let cause = if count == 2 {
            "requests_failing"
        } else {
            "model_unavailable"
        };
        let current = || {
            outage::current(&c, SHARE)
                .unwrap()
                .map(|(_, reason)| reason)
        };
        assert_eq!(current().as_deref(), Some(cause));
        let open = outage::pending_rechecks(&c.page(), slot, slot + 180).unwrap();
        assert!(open[SHARE].slot_settled);

        assert!(
            !store
                .finish_share_model_recheck(SHARE, &epoch, result("failed", 180))
                .await
                .unwrap()
        );
        outage::evaluate(&c, SHARE, at + 181_000).unwrap();
        assert_eq!(current().as_deref(), Some(cause));
        assert_eq!(
            total(
                &c,
                "SELECT COUNT(*) FROM share_model_health_checks WHERE status='failed'"
            ),
            count
        );
        assert!(
            !store
                .finish_share_model_recheck(SHARE, "obsolete", result("success", 300))
                .await
                .unwrap()
        );
        assert!(
            store
                .finish_share_model_recheck(SHARE, &epoch, result("success", 360))
                .await
                .unwrap()
        );
        let back = at + 370_000;
        alive(&c, back);
        outage::evaluate(&c, SHARE, back).unwrap();
        assert_eq!(current(), None);
        assert_eq!(outage::spans(&c, SHARE, 0).unwrap()[0].to, Some(back));
        assert_eq!(
            total(&c, "SELECT COUNT(*) FROM share_model_health_slots"),
            1
        );
        assert_eq!(
            total(
                &c,
                "SELECT COUNT(*) FROM share_model_health_slots WHERE status='failed' AND outcome='failure'"
            ),
            1
        );
    }
}
