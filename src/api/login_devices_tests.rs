use super::*;
use crate::db::params;
use crate::namespace::PROTOCOL_EPOCH;
use crate::store::password_auth::{HASH_TEST_LOCK, tests::browser_code};
use crate::store::tests::{insert_installation, insert_test_login_challenge, test_config};
use crate::test_support::TestDirectory;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

const EMAIL: &str = "owner@example.test";
const OTHER: &str = "other@example.test";
const PASSWORD: &str = "private-password";
const IP: &str = "203.0.113.9";
const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36";

fn fixture() -> (TestDirectory, ServerState) {
    let dir = TestDirectory::new().unwrap();
    let mut config = test_config("login-devices");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    let state = crate::proxy::tests::proxy_test_state(&config, Arc::default());
    (dir, state)
}

/// One browser: its signing key, cookies and the session it holds.
struct Browser<'a> {
    state: &'a ServerState,
    id: String,
    key: SigningKey,
    cookies: BTreeMap<String, String>,
    access: String,
    refresh: String,
}

impl<'a> Browser<'a> {
    async fn new(state: &'a ServerState, id: &str) -> Self {
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        state.store.conn.lock().await.execute(
            "INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
             VALUES(?1,?2,'browser','test','test','active',?3,?3)",
            params![id, STANDARD.encode(key.verifying_key().as_bytes()), Utc::now().to_rfc3339()],
        ).unwrap();
        Self {
            state,
            id: id.into(),
            key,
            cookies: BTreeMap::new(),
            access: String::new(),
            refresh: String::new(),
        }
    }

    fn sign(&self, action: &str, body: &str) -> (i64, String, String) {
        let (now, nonce) = (Utc::now().timestamp_millis(), Uuid::new_v4().to_string());
        let text = format!(
            "{PROTOCOL_EPOCH}\n{}\n{action}\n{body}\n{now}\n{nonce}",
            self.id
        );
        let signature = STANDARD.encode(self.key.sign(text.as_bytes()).to_bytes());
        (now, nonce, signature)
    }

