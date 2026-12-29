use super::*;
use rand::{Rng, SeedableRng, rngs::StdRng, seq::SliceRandom};
use serde_json::json;

fn fixture(c: &Connection, end: i64) {
    let mut rng = StdRng::seed_from_u64(13);
    let mut insert = c.prepare(
        "INSERT INTO llm_request_metrics
         (timestamp,service_ended_at,route_type,status,share_id,subdomain,gateway_id,
          requested_model,actual_model,http_status,stream_status,stream_started,stream_completed,
          latency_ms,ttft_ms,usage_state,usage_estimated,total_tokens,input_tokens,output_tokens,
          cache_usage_observed,cache_read_tokens,error_kind,attempt_group,attempt_number,request_kind)
         VALUES (?1,?2,'direct',?3,?4,?5,?6,?7,?8,?9,?3,1,?3='completed',
                 ?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)"
    ).unwrap();
    for i in 0..512 {
        let at = end - rng.gen_range(-12..=930);
        let start = at - rng.gen_range(0..=50);
        let (status, http, kind) = *[
            ("completed", 200, ""),
            ("pending", 200, ""),
            ("timeout", 504, ""),
            ("client_cancelled", 499, ""),
            ("error", 429, "rate_limited"),
            ("error", 409, "concurrency_limited"),
            ("error", 500, ""),
            ("completed", 200, ""),
        ]
        .choose(&mut rng)
        .unwrap();
        let (share, name) = *[
            (
                Some("rename"),
                Some(if at < end - 300 { "old" } else { "new" }),
            ),
            (Some("rename"), None),
            (Some("reused"), Some("new")),
            (Some("bare"), Some("")),
            (Some("id"), None),
            (Some(""), Some("ignored")),
            (None, None),
            (Some("private"), Some("private@example.test")),
        ]
        .choose(&mut rng)
        .unwrap();
        let models = [
            Some("a"),
            Some("b"),
            Some("c"),
            Some("sk-redacted"),
            Some(""),
            None,
        ];
        let usage = *[
            "observed",
            "observed",
            "pending",
            "estimated",
            "missing",
            "legacy",
        ]
        .choose(&mut rng)
        .unwrap();
        insert
            .execute(params![
                start,
                at,
                status,
                share,
                name,
                [Some("gw"), Some(""), None][i % 3],
                models.choose(&mut rng).unwrap(),
                models.choose(&mut rng).unwrap(),
                http,
                rng.gen_range(0..=26) * 101,
                rng.gen_range(0..=9) * 10,
                usage,
                i % 11 == 0,
                (i % 19 != 0).then_some(100 + i % 6),
                (i % 5 != 0).then_some(80),
                (i % 7 != 0).then_some(i % 26),
                i % 4 != 0,
                (i % 6 != 0).then_some(i % 25),
                kind,
                (i % 4 != 0).then(|| format!("retry-{}", i / 4)),
                i % 4,
                if i % 17 == 0 { "image" } else { "text" }
            ])
            .unwrap();
    }
    // Explicit ties, starts without completions, completions without starts,
    // a retry superseded outside the window and a name known only at start.
    for key in ["tie-b", "tie-a"] {
        c.execute(
            "INSERT INTO llm_request_metrics
             (timestamp,service_ended_at,route_type,status,share_id,actual_model,http_status,latency_ms)
             VALUES (?1-900,?1-900,'direct','error',?2,?2,504,101)",params![end,key]).unwrap();
    }
    c.execute(
        "INSERT INTO llm_request_metrics
         (timestamp,service_ended_at,route_type,status,share_id,subdomain,actual_model,http_status,attempt_group,attempt_number)
         VALUES (?1-901,?1-1,'direct','error','early','before','early',504,'outside',2),
                (?1-1,?1,'direct','error','late','after','late',504,'outside',3),
                (?1-1,?1+1,'direct','error','late',NULL,'late',504,NULL,NULL)",[end]).unwrap();
}

#[tokio::test]
async fn all_window_results_match_the_original_sql_exactly() {
    let dir = TestDirectory::new().unwrap();
    let store = MetricsStore::new(dir.path().join("metrics.db"), 7);
    let c = store.open().unwrap();
    let end = chrono::Utc::now().timestamp() - 3600;
    fixture(&c, end);
    for (end, seconds, step) in [(end, 900, 15), (end - 7, 311, 47), (end - 2000, 60, 15)] {
        let start = end - seconds;
        let range = format!("{seconds}s");
        let snapshot = store.llm_snapshot_at(seconds, Some(end)).await.unwrap();
        assert_eq!(
            json!(snapshot),
            json!(legacy::load_llm_snapshot(&c, seconds, end).unwrap())
        );
        let series = store
            .series(
                range.clone(),
                format!("{step}s"),
                Some("llm".into()),
                Some(end),
            )
            .await
            .unwrap();
        assert_eq!(
            json!(series.llm),
            json!(legacy::load_llm_series(&c, start, end, step).unwrap())
        );
        for by in [
            "tokens",
            "requests",
            "latency",
            "errors",
            "share",
            "share-performance",
            "gateway",
        ] {
            let top = store
                .llm_top(range.clone(), by.into(), 50, Some(end))
                .await
                .unwrap();
            assert_eq!(
                json!(top.items),
                json!(legacy::load_llm_top(&c, start, end, by, 50).unwrap()),
                "{by}"
            );
        }
        let unserved = store
            .llm_unserved(range.clone(), 20, Some(end))
            .await
            .unwrap();
        assert_eq!(
            json!(unserved),
            json!(legacy::unserved(&c, range.clone(), start, end, 20).unwrap())
        );
        let reliability = store
            .llm_reliability(range.clone(), 10, Some(end))
            .await
            .unwrap();
        let (total, substituted, success, items) =
            legacy::load_llm_reliability(&c, start, end, 10).unwrap();
        assert_eq!(
            json!(reliability),
            json!({
                "range":range,"totalRequests":total,"substitutedRequests":substituted,
                "substitutionRate": if total==0 {0.} else {substituted as f64 / total as f64},
                "substitutionSuccessRate":success,"items":items
            })
        );
    }
}

/// Compare both algorithms on a large database and print how long each takes.
/// Times are reported, never asserted: they depend on the machine.
#[test]
#[ignore = "set TOKENSWITCH_METRICS_BENCH_DB to a synthetic metrics database"]
fn large_windows_match_the_original_sql() {
    use std::time::{Duration, Instant};
    let path = std::env::var_os("TOKENSWITCH_METRICS_BENCH_DB").unwrap();
    let c = MetricsStore::new(path.into(), 30).open().unwrap();
    let end: i64 = c
        .query_row(
            "SELECT MAX(timestamp)+1 FROM llm_request_metrics",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for (range, seconds, step) in [
        ("24h", 86400, 300),
        ("7d", 604800, 900),
        ("30d", 2592000, 900),
    ] {
        let start = end - seconds;
        for _ in 0..2 {
            let at = Instant::now();
            let new = llm::scan(&c, start, end, step, at + Duration::from_secs(600)).unwrap();
            let scan = at.elapsed();
            let at = Instant::now();
            let snapshot = legacy::load_llm_snapshot(&c, seconds, end).unwrap();
            let series = legacy::load_llm_series(&c, start, end, step).unwrap();
            let tops = ["tokens", "share-performance"]
                .map(|by| (by, legacy::load_llm_top(&c, start, end, by, 50).unwrap()));
            let unserved = legacy::unserved(&c, String::new(), start, end, 20).unwrap();
            let reliability = legacy::load_llm_reliability(&c, start, end, 10).unwrap();
            println!(
                "{range}: {} requests, one scan {scan:?}, original queries {:?}",
                (new.snapshot.rpm * seconds as f64 / 60.0).round(),
                at.elapsed()
            );
            assert_eq!(json!(new.snapshot), json!(snapshot));
            assert_eq!(json!(new.series), json!(series));
            for (by, items) in tops {
                assert_eq!(json!(new.top(by, 50)), json!(items), "{by}");
            }
            assert_eq!(new.unserved.total_requests, unserved.total_requests);
            assert_eq!(new.unserved.total_groups, unserved.total_groups);
            assert_eq!(new.reliability.total_requests, reliability.0);
            assert_eq!(new.reliability.substituted_requests, reliability.1);
        }
    }
}
