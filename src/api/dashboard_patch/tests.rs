use super::*;
use crate::api::tests::{gunzip_dashboard, live_event, llm_metrics_state, ticker_share};
use crate::api::{dashboard_cached_response, dashboard_viewer_cache_key, dev_auth_session};
use crate::server_state::DashboardSnapshotCache;
use axum::http::{StatusCode, header};
use serde_json::json;

fn apply(old: &Value, patch: &Value) -> Value {
    let mut result = old.clone();
    result["generatedAt"] = patch["generatedAt"].clone();
    let fields = result.as_object_mut().unwrap();
    for key in patch["unset"].as_array().unwrap() {
        fields.remove(key.as_str().unwrap());
    }
    fields.extend(patch["set"].as_object().unwrap().clone());
    for (key, list) in patch["lists"].as_object().unwrap() {
        let mut items = Vec::new();
        for item in list.as_array().unwrap() {
            let row = match item {
                Value::Number(n) => old[key][n.as_u64().unwrap() as usize].clone(),
                Value::Array(pair) => {
                    let mut row = old[key][pair[0].as_u64().unwrap() as usize].clone();
                    row.as_object_mut()
                        .unwrap()
                        .extend(pair[1].as_object().unwrap().clone());
                    row
                }
                Value::Object(_) => item.clone(),
                _ => panic!("invalid list element"),
            };
            items.push(row);
        }
        fields.insert(key.clone(), Value::Array(items));
    }
    result.sort_all_objects();
    result
}

fn round_trip(old: &Value, new: impl Serialize) -> Value {
    let (_, etag, old) = dashboard_body_and_etag(old).unwrap();
    let (expected, next, new) = dashboard_body_and_etag(new).unwrap();
    let before = Fingerprint::new(&old, &etag);
    let after = Fingerprint::new(&new, &next);
    let patch = serde_json::to_value(diff(&before, &after, &new)).unwrap();
    assert_eq!(serde_json::to_vec(&apply(&old, &patch)).unwrap(), expected);
    patch
}

#[test]
fn dashboard_patch_matches_shared_fixture_and_round_trips() {
    let sample: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/dashboard-patch-v1.json"
    ))
    .unwrap();
    let patch = round_trip(&sample["old"], &sample["new"]);
    assert_eq!(patch, sample["patch"]);
    assert!(!patch.to_string().contains("owner@example.test"));

    let old =
        json!({"generatedAt":"a","clients":null,"shares":[{"shareId":"x"}],"tickerShares":[]});
    let new = json!({"generatedAt":"b","clients":[],"shares":[],"tickerShares":null});
    let patch = round_trip(&old, &new);
    assert_eq!(patch["set"], json!({"clients":[],"tickerShares":null}));
    assert_eq!(patch["lists"], json!({"shares":[]}));
    let patch = round_trip(
        &new,
        json!({"generatedAt":"c","clients":[],"shares":[],"tickerShares":null}),
    );
    assert_eq!(patch["set"], json!({}));
    assert_eq!(patch["lists"], json!({}));
}

#[test]
fn dashboard_patch_handles_inserted_keys_and_exact_json_numbers() {
    let old = json!({"generatedAt":"a","map":{"lat":0.0},
        "shares":[{"shareId":"a","value":[0]}, {"shareId":"b","private":true}]});
    let new = json!({"generatedAt":"b","map":{"lat":-0.0},
        "shares":[{"shareId":"a","added":true,"value":[0.0]}, {"shareId":"b","public":true}]});
    let patch = round_trip(&old, &new);
    assert_eq!(
        patch["lists"]["shares"][0],
        json!([0, {"added":true,"value":[0.0]}])
    );
    assert_eq!(patch["lists"]["shares"][1], new["shares"][1]);
}

#[tokio::test]
async fn dashboard_model_serializes_all_four_list_identities() {
    let (_dir, state) = llm_metrics_state().await;
    let store = &state.store;
    crate::store::tests::insert_installation(store, "client").await;
    crate::store::tests::insert_share(store, "client", "s", "demo", "active").await;
    let mut dashboard = store
        .dashboard_snapshot(&state.config, &state.server_geo, &state.proxy, None)
        .await
        .unwrap();
    dashboard.ticker_shares = vec![ticker_share(vec![])];
    dashboard.recent_request_events = vec![live_event("r", None, None, None)];
    let old = serde_json::to_value(&dashboard).unwrap();
    dashboard.shares[0].requests_count += 1;
    dashboard.clients[0].chat_available = !dashboard.clients[0].chat_available;
    dashboard.ticker_shares[0].share_name = "renamed".into();
    dashboard.recent_request_events[0].is_inflight = false;
    let patch = round_trip(&old, dashboard);
    for (list, field) in [
        ("shares", "requestsCount"),
        ("clients", "chatAvailable"),
        ("tickerShares", "shareName"),
        ("recentRequestEvents", "isInflight"),
    ] {
        let change = &patch["lists"][list][0];
        assert_eq!(change[0], 0, "{list}");
        assert!(change[1].get(field).is_some(), "{list}.{field}");
    }
}

fn build(cache: &DashboardSnapshotCache, viewer: &str, n: usize) -> DashboardSnapshot {
    let value = json!({
        "generatedAt": n.to_string(), "stats": { "clients": n },
        "map": { "countries": (0..512).collect::<Vec<_>>() },
    });
    snapshot(value, cache.fingerprints(viewer)).unwrap()
}