    /// `proof` is the accounts revision, action and target to sign.
    async fn send(
        &mut self,
        method: &str,
        path: &str,
        bearer: bool,
        proof: Option<(&str, &str, &str)>,
        body: Value,
    ) -> (u16, Value) {
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::HOST, &self.state.config.tunnel_domain)
            .header(header::ORIGIN, self.state.config.web_origin())
            .header(header::USER_AGENT, CHROME)
            .header("cf-connecting-ip", IP)
            .header("cf-ipcountry", "us")
            .extension(ConnectInfo(
                "173.245.48.5:443".parse::<SocketAddr>().unwrap(),
            ));
        if bearer && !self.access.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {}", self.access));
        }
        if !self.cookies.is_empty() {
            let cookies: Vec<_> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header(header::COOKIE, cookies.join("; "));
        }
        if let Some((revision, action, target)) = proof {
            let signed = json!({"revision":revision,"target":target}).to_string();
            let (timestamp_ms, nonce, signature) =
                self.sign(&format!("auth_accounts_{action}"), &signed);
            req = req.header(
                "x-router-account-proof",
                json!({"authDeviceId":self.id,"timestampMs":timestamp_ms,"nonce":nonce,
                    "signature":signature,"revision":revision})
                .to_string(),
            );
        }
        let response = tower::ServiceExt::oneshot(
            router(self.state.clone()),
            req.body(Body::from(body.to_string())).unwrap(),
        )
        .await
        .unwrap();
        if path.starts_with("/v1/auth/devices") {
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
        }
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            if value.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.into(), value.into());
            }
        }
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    fn hold(&mut self, (status, login): (u16, Value)) {
        assert_eq!(status, 200, "{}", login["code"]);
        self.access = login["accessToken"].as_str().unwrap().into();
        self.refresh = login["refreshToken"].as_str().unwrap().into();
    }

    async fn code_login(&mut self, email: &str, revision: Option<&str>) {
        let (store, config) = (&self.state.store, &self.state.config);
        browser_code(store, config, email, &self.id, "123456", Utc::now()).await;
        let body = json!({"email":email,"authDeviceId":self.id,"code":"123456"});
        let proof = revision.map(|r| (r, "login", email));
        let login = self
            .send("POST", "/v1/auth/email/verify-code", true, proof, body)
            .await;
        self.hold(login);
    }

    async fn password_login(&mut self) {
        let signed = json!({"email":EMAIL,"password":PASSWORD}).to_string();
        let (timestamp_ms, nonce, signature) = self.sign("auth_password_login", &signed);
        let body = json!({"email":EMAIL,"password":PASSWORD,"authDeviceId":self.id,
            "timestampMs":timestamp_ms,"nonce":nonce,"signature":signature});
        let login = self
            .send("POST", "/v1/auth/password/login", false, None, body)
            .await;
        self.hold(login);
    }

    async fn set_password(&mut self) {
        let body = json!({"newPassword":PASSWORD,"expectedVersion":0});
        let login = self
            .send("PUT", "/v1/auth/password", true, None, body)
            .await;
        self.hold(login);
    }

    async fn renew(&mut self, token: &str) -> (u16, Value) {
        let body = json!({"refreshToken":token});
        self.send("POST", "/v1/auth/session/refresh", false, None, body)
            .await
    }

    async fn accounts(&mut self) -> Value {
        let proof = Some(("", "list", ""));
        self.send("GET", "/v1/auth/accounts", false, proof, Value::Null)
            .await
            .1
    }

    async fn switch(&mut self, user: &str) -> (u16, Value) {
        let revision = self.accounts().await["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        let proof = Some((revision.as_str(), "switch", user));
        self.send(
            "POST",
            "/v1/auth/accounts/switch",
            true,
            proof,
            json!({"id":user}),
        )
        .await
    }

    async fn devices(&mut self) -> Vec<Value> {
        let (status, body) = self
            .send("GET", "/v1/auth/devices", true, None, Value::Null)
            .await;
        assert_eq!(status, 200);
        body["devices"].as_array().unwrap().clone()
    }

    async fn sign_out(&mut self, target: &str) -> (u16, Value) {
        let path = format!("/v1/auth/devices/{target}");
        self.send("POST", &path, true, None, Value::Null).await
    }

    /// Statuses of the bearer alone and of the cookies alone.
    async fn access(&mut self) -> (u16, u16) {
        let cookies = std::mem::take(&mut self.cookies);
        let path = "/v1/auth/devices";
        let bearer = self.send("GET", path, true, None, Value::Null).await.0;
        self.cookies = cookies;
        (
            bearer,
            self.send("GET", path, false, None, Value::Null).await.0,
        )
    }
}

