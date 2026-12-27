use super::*;

#[test]
fn calls_only_show_this_buyers_recent_text_requests_on_this_share() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    assert!(matches!(
        views::calls(&c, "bob", &id, 0, T),
        Err(AppError::NotFound(_))
    ));
    let latest = |since, now| views::calls(&c, "ann", &id, since, now).unwrap()["call"].clone();
    let log = |at: i64,
               share: &str,
               who: &str,
               family: &str,
               status: i64,
               health: bool,
               kind: &str| {
        c.execute(
            "INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
                app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
                cache_creation_tokens,is_streaming,user_email,client_family,created_at,started_at_ms,is_health_check,request_kind)
             VALUES(?1,'client-a',?2,?2,'p','p','codex','upstream','asked',?3,1,1,1,0,0,0,?4,?5,?6,?7,?8,?9)",
            params![at.to_string(), share, status, buyer(who).email, family, at / 1000, at, health, kind],
        ).unwrap();
    };
    log(T - 1, SHARE, "ann", "codex", 200, false, "text");
    log(T + 5, SHARE, "bob", "codex", 200, false, "text");
    log(T + 6, "other", "ann", "codex", 200, false, "text");
    log(T + 7, SHARE, "ann", "codex", 200, true, "text");
    log(T + 8, SHARE, "ann", "codex", 200, false, "image");
    assert!(latest(0, T + 10).is_null());

    log(T, SHARE, "ann", "codex", 401, false, "text");
    assert_eq!(
        latest(T, T + 10),
        json!({"atMs": T, "ok": false, "status": 401, "tool": "codex", "model": "asked"})
    );
    assert!(latest(T + 1, T + 10).is_null());
    assert!(latest(0, T + HOUR_MS + 1).is_null());
    for (at, family, tool) in [
        (T + 1, "claude-code", Some("claude")),
        (T + 2, "gemini-cli", Some("gemini")),
        (T + 3, "other", None),
    ] {
        log(at, SHARE, "ann", family, 200, false, "text");
        assert_eq!(
            latest(0, T + 10),
            json!({"atMs": at, "ok": true, "status": 200, "tool": tool, "model": "asked"})
        );
    }
}

#[test]
fn ever_used_counts_past_days_and_unpriced_requests_before_settlement() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let bob = subscribed(&c, &buyer("bob"), &offer, 30, T);
    let seen =
        |who| views::mine(&c, &buyer(who), T + DAY_MS).unwrap()["items"][0]["everUsed"].clone();
    assert_eq!(seen("ann"), false);
    used(&c, &ann, day_of(T), 1, true);
    assert_eq!(seen("ann"), true);

    let s = sub(&c, &bob).unwrap();
    snapshot(&c, &bob, 0, T, 1);
    assert_eq!(seen("bob"), false);
    let mut p = projection(&s, 0, T, 2);
    p.unpriced_requests = Some(1);
    usage::snapshot_at_tx(&c, SHARE, Some(&s.entitlement), &p, T).unwrap();
    assert_eq!(seen("bob"), true);
    assert!(
        views::detail(&c, &s, true, T)
            .unwrap()
            .get("everUsed")
            .is_none()
    );
}

#[test]
fn trial_uses_latest_projection_and_only_an_allowed_bound_probe() {
    let (c, offer) = market();
    let id = orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
    client(&c, true, T);
    let s = sub(&c, &id).unwrap();
    let view = || views::detail(&c, &s, false, T).unwrap();
    assert_eq!(view()["everUsed"], false);
    assert!(view()["sampleModel"].is_null());
    for n in [0, 1] {
        let mut p = projection(&s, n.into(), T + n, 1);
        p.window_id = format!("Trial-{n}");
        c.execute(
            "INSERT INTO share_value_quota_projections(installation_id,share_id,email,policy_epoch,window_id,usage_watermark,payload_json,synced_at_ms)
             VALUES('client-a',?1,?2,'test',?3,1,?4,?5)",
            params![SHARE, s.email, p.window_id, json!(p).to_string(), T+n],
        ).unwrap();
        assert_eq!(view()["everUsed"], n > 0);
    }
    for (policy, expected) in [
        (json!({"mode":"passthrough"}), Some("wire")),
        (
            json!({"mode":"passthrough","requestFilter":{"mode":"allowlist","models":["other"]}}),
            None,
        ),
        (json!({"mode":"single","upstreamModel":"other"}), None),
        (
            json!({"mode":"single","upstreamModel":"wire"}),
            Some("wire"),
        ),
    ] {
        let runtime = json!({"codex":{"app":"codex","kind":"openai","modelPolicy":policy,"modelProbe":{
            "apiType":"responses","requestedModel":"requested","wireModel":"wire","method":"POST",
            "path":"/v1/responses","body":{},"stream":false,"responseMode":"text","payloadRevision":1
        }}});
        c.execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
            params![runtime.to_string(), SHARE],
        )
        .unwrap();
        assert_eq!(view()["sampleModel"], json!(expected));
    }
    assert!(
        views::detail(&c, &s, true, T)
            .unwrap()
            .get("sampleModel")
            .is_none()
    );
}
