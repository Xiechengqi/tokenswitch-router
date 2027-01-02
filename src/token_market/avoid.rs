use super::*;
use crate::{ServerState, market_finance_auth as auth, models::ShareDescriptor};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use std::collections::HashSet;

const LIMIT: i64 = 20;
type Item = (String, ShareDescriptor);

pub(super) fn split(
    c: &Connection,
    buyer: &str,
    items: Vec<Item>,
) -> Result<(Vec<Item>, Vec<Item>)> {
    let mut stmt = c.prepare(
        "SELECT u.email_normalized FROM token_market_avoided_sellers a
         JOIN users u ON u.id=a.seller WHERE a.buyer=?1",
    )?;
    let rows = stmt.query_map(params![buyer], |r| r.get::<_, String>(0))?;
    let avoided = rows.collect::<std::result::Result<HashSet<_>, _>>()?;
    if avoided.is_empty() {
        return Ok((items, Vec::new()));
    }
    Ok(items.into_iter().partition(|(_, share)| {
        share
            .owner_email
            .as_deref()
            .is_none_or(|email| !avoided.contains(&email.trim().to_lowercase()))
    }))
}

struct Seller {
    id: String,
    name: String,
    official: bool,
}

fn profile(c: &Connection, user: &str, official_email: Option<&str>) -> Result<Option<Seller>> {
    let Some((id, stored, email)) = c
        .query_row(
            "SELECT id,display_name,canonical_email FROM market_provider_profiles WHERE user_id=?1",
            params![user],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let (name, official) =
        crate::market_providers::provider_name(&id, &stored, &email, official_email);
    Ok(Some(Seller { id, name, official }))
}

fn seller_json(seller: &Seller, avoided: bool) -> Value {
    json!({
        "id": seller.id,
        "name": seller.name,
        "official": seller.official,
        "avoided": avoided,
    })
}

fn order_seller(c: &Connection, buyer: &str, order: &str) -> Result<Option<Option<String>>> {
    c.query_row(
        "SELECT seller FROM token_market_orders WHERE id=?1 AND buyer=?2",
        params![order, buyer],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map_err(Into::into)
}

fn order_not_found() -> AppError {
    AppError::NotFound("order not found".into())
}

fn avoided_tx(
    c: &Connection,
    buyer: &str,
    order: Option<&str>,
    official_email: Option<&str>,
) -> Result<Value> {
    let seller = if let Some(order) = order.filter(|id| !id.trim().is_empty()) {
        let Some(seller) = order_seller(c, buyer, order)? else {
            return Err(order_not_found());
        };
        match seller {
            Some(user) => {
                let seller = profile(c, &user, official_email)?
                    .ok_or_else(|| AppError::Internal("market provider identity missing".into()))?;
                let avoided: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM token_market_avoided_sellers WHERE buyer=?1 AND seller=?2)",
                    params![buyer, user],
                    |r| r.get(0),
                )?;
                seller_json(&seller, avoided)
            }
            None => Value::Null,
        }
    } else {
        Value::Null
    };
    let mut stmt = c.prepare(
        "SELECT a.created_ms,profile.id,profile.display_name,profile.canonical_email
         FROM token_market_avoided_sellers a
         JOIN market_provider_profiles profile ON profile.user_id=a.seller
         WHERE a.buyer=?1 ORDER BY a.created_ms DESC,a.seller",
    )?;
    let rows = stmt.query_map(params![buyer], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (created_ms, id, stored, email) = row?;
        let (name, official) =
            crate::market_providers::provider_name(&id, &stored, &email, official_email);
        items.push(json!({
            "id": id,
            "name": name,
            "official": official,
            "createdMs": created_ms,
        }));
    }
    Ok(json!({"limit":LIMIT,"items":items,"seller":seller}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvoidedQuery {
    order: Option<String>,
}

fn official(state: &ServerState) -> Option<String> {
    state
        .config
        .official_provider_email()
        .map(|email| email.trim().to_ascii_lowercase())
}

pub(super) async fn list(
    State(state): State<ServerState>,
    h: HeaderMap,
    Query(query): Query<AvoidedQuery>,
) -> Result<Json<Value>> {
    let u = control::reader(&state, &h, false).await?;
    let c = state.store.conn.lock().await;
    auth::require_live_session_tx(&c, &u, &time(now())?)?;
    avoided_tx(
        &c,
        &u.user_id,
        query.order.as_deref(),
        official(&state).as_deref(),
    )
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Add {
    order_id: String,
}

pub(super) async fn add(
    State(state): State<ServerState>,
    h: HeaderMap,
    Json(input): Json<Add>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let official = official(&state);
    atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        let seller = match order_seller(c, &u.user_id, &input.order_id)? {
            None => return Err(order_not_found()),
            Some(None) => {
                return Err(AppError::coded_conflict(
                    "token_order_no_seller",
                    "This order has no seller",
                    json!({}),
                ));
            }
            Some(Some(seller)) => seller,
        };
        let exists: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_avoided_sellers WHERE buyer=?1 AND seller=?2)",
            params![u.user_id, seller],
            |r| r.get(0),
        )?;
        if !exists {
            let count: i64 = c.query_row(
                "SELECT COUNT(*) FROM token_market_avoided_sellers WHERE buyer=?1",
                params![u.user_id],
                |r| r.get(0),
            )?;
            if count >= LIMIT {
                return Err(AppError::coded_conflict(
                    "token_avoided_seller_limit",
                    "At most 20 sellers can be avoided",
                    json!({"limit":LIMIT}),
                ));
            }
            c.execute(
                "INSERT INTO token_market_avoided_sellers(buyer,seller,created_ms) VALUES(?1,?2,?3)",
                params![u.user_id, seller, ts],
            )?;
        }
        avoided_tx(c, &u.user_id, Some(&input.order_id), official.as_deref())
    })
    .map(Json)
}