fn request(etag: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(HEADER, "1".parse().unwrap());
    headers.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    headers
}

#[tokio::test]
async fn dashboard_patch_negotiation_keeps_full_headers_and_both_encodings() {
    let cache = DashboardSnapshotCache::new();
    let old = build(&cache, "a", 1);
    cache.insert_if_current(0, "a".into(), old.clone());
    let new = build(&cache, "a", 2);
    let mut plain = request(&old.etag);
    plain.remove(HEADER);
    let mut unsupported = request(&old.etag);
    unsupported.insert(HEADER, "0".parse().unwrap());
    for headers in [plain, unsupported, request("\"unknown\"")] {
        let response = dashboard_cached_response(&headers, new.clone());
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-cache"
        );
        assert_eq!(
            response.headers()[header::VARY],
            "Authorization, Cookie, Accept-Encoding"
        );
        assert_eq!(response.headers()[header::ETAG], new.etag);
        assert!(!response.headers().contains_key(HEADER));
        assert_eq!(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
            new.body
        );
    }
    let base = old.etag.trim_matches('"');
    for tag in [
        old.etag.clone(),
        format!("W/{}", old.etag),
        format!("\"{base}-gzip\""),
        format!("W/\"{base}-gzip\""),
    ] {
        for gzip in [false, true] {
            let mut headers = request(&tag);
            if gzip {
                headers.insert(header::ACCEPT_ENCODING, "gzip".parse().unwrap());
            }
            let response = dashboard_cached_response(&headers, new.clone());
            let etag = if gzip {
                format!("\"{}-gzip\"", new.etag.trim_matches('"'))
            } else {
                new.etag.clone()
            };
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[HEADER], "1");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            assert_eq!(response.headers()[header::ETAG], etag);
            assert_eq!(
                response.headers().contains_key(header::CONTENT_ENCODING),
                gzip
            );
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body = if gzip {
                assert!(bytes.len() * 2 < new.gzip.as_ref().unwrap().len());
                gunzip_dashboard(&bytes)
            } else {
                bytes.to_vec()
            };
            let patch: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(patch["base"], base);
            let merged = apply(&serde_json::from_slice(&old.body).unwrap(), &patch);
            assert_eq!(serde_json::to_vec(&merged).unwrap(), new.body);

            headers.insert(
                header::IF_NONE_MATCH,
                format!("{tag}, W/{etag}").parse().unwrap(),
            );
            let unchanged = dashboard_cached_response(&headers, new.clone());
            assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
            assert!(!unchanged.headers().contains_key(HEADER));
            assert_eq!(unchanged.headers()[header::ETAG], etag);
        }
    }
}

#[test]
fn dashboard_patch_is_skipped_when_gzip_savings_are_too_small() {
    let old = snapshot(json!({"generatedAt":"a","clients":[]}), vec![]).unwrap();
    let new = snapshot(
        json!({"generatedAt":"b","clients":[{}]}),
        vec![old.fingerprint.unwrap()],
    )
    .unwrap();
    assert!(new.patches.is_empty());
    let response = dashboard_cached_response(&request(&old.etag), new);
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(HEADER));
}

#[test]
fn dashboard_history_survives_writes_and_rejected_builds_but_never_crosses_viewers() {
    let cache = DashboardSnapshotCache::new();
    let guest = dashboard_viewer_cache_key(None);
    let account = dashboard_viewer_cache_key(Some(&dev_auth_session()));
    let old = build(&cache, &guest, 1);
    let generation = cache.generation();
    assert!(cache.insert_if_current(generation, guest.clone(), old.clone()));
    cache.invalidate();
    let late = build(&cache, &guest, 2);
    assert_eq!(
        dashboard_cached_response(&request(&old.etag), late.clone()).headers()[HEADER],
        "1"
    );
    assert!(!cache.insert_if_current(generation, guest.clone(), late.clone()));
    assert!(cache.get(&guest).is_none());
    let next = build(&cache, &guest, 3);
    for base in [&old.etag, &late.etag] {
        assert_eq!(
            dashboard_cached_response(&request(base), next.clone()).headers()[HEADER],
            "1"
        );
    }
    let other = build(&cache, &account, 3);
    let response = dashboard_cached_response(&request(&late.etag), other);
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(HEADER));
}

#[test]
fn dashboard_history_evicts_fifo_per_viewer_and_globally() {
    let cache = DashboardSnapshotCache::new();
    let mut tags = Vec::new();
    for i in 0..5 {
        let item = build(&cache, "a", i);
        tags.push(item.etag.trim_matches('"').to_string());
        cache.insert_if_current(0, "a".into(), item);
    }
    let bases = || {
        cache
            .fingerprints("a")
            .iter()
            .map(|f| f.base.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(bases(), tags[1..]);
    assert_eq!(build(&cache, "a", 6).patches.len(), 4);
    for i in 0..60 {
        let item = snapshot(json!({"generatedAt":"a","clients":[]}), vec![]).unwrap();
        cache.insert_if_current(0, i.to_string(), item);
    }
    assert_eq!(bases(), tags[1..]);
    cache.insert_if_current(0, "extra".into(), build(&cache, "extra", 7));
    assert_eq!(bases(), tags[2..]);
    assert_eq!(cache.fingerprints("0").len(), 1);
}
