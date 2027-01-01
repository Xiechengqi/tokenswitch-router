use super::*;
use crate::agent_detect::AgentKey;
use crate::models::{ModelRouteStrategy, PendingValueQuota};
use serde_json::json;

#[tokio::test]
async fn expiring_round_trips_through_revisions_layers_and_legacy_reads() {
    let (store, config) = setup_store("expiring-layers").await;
    insert_installation(&store, "inst").await;
    for id in ["route-one", "route-two"] {
        insert_share(&store, "inst", id, id, "active").await;
    }
    let email = "owner@example.com";
    let active = HashSet::new();
    let mut rule = codex_route("*", "route-one");
    rule.candidates.push("route-two".into());
    store
        .replace_user_model_routing(&config, email, 0, vec![rule.clone()], &active)
        .await
        .unwrap();
    rule.strategy = ModelRouteStrategy::Expiring;
    let p = store
        .replace_user_model_routing(&config, email, 1, vec![rule.clone()], &active)
        .await
        .unwrap();
    assert_eq!(p.revision, 2);
    assert_eq!(p.routes[0].strategy, rule.strategy);
    let copy = UserModelRouteInput {
        strategy: p.routes[0].strategy,
        ..rule.clone()
    };
    let saved = store
        .replace_user_model_routing_layers(
            &config,
            email,
            2,
            vec![rule.clone()],
            Some(vec![agent_layer("codex", vec![copy])]),
            &active,
        )
        .await
        .unwrap();
    assert_eq!(saved.revision, 3);
    let unchanged = store
        .replace_user_model_routing(&config, email, 3, vec![rule], &active)
        .await
        .unwrap();
    assert_eq!(unchanged.revision, 3);
    let id = {
        let conn = store.conn.lock().await;
        let legacy = conn
            .prepare("SELECT strategy FROM user_model_routes")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(legacy, ["priority", "priority"]);
        let snapshot: String = conn
            .query_row(
                "SELECT routes_json FROM user_model_route_events WHERE revision=3",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(snapshot.matches("\"strategy\":\"expiring\"").count(), 2);
        conn.query_row("SELECT user_id FROM user_model_routes LIMIT 1", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    for agent in [AgentKey::Codex, AgentKey::Pi] {
        let hit = store
            .resolve_agent_model_route(&id, email, "codex", "gpt", Some(agent), None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hit.strategy, ModelRouteStrategy::Expiring);
        assert_eq!(hit.inherited, agent == AgentKey::Pi);
    }
}

#[tokio::test]
async fn a_pending_grant_cannot_read_expiry_or_the_underlying_quota() {
    let (store, config) = setup_store("expiring-visibility").await;
    insert_installation(&store, "inst").await;
    insert_share(&store, "inst", "share", "expiry-share", "active").await;
    let viewer = "pending@example.com";
    let now = Utc::now();
    let grant = ShareUserGrant {
        email: viewer.into(),
        role: "shareto".into(),
        active: true,
        pending_value_quota: Some(PendingValueQuota {
            policy: Default::default(),
            effective_from_ms: (now + Duration::days(1)).timestamp_millis(),
            retain_access: false,
        }),
        ..Default::default()
    };
    let reset = now + Duration::days(3);
    let runtime = json!({"codex":{"app":"codex","kind":"codex_oauth","quota":{
        "status":"ok","queriedAt":now.timestamp_millis(),"tiers":[
            {"label":"weekly","utilization":60,"resetsAt":reset}
        ]
    }}});
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET app_runtimes_json=?1,user_grants_json=?2 WHERE share_id='share'",
            params![runtime.to_string(), json!({(viewer):grant}).to_string()],
        )
        .unwrap();
    for (user, visible) in [(viewer, false), ("owner@example.com", true)] {
        let p = store
            .get_user_model_routing(&config, user, &HashSet::new())
            .await
            .unwrap();
        let share = &p.eligible_shares[0];
        assert_eq!(share.can_view_account_identity, visible);
        let cap = json!(
            share
                .app_capabilities
                .iter()
                .find(|c| c.app == "codex")
                .unwrap()
        );
        let e = &cap["expiries"]["*"];
        assert_eq!(e["known"], true);
        if visible {
            assert_eq!(e["percent"], 40.0);
            assert_eq!(e["atMs"], reset.timestamp_millis());
        } else {
            assert!(cap.get("quota").is_none());
            assert_eq!(e.as_object().unwrap().len(), 2);
            assert!(e.get("rank").is_some());
        }
    }
}