pub(super) async fn remove(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<AvoidedQuery>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let official = official(&state);
    atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(now())?)?;
        c.execute(
            "DELETE FROM token_market_avoided_sellers
             WHERE buyer=?1 AND seller=(SELECT user_id FROM market_provider_profiles WHERE id=?2)",
            params![u.user_id, id],
        )?;
        avoided_tx(c, &u.user_id, query.order.as_deref(), official.as_deref())
    })
    .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};

    fn sellers(c: &Connection, ids: &[&str]) {
        for id in ids {
            let email = auth::test_session(c, id).email;
            crate::market_provider_identity::ensure_market_provider_identity_tx(
                c,
                Some(id),
                &email,
                &time(now()).unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn only_this_buyers_left_sellers_lose_all_their_shares() {
        let c = crate::test_support::database().unwrap();
        auth::test_session(&c, "buyer");
        auth::test_session(&c, "other");
        sellers(&c, &["uid-one", "uid-two"]);
        let items = || {
            [
                ("a", Some(" UID-One@Example.Test ")),
                ("b", Some("uid-two@example.test")),
                ("c", Some("uid-one@example.test")),
                ("d", None),
            ]
            .map(|(id, email)| {
                let mut share = admission::tests::sample();
                share.share_id = id.into();
                share.owner_email = email.map(Into::into);
                ("i".to_string(), share)
            })
            .to_vec()
        };
        let ids = |buyer: &str| {
            let (kept, left) = split(&c, buyer, items()).unwrap();
            [kept, left].map(|list| {
                list.into_iter()
                    .map(|(_, s)| s.share_id)
                    .collect::<String>()
            })
        };
        assert_eq!(ids("buyer"), ["abcd", ""]);
        c.execute(
            "INSERT INTO token_market_avoided_sellers VALUES('buyer','uid-one',1)",
            [],
        )
        .unwrap();
        assert_eq!(ids("buyer"), ["bd", "ac"]);
        assert_eq!(ids("other"), ["abcd", ""]);
    }

    #[tokio::test]
    async fn a_buyer_leaves_and_restores_the_seller_of_their_own_order() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        const PATH: &str = "/v1/token-market/me/avoided-sellers";
        let state = proxy_test_state(&proxy_test_config("avoided-sellers"), Default::default());
        {
            let c = state.store.conn.lock().await;
            let session = auth::test_session(&c, "buyer");
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![crate::store::hash_token("token"), session.session_id],
            )
            .unwrap();
            sellers(&c, &["uid-one", "uid-two", "uid-three"]);
            // Only the columns these endpoints read.
            c.execute_batch(
                "CREATE TEMP TABLE token_market_orders(id TEXT,buyer TEXT,seller TEXT);
                 INSERT INTO token_market_orders VALUES('one','buyer','uid-one'),('two','buyer','uid-two'),
                    ('three','buyer','uid-three'),('none','buyer',NULL),('foreign','other','uid-one');",
            )
            .unwrap();
        }
        let ask = |method: &'static str, path: String, order: Option<&str>, token: &str| {
            let body = order.map_or(Body::empty(), |id| {
                Body::from(json!({"orderId":id}).to_string())
            });
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(body)
                .unwrap();
            let app = control::router().with_state(state.clone());
            async move {
                let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), 65536)
                    .await
                    .unwrap();
                let text = String::from_utf8(bytes.to_vec()).unwrap();
                assert!(!text.contains("uid-") && !text.contains('@'), "{text}");
                (status, serde_json::from_str::<Value>(&text).unwrap())
            }
        };
        let add = |order| ask("POST", PATH.into(), Some(order), "token");
        let list = |query: &str| ask("GET", format!("{PATH}{query}"), None, "token");

        for (method, path, order) in [
            ("GET", PATH.to_string(), None),
            ("POST", PATH.into(), Some("one")),
            ("DELETE", format!("{PATH}/mp_x"), None),
        ] {
            assert_eq!(ask(method, path, order, "nobody").await.0, 401, "{method}");
        }
        assert_eq!(
            list("").await,
            (200, json!({"limit":20,"items":[],"seller":null}))
        );
        for order in ["foreign", "missing"] {
            assert_eq!(list(&format!("?order={order}")).await.0, 404);
            assert_eq!(add(order).await.0, 404);
        }
        let (status, body) = list("?order=none").await;
        assert_eq!((status, &body["seller"]), (200, &Value::Null));
        let (status, body) = add("none").await;
        assert_eq!(status, 409);
        assert_eq!(body["code"], "token_order_no_seller");
        assert_eq!(list("?order=one").await.1["seller"]["avoided"], false);

        let (status, one) = add("one").await;
        assert_eq!(status, 200);
        assert_eq!(one["seller"]["avoided"], true);
        assert_eq!(one["items"][0]["id"], one["seller"]["id"]);
        assert_eq!(one["items"][0]["name"], one["seller"]["name"]);
        state
            .store
            .conn
            .lock()
            .await
            .execute("UPDATE token_market_avoided_sellers SET created_ms=1", [])
            .unwrap();
        add("two").await;
        // Adding again keeps the first time, so the newest stays on top.
        let (status, again) = add("one").await;
        assert_eq!(status, 200);
        assert_eq!(again["items"].as_array().unwrap().len(), 2);
        assert_eq!(again["items"][1]["id"], one["seller"]["id"]);
        assert_eq!(again["items"][1]["createdMs"], 1);

        let restore = format!("{PATH}/{}?order=one", one["seller"]["id"].as_str().unwrap());
        for _ in 0..2 {
            let (status, body) = ask("DELETE", restore.clone(), None, "token").await;
            assert_eq!(status, 200);
            assert_eq!(body["items"].as_array().unwrap().len(), 1);
            assert_eq!(body["seller"]["avoided"], false);
        }

        {
            let c = state.store.conn.lock().await;
            for i in 1..20 {
                let id = format!("uid-{i}");
                auth::test_session(&c, &id);
                c.execute(
                    "INSERT INTO token_market_avoided_sellers VALUES('buyer',?1,1)",
                    params![id],
                )
                .unwrap();
            }
        }
        let (status, body) = add("three").await;
        assert_eq!(status, 409);
        assert_eq!(body["code"], "token_avoided_seller_limit");
        assert_eq!(body["details"]["limit"], 20);
        assert_eq!(add("two").await.0, 200);
    }
}
