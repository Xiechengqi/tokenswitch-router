use super::*;
use crate::proxy::{
    ProxyRegistry,
    tests::{proxy_test_config, proxy_test_state},
};
use std::sync::Arc;

fn state() -> ServerState {
    proxy_test_state(
        &proxy_test_config("secret-protection"),
        Arc::new(ProxyRegistry::default()),
    )
}

fn sample(prefix: &str, n: usize) -> String {
    format!("{prefix}{}", &"ab1c23de".repeat(12)[..n])
}

#[tokio::test]
async fn known_formats_are_masked_once_and_pem_needs_a_body() {
    let s = state();
    let mut keys = Vec::new();
    for (prefix, n) in [
        ("ghp_", 36),
        ("gho_", 36),
        ("ghs_", 36),
        ("ghu_", 36),
        ("ghr_", 36),
        ("github_pat_", 82),
        ("sk-proj-", 48),
        ("sk-ant-", 48),
        ("sk_live_", 24),
        ("rk_live_", 36),
        ("xoxb-", 36),
        ("xoxp-", 42),
        ("xoxa-", 36),
        ("xoxr-", 36),
        ("xoxs-", 36),
        ("AIzaSy", 33),
        ("ccrt_", 48),
        ("ccsk_", 43),
        ("tm_live_", 64),
    ] {
        keys.push(sample(prefix, n));
    }
    keys.push(sample("AKIA", 16).to_uppercase());
    keys.push(format!("{}T3BlbkFJ{}", sample("sk-", 20), sample("", 20)));
    let text = keys.join(" ");
    let found = scan::inspect(&s.store, Bytes::from(format!("{text} {text}")))
        .await
        .unwrap();
    assert_eq!(found.len(), keys.len());
    for (key, h) in keys.iter().zip(found) {
        assert_eq!(h.tags[0].len(), 64);
        assert!(h.masked.contains('…') && h.masked.ends_with(&key[key.len() - 4..]));
    }
    let pem = format!(
        "-----BEGIN {}-----\n{}\n-----END {}-----",
        "RSA PRIVATE KEY",
        sample("", 80),
        "RSA PRIVATE KEY"
    );
    let found = scan::inspect(&s.store, Bytes::from(format!("{pem} {}", json!(pem))))
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, "PEM");
}