async fn notices(state: &ServerState) -> Vec<Value> {
    let conn = state.store.conn.lock().await;
    let mut stmt = conn
        .prepare(
            "SELECT payload_json,mandatory FROM market_notification_outbox
             WHERE event_kind='login_new_device' ORDER BY rowid",
        )
        .unwrap();
    stmt.query_map([], |r| {
        assert!(r.get::<_, bool>(1)?);
        Ok(serde_json::from_str(&r.get::<_, String>(0)?).unwrap())
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

async fn user_id(state: &ServerState, email: &str) -> String {
    state
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT id FROM users WHERE email_normalized=?1",
            params![email],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn only_a_browser_seen_for_the_first_time_sends_a_notice() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (_dir, state) = fixture();
    let mut a = Browser::new(&state, "browser-a").await;
    // First login after signing up, the same browser again, a password
    // change, a refresh and an account switch are all silent.
    a.code_login(EMAIL, None).await;
    a.code_login(EMAIL, None).await;
    a.set_password().await;
    let token = a.refresh.clone();
    let login = a.renew(&token).await;
    a.hold(login);
    a.code_login(OTHER, Some("")).await;
    let owner = user_id(&state, EMAIL).await;
    let login = a.switch(&owner).await;
    a.hold(login);
    a.password_login().await;
    assert_eq!(notices(&state).await, Vec::<Value>::new());

    let mut b = Browser::new(&state, "browser-b").await;
    b.password_login().await;
    b.password_login().await;
    let mut c = Browser::new(&state, "browser-c").await;
    c.code_login(EMAIL, None).await;
    let sent = notices(&state).await;
    assert_eq!(sent.len(), 2);
    for (notice, method) in sent.iter().zip(["password", "email"]) {
        // The exact payload: no address, session, device id or token.
        assert_eq!(
            notice,
            &json!({"label":"Chrome · Windows","country":"US","method":method,
                "external":method == "password","notificationTime":notice["notificationTime"]})
        );
        let time =
            chrono::DateTime::parse_from_rfc3339(notice["notificationTime"].as_str().unwrap());
        assert!((Utc::now() - time.unwrap().to_utc()).num_seconds() < 60);
    }

    // Signing in on a Client page with a code counts as a device as well, but
    // that session may not manage the account's browsers.
    insert_installation(&state.store, "client").await;
    let (store, config) = (&state.store, &state.config);
    insert_test_login_challenge(store, config, EMAIL, "client", "123456", Utc::now()).await;
    let mut client = Browser::new(&state, "client-page").await;
    let body = json!({"email":EMAIL,"installationId":"client","code":"123456"});
    let path = "/v1/client-web/auth/email/verify-code";
    let login = client.send("POST", path, false, None, body).await;
    client.hold(login);
    assert_eq!(notices(&state).await.len(), 3);
    assert_eq!(notices(&state).await[2]["external"], false);
    assert_eq!(client.access().await.0, 401);
    assert_eq!(client.sign_out("sign-out-others").await.0, 401);
    assert_eq!(a.devices().await.len(), 4);
}

#[tokio::test]
async fn signing_out_a_device_ends_every_way_back_into_this_account() {
    let (_dir, state) = fixture();
    let mut a = Browser::new(&state, "browser-a").await;
    a.code_login(EMAIL, None).await;
    let mut b = Browser::new(&state, "browser-b").await;
    b.code_login(EMAIL, Some("")).await;
    // Two logins on one device are one row and end together.
    let mut tab = Browser::new(&state, "browser-tab").await;
    tab.id.clone_from(&b.id);
    tab.code_login(EMAIL, None).await;
    let b_first = (b.access.clone(), b.refresh.clone());
    let token = b.refresh.clone();
    let login = b.renew(&token).await;
    b.hold(login);

    let devices = a.devices().await;
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0]["current"], true);
    assert_eq!(devices[1]["current"], false);
    let text = json!(devices).to_string();
    let events: Vec<String> = {
        let conn = state.store.conn.lock().await;
        let mut stmt = conn
            .prepare("SELECT id FROM user_sessions UNION SELECT login_event_id FROM user_sessions WHERE login_event_id IS NOT NULL")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    for private in [IP, "browser-a", "browser-b", &a.access, &b.refresh]
        .into_iter()
        .chain(events.iter().map(String::as_str))
    {
        assert!(!text.contains(private), "{private}");
    }
    let keys: Vec<_> = devices[1].as_object().unwrap().keys().cloned().collect();
    let mut want = vec![
        "id",
        "label",
        "country",
        "method",
        "signedInAt",
        "lastUsedAt",
        "current",
        "parked",
    ];
    want.sort_unstable();
    let mut keys: Vec<_> = keys.iter().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, want);

    let (this, remote) = (
        devices[0]["id"].as_str().unwrap(),
        devices[1]["id"].as_str().unwrap(),
    );
    assert_eq!(a.sign_out(&format!("{this}/sign-out")).await.0, 409);
    assert_eq!(b.access().await, (200, 200));
    assert_eq!(tab.access().await, (200, 200));
    let (status, left) = a.sign_out(&format!("{remote}/sign-out")).await;
    assert_eq!(
        (status, left["devices"].as_array().unwrap().len()),
        (200, 1)
    );
    assert_eq!(b.access().await, (401, 401));
    assert_eq!(tab.access().await, (401, 401));
    for token in [b.refresh.clone(), b_first.1, tab.refresh.clone()] {
        // The middle one was replaced seconds ago and would still renew.
        assert_eq!(b.renew(&token).await.0, 401);
    }
    b.access = b_first.0;
    assert_eq!(b.access().await.0, 401);
    assert_eq!(a.access().await, (200, 200));
    assert_eq!(a.sign_out(&format!("{remote}/sign-out")).await.0, 404);

    // Sessions from before login events cannot be linked to the token that
    // replaced them. Their short grace period has to end as well.
    b.code_login(EMAIL, None).await;
    let old = b.refresh.clone();
    let login = b.renew(&old).await;
    b.hold(login);
    let conn = state.store.conn.lock().await;
    conn.execute(
        "UPDATE user_sessions SET login_event_id=NULL WHERE auth_source_id='browser-b'",
        [],
    )
    .unwrap();
    drop(conn);
    assert_eq!(a.sign_out(&format!("{remote}/sign-out")).await.0, 200);
    for token in [b.refresh.clone(), old] {
        assert_eq!(b.renew(&token).await.0, 401);
    }
}

#[tokio::test]
async fn signing_out_an_account_saved_in_another_browser_stops_the_switch_back() {
    let (_dir, state) = fixture();
    let mut a = Browser::new(&state, "browser-a").await;
    a.code_login(EMAIL, None).await;
    let owner = user_id(&state, EMAIL).await;
    let mut b = Browser::new(&state, "browser-b").await;
    b.code_login(EMAIL, Some("")).await;
    let revision = b.accounts().await["revision"].as_str().unwrap().to_owned();
    b.code_login(OTHER, Some(&revision)).await;
    let other = user_id(&state, OTHER).await;

    let devices = a.devices().await;
    assert_eq!(devices.len(), 2);
    assert_eq!(
        (&devices[0]["parked"], &devices[1]["parked"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(b.devices().await.len(), 1);
    let id = devices[1]["id"].as_str().unwrap();
    // Nobody else can use the id.
    assert_eq!(b.sign_out(&format!("{id}/sign-out")).await.0, 404);
    assert_eq!(a.devices().await.len(), 2);

    assert_eq!(a.sign_out(&format!("{id}/sign-out")).await.0, 200);
    assert_ne!(b.switch(&owner).await.0, 200);
    let accounts = b.accounts().await;
    assert_ne!(accounts["revision"], revision.as_str());
    assert_eq!(accounts["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(accounts["accounts"][0]["id"], other.as_str());
    assert_eq!(b.access().await, (200, 200));
}

#[tokio::test]
async fn signing_out_other_devices_keeps_this_one_and_api_keys() {
    let (_dir, state) = fixture();
    let mut a = Browser::new(&state, "browser-a").await;
    a.code_login(EMAIL, None).await;
    let mut others = Vec::new();
    for id in ["browser-b", "browser-c"] {
        let mut other = Browser::new(&state, id).await;
        other.code_login(EMAIL, None).await;
        others.push(other);
    }
    let mut stranger = Browser::new(&state, "browser-d").await;
    stranger.code_login(OTHER, None).await;
    let key = state.store.reset_default_api_token(EMAIL).await.unwrap();
    let key = key.api_token;

    // Neither an API key, a cookie alone nor another site may do this.
    let call = |path: &'static str, token: Option<String>, cookie: String, origin: String| {
        let method = if path == "/v1/auth/devices" {
            "GET"
        } else {
            "POST"
        };
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, &state.config.tunnel_domain)
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, cookie)
            .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = req.body(Body::empty()).unwrap();
        let app = router(state.clone());
        async move {
            tower::ServiceExt::oneshot(app, request)
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    let (list, all) = ("/v1/auth/devices", "/v1/auth/devices/sign-out-others");
    let origin = state.config.web_origin();
    let cookie: Vec<_> = a.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let cookie = cookie.join("; ");
    let token = a.access.clone();
    for (path, token, cookie, origin, status) in [
        (list, Some(key.clone()), "", origin.as_str(), 401),
        (all, Some(key.clone()), "", origin.as_str(), 401),
        (list, None, "", origin.as_str(), 401),
        (all, None, cookie.as_str(), origin.as_str(), 401),
        (all, Some(token), "", "https://elsewhere.test", 403),
    ] {
        let result = call(path, token, cookie.into(), origin.into()).await;
        assert_eq!(result, status, "{path}");
    }
    assert_eq!(a.devices().await.len(), 3);

    let (status, left) = a.sign_out("sign-out-others").await;
    assert_eq!(status, 200);
    assert_eq!(left["devices"].as_array().unwrap().len(), 1);
    assert_eq!(left["devices"][0]["current"], true);
    for other in &mut others {
        assert_eq!(other.access().await, (401, 401));
    }
    assert_eq!(a.access().await, (200, 200));
    assert_eq!(stranger.access().await, (200, 200));
    let token = a.refresh.clone();
    assert_eq!(a.renew(&token).await.0, 200);
    let account = state
        .store
        .resolve_user_api_token(&key, "share:invoke")
        .await
        .unwrap();
    assert!(account.is_some());
}

#[tokio::test]
async fn a_device_signed_out_remotely_sends_a_notice_when_it_returns() {
    let _hash = HASH_TEST_LOCK.lock().await;
    let (_dir, state) = fixture();
    let external = || async {
        let sent = notices(&state).await;
        sent.iter()
            .map(|n| n["external"].as_bool().unwrap())
            .collect::<Vec<_>>()
    };
    let mut a = Browser::new(&state, "browser-a").await;
    a.code_login(EMAIL, None).await;
    a.set_password().await;
    let mut b = Browser::new(&state, "browser-b").await;
    b.password_login().await;
    let mut c = Browser::new(&state, "browser-c").await;
    c.code_login(EMAIL, None).await;
    assert_eq!(external().await, [true, false]);

    // Regular sign-out keeps the device known.
    let logout = "/v1/auth/session/logout";
    let (status, _) = b.send("POST", logout, true, None, Value::Null).await;
    assert_eq!(status, 200);
    b.password_login().await;
    assert_eq!(external().await, [true, false]);

    // Signed out on its own. The other devices stay known, and a missing row
    // for this browser must not make the return look like a first login.
    let conn = state.store.conn.lock().await;
    conn.execute(
        "DELETE FROM user_login_devices WHERE source_id<>'browser-b'",
        [],
    )
    .unwrap();
    drop(conn);
    let devices = a.devices().await;
    let mut others = devices.iter().filter(|d| d["current"] == false);
    let device = others.find(|d| d["method"] == "password").unwrap();
    let id = device["id"].as_str().unwrap();
    assert_eq!(a.sign_out(&format!("{id}/sign-out")).await.0, 200);
    b.password_login().await;
    assert_eq!(external().await, [true, false, true]);
    b.password_login().await;
    a.password_login().await;
    assert_eq!(external().await, [true, false, true]);

    // All others at once, until the five external notices of a day are used.
    let mut want = vec![true, false, true];
    for left in [true, true, true, false] {
        assert_eq!(a.sign_out("sign-out-others").await.0, 200);
        b.password_login().await;
        want.push(left);
        assert_eq!(external().await, want);
    }
    a.password_login().await;
    assert_eq!(external().await, want);
}

#[tokio::test]
async fn a_failed_record_or_notice_never_blocks_the_login() {
    let (_dir, state) = fixture();
    Browser::new(&state, "browser-a")
        .await
        .code_login(EMAIL, None)
        .await;
    let sql = |text: &'static str| {
        let store = state.store.clone();
        async move { store.conn.lock().await.execute_batch(text).unwrap() }
    };
    sql(
        "CREATE TRIGGER refuse_notice BEFORE INSERT ON market_notification_outbox
         WHEN NEW.event_kind='login_new_device' BEGIN SELECT RAISE(ABORT,'refused'); END;",
    )
    .await;
    let mut b = Browser::new(&state, "browser-b").await;
    b.code_login(EMAIL, None).await;
    assert_eq!(b.access().await, (200, 200));
    assert!(notices(&state).await.is_empty());
    sql("DROP TRIGGER refuse_notice; DROP TABLE user_login_devices;").await;
    b.code_login(EMAIL, None).await;
    let status = b
        .send("GET", "/v1/auth/session/me", true, None, Value::Null)
        .await;
    assert_eq!((status.0, &status.1["authenticated"]), (200, &json!(true)));
}
