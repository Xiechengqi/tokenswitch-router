//! Private starting point for sellers across the three markets.
use std::collections::HashSet;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::ServerState;
use crate::db::{Connection, params};
use crate::error::AppError;
use crate::store::client_web_sessions::WORKSPACE_ACCESS;

pub fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/client-market/online/seller-summary", get(summary))
        .layer(axum::middleware::from_fn(
            crate::client_market_audit::private_response,
        ))
}

async fn summary(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let session = crate::api::resolve_router_session(&state, &headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
    let online = state
        .proxy
        .active_client_installation_ids()
        .await
        .into_iter()
        .collect();
    let conn = state.store.conn.lock().await;
    Ok(Json(summary_tx(
        &conn,
        &session.user_id,
        &session.email,
        &online,
        |name| state.config.tunnel_url(name),
    )?))
}

fn summary_tx(
    conn: &Connection,
    user_id: &str,
    email: &str,
    online: &HashSet<String>,
    tunnel_url: impl Fn(&str) -> String,
) -> Result<Value, AppError> {
    // A live route alone doesn't give the owner console access during a lease.
    let mut stmt = conn.prepare(
        "SELECT i.id,t.subdomain,
                EXISTS(SELECT 1 FROM online_client_leases r WHERE r.installation_id=i.id AND r.released_at IS NULL)
           FROM installations i LEFT JOIN installation_client_tunnels t
             ON t.installation_id=i.id AND t.enabled=1 AND lower(trim(t.owner_email))=lower(trim(?1))
          WHERE lower(trim(i.owner_email))=lower(trim(?1)) AND i.lifecycle='active'
          ORDER BY t.subdomain"
    )?;
    let rows = stmt.query_map(params![email], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, bool>(2)?,
        ))
    })?;
    let mut owned = 0;
    let mut connected = 0;
    let mut clients = Vec::new();
    for row in rows {
        let (id, name, leased) = row?;
        owned += 1;
        if online.contains(&id)
            && let Some(name) = name
        {
            connected += 1;
            if !leased {
                clients.push(json!({"id":id, "name":name, "url":tunnel_url(&name)}));
            }
        }
    }
    // A tenant opens the lease, never the physical installation's console.
    let mut stmt = conn.prepare(&format!(
        "SELECT r.installation_id,r.id,coalesce(r.host_label,r.alias)
           FROM online_client_leases r JOIN online_client_listings l USING(installation_id)
           JOIN installations i ON i.id=r.installation_id
           JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id
          WHERE r.buyer_id=?1 AND r.tenant_email=?2 COLLATE NOCASE AND {WORKSPACE_ACCESS}
            AND i.lifecycle='active' AND l.probe_error IS NOT 'console_unreachable'
          ORDER BY r.created_at DESC,r.id"
    ))?;
    let mut rented_clients = Vec::new();
    let rows = stmt.query_map(params![user_id, email], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (installation, id, name) = row?;
        if online.contains(&installation) {
            rented_clients.push(json!({"id":id, "name":name, "url":tunnel_url(&name)}));
            if rented_clients.len() == 3 {
                break;
            }
        }
    }
    // A claim is only a sign-in hint. Never grant console access or count it as ownership.
    let mut stmt = conn.prepare(
        "SELECT c.installation_id,t.subdomain,unixepoch(c.created_at)*1000
           FROM client_owner_claims c JOIN installations i ON i.id=c.installation_id
           JOIN installation_client_tunnels t ON t.installation_id=i.id
          WHERE c.state='pending' AND c.email=?1 COLLATE NOCASE
            AND i.owner_verified_at IS NULL AND i.lifecycle='active'
            AND t.enabled=1 AND trim(t.subdomain)<>''
            AND unixepoch(c.created_at) BETWEEN unixepoch('now','-7 days') AND unixepoch('now')
          ORDER BY c.created_at DESC,t.subdomain",
    )?;
    let rows = stmt.query_map(params![email], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut pending = Vec::new();
    for row in rows {
        let (id, name, created_at) = row?;
        if online.contains(&id) {
            pending.push(json!({"name":name, "url":tunnel_url(&name), "createdAt":created_at}));
            if pending.len() == 3 {
                break;
            }
        }
    }
    let (shares, has_token_listings, listed, rented, history): (i64, bool, i64, i64, i64) = conn
        .query_row(
            "SELECT
               (SELECT COUNT(*) FROM shares s JOIN installations i ON i.id=s.installation_id
                 WHERE s.owner_email=?2 COLLATE NOCASE AND i.lifecycle='active'),
               EXISTS(SELECT 1 FROM token_market_listings WHERE seller=?1 AND applied_ms IS NOT NULL),
               (SELECT COUNT(*) FROM online_client_listings WHERE seller_id=?1 AND (state!='unlisted' OR unlist_pending=1)),
               (SELECT COUNT(*) FROM online_client_leases
                 WHERE seller_id=?1 AND buyer_id!=seller_id AND released_at IS NULL),
               (SELECT COUNT(*) FROM online_client_leases
                 WHERE seller_id=?1 AND buyer_id!=seller_id AND state='released')",
            params![user_id, email],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| AppError::Internal(format!("read Client seller summary: {e}")))?;
    Ok(json!({
        "ownedClients": owned,
        "onlineClients": connected,
        "clients": clients,
        "rentedClients": rented_clients,
        "pendingClients": pending,
        "shareCount": shares,
        "hasTokenListings": has_token_listings,
        "listed": listed,
        "rented": rented,
        "history": history,
        "canSell": owned > 0 || listed > 0 || rented > 0 || history > 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = crate::db::Connection::open_in_memory().unwrap();
        crate::schema::apply(&conn).unwrap();
        conn
    }

    fn read(conn: &Connection, online: &[&str]) -> Value {
        let ids = online.iter().map(|id| id.to_string()).collect();
        summary_tx(conn, "user", "seller@example.test", &ids, |name| {
            format!("https://{name}.example.test")
        })
        .unwrap()
    }

    fn install(conn: &Connection, id: &str, email: &str) {
        conn.execute(
            "INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email)
             VALUES(?1,?1,'linux','1','t','t','secret',?2)",
            params![id,email],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
             VALUES(?1,?2,?1 || '-web','t','t')",params![id,email],
        ).unwrap();
    }

    fn claim(conn: &Connection, id: &str, email: &str, age: &str) {
        install(conn, id, email);
        conn.execute(
            "UPDATE installations SET owner_email=NULL WHERE id=?1",
            params![id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO client_owner_claims(installation_id,email,state,created_at)
             VALUES(?1,?2,'pending',datetime('now',?3))",
            params![id, email, age],
        )
        .unwrap();
    }

    #[test]
    fn pending_claims_require_the_same_email_and_a_recent_live_tunnel() {
        let conn = db();
        let email = "seller@example.test";
        claim(&conn, "other", "other@example.test", "-1 hour");
        claim(&conn, "expired", email, "-8 days");
        for id in [
            "offline", "rejected", "legacy", "fenced", "disabled", "blank",
        ] {
            claim(&conn, id, email, "-1 hour");
        }
        conn.execute_batch(
            "UPDATE client_owner_claims SET state=installation_id WHERE installation_id IN ('rejected','legacy');
             UPDATE installations SET lifecycle='fenced' WHERE id='fenced';
             UPDATE installation_client_tunnels SET enabled=0 WHERE installation_id='disabled';
             UPDATE installation_client_tunnels SET subdomain=' ' WHERE installation_id='blank';"
        ).unwrap();
        let value = read(
            &conn,
            &[
                "other", "expired", "rejected", "legacy", "fenced", "disabled", "blank",
            ],
        );
        assert_eq!(value["pendingClients"], json!([]));
    }

    #[test]
    fn pending_claims_take_the_three_newest_online_first() {
        let conn = db();
        for (id, age) in [
            ("old", "-6 days"),
            ("c", "-3 hours"),
            ("b", "-2 hours"),
            ("a", "-1 hour"),
            ("offline", "-1 minute"),
        ] {
            claim(&conn, id, "seller@example.test", age);
        }
        let value = read(&conn, &["old", "c", "b", "a"]);
        let names: Vec<_> = value["pendingClients"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a-web", "b-web", "c-web"]);
    }

    #[test]
    fn confirmed_owner_replaces_pending_even_if_the_claim_remains() {
        let conn = db();
        claim(&conn, "mine", "Seller@Example.test", "-1 hour");
        let created: i64 = conn
            .query_row(
                "SELECT strftime('%s',created_at)*1000 FROM client_owner_claims",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let before = read(&conn, &["mine"]);
        assert_eq!(
            before["pendingClients"],
            json!([{"name":"mine-web","url":"https://mine-web.example.test","createdAt":created}])
        );
        assert_eq!(before["ownedClients"], 0);
        assert_eq!(before["onlineClients"], 0);
        assert_eq!(before["clients"], json!([]));
        assert_eq!(before["canSell"], false);
        conn.execute(
            "UPDATE installations SET owner_email='seller@example.test',owner_verified_at=datetime('now') WHERE id='mine'", [],
        ).unwrap();
        let after = read(&conn, &["mine"]);
        assert_eq!(after["pendingClients"], json!([]));
        assert_eq!(after["ownedClients"], 1);
        assert_eq!(after["onlineClients"], 1);
        assert_eq!(after["clients"][0]["id"], "mine");
    }

    #[test]
    fn rented_clients_only_expose_open_online_workspaces_of_this_buyer() {
        let c = db();
        let ids = ["mine", "fenced", "offline", "other", "expired"];
        for id in ids {
            install(&c, id, "owner@example.test");
            c.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at)
                VALUES(?1,'host','owner@example.test','listed',1,1,0,unixepoch())", params![id]).unwrap();
            let lease = format!("rent-{id}");
            crate::test_support::online_lease(
                &c,
                &lease,
                id,
                "host",
                if id == "other" { "other" } else { "user" },
                &chrono::Utc::now().to_rfc3339(),
            );
            crate::public_hosts::claim(
                &c,
                crate::public_hosts::NewPublicHost {
                    label: &lease,
                    route_id: &format!("lease:{lease}"),
                    subject_id: &lease,
                    installation_id: Some(id),
                    target_lane_id: &format!("client:{id}"),
                    kind: crate::namespace::PublicHostKind::Client,
                },
            )
            .unwrap();
        }
        c.execute_batch("UPDATE online_client_leases SET tenant_email='seller@example.test' WHERE buyer_id='user';
            UPDATE online_client_leases SET cutoff_at=unixepoch(),state='ending' WHERE installation_id='fenced';
            UPDATE online_client_leases SET grant_until=unixepoch() WHERE installation_id='expired'").unwrap();
        let summary = read(&c, &["mine", "other", "fenced", "expired"]);
        assert_eq!(
            summary["rentedClients"],
            json!([{"id":"rent-mine","name":"rent-mine","url":"https://rent-mine.example.test"}])
        );
        assert_eq!(summary["ownedClients"], 0);
        assert_eq!(summary["canSell"], false);
        assert_eq!(summary["clients"], json!([]));
        c.execute("UPDATE online_client_leases SET cutoff_at=NULL,state='active',grant_until=unixepoch()+100",[]).unwrap();
        assert_eq!(read(&c, &ids)["rentedClients"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn client_market_seller_summary_excludes_other_owners_and_fenced_clients() {
        let conn = db();
        let empty = read(&conn, &[]);
        assert_eq!(empty["canSell"], false);
        assert_eq!(empty["ownedClients"], 0);
        assert_eq!(empty["onlineClients"], 0);
        assert_eq!(empty["clients"], json!([]));
        install(&conn, "other", "other@example.test");
        install(&conn, "mine", "seller@example.test");
        conn.execute(
            "UPDATE installations SET lifecycle='fenced' WHERE id='mine'",
            [],
        )
        .unwrap();
        assert_eq!(read(&conn, &["other", "mine"]), empty);
    }

    #[test]
    fn client_market_seller_summary_tracks_live_routes_and_owned_shares() {
        let conn = db();
        install(&conn, "mine", " Seller@Example.test ");
        let value = read(&conn, &[]);
        assert_eq!(value["ownedClients"], 1);
        assert_eq!(value["canSell"], true);
        assert_eq!(value["onlineClients"], 0);
        assert_eq!(value["clients"], json!([]));
        let value = read(&conn, &["mine"]);
        assert_eq!(value["onlineClients"], 1);
        assert_eq!(
            value["clients"],
            json!([{"id":"mine","name":"mine-web","url":"https://mine-web.example.test"}])
        );
        assert_eq!(value["shareCount"], 0);
        conn.execute(
            "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,
               token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
             VALUES('a','a','mine','a','Seller@example.test','codex',-1,0,0,'active','t','t','t'),
                   ('b','b','mine','b','other@example.test','codex',-1,0,0,'active','t','t','t')",[],
        ).unwrap();
        assert_eq!(read(&conn, &["mine"])["shareCount"], 1);
    }
}