#[tokio::test]
async fn examples_placeholders_and_non_keys_are_ignored() {
    let s = state();
    let body = format!(
        "{}{} {} {} {} password=secret sk-normal-word {} {} data:image/png;base64,{}",
        "AKIA",
        "IOSFODNN7EXAMPLE",
        "-----BEGIN PRIVATE KEY-----",
        format!("ghp_{}", "x".repeat(36)),
        sample("sk-", 48),
        uuid::Uuid::new_v4(),
        sample("", 40),
        sample("AIzaSy", 33)
    );
    assert!(
        scan::inspect(&s.store, body.into())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn only_sent_keys_count_per_recipient_and_resolution_rearms() {
    let s = state();
    let store = &s.store;
    let user = store
        .ensure_user_by_email("buyer@example.org")
        .await
        .unwrap()
        .id;
    let raw = sample("ghp_", 36);
    let e = supplier(store, &user, "s1", "alpha", raw.clone().into())
        .await
        .unwrap()
        .unwrap();
    drop(e.clone().outgoing(store.clone(), raw.clone().into()));
    let count = |c: &Connection| {
        c.query_row("SELECT COUNT(*) FROM secret_exposures", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(count(&*store.conn.lock().await), 0);
    let now = Utc::now();
    for _ in 0..6 {
        e.record(store, now).await.unwrap();
    }
    assert_eq!(
        store.exposures.lock().await.values().next().unwrap().count,
        5
    );
    let mut other = e.clone();
    other.recipient = "share:two".into();
    other.target = "second".into();
    other.record(store, now).await.unwrap();
    let mut cache = store.exposures.lock().await;
    {
        let c = store.conn.lock().await;
        assert_eq!(count(&c), 2);
        let (n, payload): (i64, String) = c
            .query_row(
                "SELECT COUNT(*),payload_json FROM market_notification_outbox
            WHERE event_kind='secret_exposed'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, 1);
        assert!(!payload.contains(&raw) && payload.contains("alpha") && payload.contains("second"));
        let id = cache.values().find(|p| p.count == 5).unwrap().id;
        assert!(resolve(&c, "other", id, now).is_err());
        resolve(&c, &user, id, now).unwrap();
        cache.retain(|_, p| p.id != id);
    }
    drop(cache);
    e.record(store, now).await.unwrap();
    let c = store.conn.lock().await;
    assert_eq!(count(&c), 2);
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM secret_exposures WHERE resolved=0",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

#[tokio::test]
async fn blocking_is_local_non_retryable_and_does_not_cover_own_shares() {
    let s = state();
    let store = &s.store;
    let owner = store
        .ensure_user_by_email("owner@example.org")
        .await
        .unwrap()
        .id;
    let buyer = store
        .ensure_user_by_email("buyer@example.org")
        .await
        .unwrap()
        .id;
    {
        let c = store.conn.lock().await;
        assert!(!blocking(&c, &buyer).unwrap());
        c.execute(
            "INSERT INTO secret_protection(user_id,block) VALUES(?1,1),(?2,1)",
            params![owner, buyer],
        )
        .unwrap();
        c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,
            subdomain,app_type,enabled_codex,token_limit,parallel_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
            VALUES ('s','pool','inst','Share','owner@example.org','dev','proxy',1,-1,-1,0,0,'active',
            '2026-01-01','2099-01-01','2026-01-01')",[]).unwrap();
    }
    let raw = sample("ghp_", 36);
    let path = "/v1/responses";
    assert!(
        share(store, &owner, "s", path, raw.clone().into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        share(store, &buyer, "s", path, "ordinary".into())
            .await
            .unwrap()
            .is_none()
    );
    for response in [
        share(store, &buyer, "s", path, raw.clone().into())
            .await
            .err()
            .unwrap(),
        market(store, &buyer, "/v1/messages", raw.clone().into())
            .await
            .unwrap_err(),
    ] {
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["x-should-retry"], "false");
        assert!(
            response
                .extensions()
                .get::<crate::proxy_request_body::LocalIngressFailure>()
                .is_some()
        );
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        assert!(
            text.contains("GitHub")
                && text.contains("新开会话")
                && text.contains("new session")
                && !text.contains(&raw)
        );
    }
}

#[tokio::test]
async fn cap_only_reclaims_resolved_records() {
    let state = state();
    let store = &state.store;
    let user = store
        .ensure_user_by_email("cap@example.org")
        .await
        .unwrap()
        .id;
    let e = supplier(store, &user, "seller", "one", sample("ghp_", 36).into())
        .await
        .unwrap()
        .unwrap();
    let c = store.conn.lock().await;
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<200)
      INSERT INTO secret_exposures(user_id,kind,masked,fingerprint,recipient,seller_id,seller,target,first_ms,last_ms)
      SELECT ?1,'GitHub','masked',i,'share:s','seller','Seller','Share',i,i FROM n",params![user]).unwrap();
    assert!(e.save(&c, &e.hits[0], "Seller", 201).unwrap().is_none());
    c.execute(
        "UPDATE secret_exposures SET resolved=1 WHERE last_ms IN (4,5)",
        [],
    )
    .unwrap();
    assert!(e.save(&c, &e.hits[0], "Seller", 202).unwrap().is_some());
    let result=c.query_row("SELECT COUNT(*),MIN(last_ms),MIN(last_ms) FILTER (WHERE resolved=1) FROM secret_exposures",[],
        |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).unwrap();
    assert_eq!(result, (200, 1, 5));
}

#[test]
fn notices_name_the_supplier_as_the_token_market_does() {
    let notice = |target: &str| {
        let item = json!({"kind":"GitHub","masked":"ghp_…abcd","seller":"S","target":target,"share":false});
        let copy = copy(&json!({"items":[item]}));
        (copy.zh, copy.en)
    };
    let (zh, en) = notice("router_verified");
    assert!(zh.contains("供应商 自定义来源。") && en.contains("supplier Custom source."));
    let (zh, en) = notice("codex_oauth");
    assert!(zh.contains("供应商 OpenAI OAuth。") && en.contains("supplier OpenAI OAuth."));
    let item = json!({"kind":"PEM","masked":"PEM…abcd","seller":"S","target":"a--b","share":true});
    let copy = copy(&json!({"items": vec![item; 7]}));
    assert_eq!(copy.zh.lines().count(), 7);
    assert!(copy.zh.contains("\nPEM 私钥（PEM…abcd）：S · Share a--b\n"));
    assert!(copy.zh.ends_with("另有 2 条记录，请查看账户中的密钥保护。"));
    assert!(
        copy.en
            .contains("\nPEM private key (PEM…abcd): S · Share a--b\n")
    );
}
