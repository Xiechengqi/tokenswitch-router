//! PerPay Native v1. Only locally constructed paths are signed. User input
//! cannot choose a host, request-target or callback at checkout time.
use super::*;
use crate::federation::{public_addresses, public_https_origin};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use reqwest::Method;
use std::sync::atomic::{AtomicU64, Ordering};
static LAST_LOOKUP_MS: AtomicU64 = AtomicU64::new(0);
pub(super) fn last_lookup_ms() -> u64 {
    LAST_LOOKUP_MS.load(Ordering::Relaxed)
}
use serde::de::DeserializeOwned;

// Native v1 names this field in cents for a CNY payment in fen.
pub(super) const AMOUNT_FIELD: &str = "amount_cents";

pub(super) struct Client {
    pub channel: String,
    pub revision: i64,
    pub origin: String,
    pub site: String,
    pub client_id: String,
    pub key_id: String,
    pub credentials: Credentials,
    pub merchant: String,
}

#[derive(Deserialize)]
pub(super) struct Status {
    pub status: String,
    pub code: Option<String>,
    pub site_id: String,
    pub client_id: String,
    pub accepting_orders: bool,
    pub notifications_enabled: bool,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub(super) struct Order {
    pub order_id: String,
    pub merchant_order_no: String,
    pub currency: String,
    pub requested_amount_cents: i64,
    pub payable_amount_cents: i64,
    pub received_amount_cents: Option<i64>,
    pub version: i64,
    pub payment: Payment,
    pub checkout: Checkout,
    pub refund: Refund,
    pub notification: Notification,
    pub return_url: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub(super) struct Notification {
    pub notify_url: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub(super) struct Refund {
    pub status: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub(super) struct Payment {
    pub status: String,
    pub basis: String,
    pub received_amount_cents: Option<i64>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub(super) struct Checkout {
    pub status: String,
    pub expires_at: String,
    pub checkout_url: String,
}

#[derive(Debug)]
pub(super) struct Failure {
    pub status: u16,
    pub code: String,
    pub retry: i64,
}
impl Failure {
    fn uncertain() -> Self {
        Self {
            status: 0,
            code: "unknown".into(),
            retry: 5,
        }
    }
    pub fn absent(&self) -> bool {
        self.status == 404 && self.code == "order_not_found"
    }
    pub fn rejected(&self) -> bool {
        matches!(
            (self.status, self.code.as_str()),
            (
                503,
                "amount_slots_exhausted"
                    | "alipay_accounts_unavailable"
                    | "site_order_limit_exceeded"
                    | "site_paused"
                    | "system_not_ready"
                    | "reconciliation_not_ready"
                    | "system_not_configured"
                    | "order_clock_unavailable"
            ) | (429, "api_rate_limited")
                | (401, "api_authentication_failed")
                | (
                    422,
                    "validation_failed"
                        | "webhook_disabled"
                        | "webhook_target_invalid"
                        | "webhook_target_not_allowed"
                        | "return_url_invalid"
                        | "return_url_not_allowed"
                )
                | (409, "site_revision_conflict")
        )
    }
}
pub(super) fn merchant_id(origin: &str, site: &str) -> String {
    format!("perpay:v1:{origin}:{site}")
}
pub(super) fn origin(s: &str) -> Result<String, AppError> {
    public_https_origin(s)
        .map_err(|_| AppError::BadRequest("a public HTTPS domain on port 443 is required".into()))
}
pub(super) fn secret(value: &str) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let key = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| AppError::BadRequest("invalid PerPay secret".into()))?,
    );
    if key.len() != 32 {
        return Err(AppError::BadRequest("expected a 32-byte PerPay key".into()));
    }
    Ok(key)
}
pub(super) fn mac(key: &[u8], data: &str) -> Hmac<Sha256> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts arbitrary key lengths");
    m.update(data.as_bytes());
    m
}
pub(super) fn sha(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}

fn signature(
    key: &[u8],
    method: &str,
    target: &str,
    ts: i64,
    nonce: &str,
    id: &str,
    body: &[u8],
) -> String {
    let canonical = format!(
        "PERPAY-HMAC-SHA256\nv1\n{method}\n{target}\n{ts}\n{nonce}\n{id}\n{}",
        sha(body)
    );
    hex::encode(mac(key, &canonical).finalize().into_bytes())
}
pub(super) fn valid_checkout(origin: &str, raw: &str) -> bool {
    raw.strip_prefix(origin)
        .and_then(|s| s.strip_prefix("/checkout/pct1_"))
        .is_some_and(|token| {
            token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}
impl Client {
    pub fn load(
        conn: &Connection,
        runtime: &MarketPaymentsRuntime,
        id: &str,
        revision: i64,
    ) -> Result<Self, AppError> {
        let (origin,site,client_id,key_id):(String,String,String,String)=conn.query_row(
         "SELECT origin,site_id,client_id,webhook_key_id FROM market_perpay_revisions WHERE channel_id=?1 AND revision=?2",
          params![id,revision],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(db_error("read PerPay revision"))?;
        let loaded = load_revision(conn, runtime, id, revision)?;
        if loaded.merchant_id != merchant_id(&origin, &site) || loaded.credentials.key_id != KEY_ID
        {
            return Err(AppError::Conflict("PerPay merchant binding changed".into()));
        }
        Ok(Self {
            channel: id.into(),
            revision,
            origin,
            site,
            client_id,
            key_id,
            credentials: loaded.credentials,
            merchant: loaded.merchant_fingerprint,
        })
    }
    pub fn current(
        conn: &Connection,
        runtime: &MarketPaymentsRuntime,
        id: &str,
    ) -> Result<Self, AppError> {
        let revision=conn.query_row("SELECT current_revision FROM market_payment_channels WHERE id=?1 AND gateway_kind='perpay'",params![id],|r|r.get(0)).optional().map_err(db_error("current PerPay revision"))?.ok_or_else(||AppError::NotFound("PerPay channel not found".into()))?;
        Self::load(conn, runtime, id, revision)
    }
    async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        target: &str,
        body: &[u8],
    ) -> Result<T, Failure> {
        let addresses = public_addresses(&self.origin)
            .await
            .map_err(|_| Failure::uncertain())?;
        let transport = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&self.origin[8..], &addresses)
            .connect_timeout(StdDuration::from_secs(3))
            .timeout(StdDuration::from_secs(8))
            .user_agent("TokenSwitch-Router/PerPay-v1")
            .build()
            .map_err(|_| Failure::uncertain())?;
        let nonce = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let ts = Utc::now().timestamp();
        let key = secret(&self.credentials.api_secret).map_err(|_| Failure::uncertain())?;
        let sig = signature(
            &key,
            method.as_str(),
            target,
            ts,
            &nonce,
            &self.client_id,
            body,
        );
        let mut req = transport
            .request(method, format!("{}{target}", self.origin))
            .header("X-PerPay-Client-Id", &self.client_id)
            .header("X-PerPay-Timestamp", ts.to_string())
            .header("X-PerPay-Nonce", nonce)
            .header("X-PerPay-Signature-Version", "v1")
            .header("X-PerPay-Signature", sig);
        if !body.is_empty() {
            req = req
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_owned());
        }
        let mut res = req.send().await.map_err(|_| Failure::uncertain())?;
        let status = res.status().as_u16();
        let retry = res
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|x| x.to_str().ok()?.parse::<i64>().ok())
            .unwrap_or(5)
            .clamp(1, 86400);
        let mut raw = Vec::new();
        while let Some(bytes) = res.chunk().await.map_err(|_| Failure::uncertain())? {
            if raw.len() + bytes.len() > 256 * 1024 {
                return Err(Failure::uncertain());
            }
            raw.extend_from_slice(&bytes);
        }
        #[derive(Deserialize)]
        struct Response<T> {
            data: T,
        }
        if matches!(status, 200 | 201) {
            return serde_json::from_slice::<Response<T>>(&raw)
                .map(|v| v.data)
                .map_err(|_| Failure::uncertain());
        }
        let code = serde_json::from_slice::<Value>(&raw)
            .ok()
            .and_then(|v| v.pointer("/error/code")?.as_str().map(str::to_owned))
            .filter(|s| s.len() < 80 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or_else(|| "unknown".into());
        Err(Failure {
            status,
            code,
            retry,
        })
    }
    pub async fn status(&self) -> Result<Status, AppError> {
        let data: Status = self
            .send(Method::GET, "/api/v1/system/status", &[])
            .await
            .map_err(|f| {
                if f.status == 401 {
                    AppError::BadRequest("PerPay authentication failed".into())
                } else {
                    unavailable()
                }
            })?;
        if data.site_id != self.site || data.client_id != self.client_id {
            return Err(AppError::Conflict("PerPay site or client mismatch".into()));
        }
        Ok(data)
    }
    pub async fn create(&self, body: &str) -> Result<Order, Failure> {
        self.send(Method::POST, "/api/v1/orders", body.as_bytes())
            .await
    }
    pub async fn lookup(&self, order: &Local) -> Result<Order, Failure> {
        let path = match &order.gateway {
            Some(id) => format!(
                "/api/v1/orders/{}",
                Uuid::parse_str(id).map_err(|_| Failure::uncertain())?
            ),
            None => format!("/api/v1/orders/by-merchant-no/{}", order.number),
        };
        let start = std::time::Instant::now();
        let result = self.send(Method::GET, &path, &[]).await;
        LAST_LOOKUP_MS.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        result
    }
    pub async fn close(&self, id: Uuid) -> Result<Order, Failure> {
        self.send(
            Method::POST,
            &format!("/api/v1/orders/{id}/actions/close"),
            &[],
        )
        .await
    }
    pub async fn event(&self, id: Uuid) -> Result<Value, Failure> {
        self.send(Method::GET, &format!("/api/v1/events/{id}"), &[])
            .await
    }
}

#[cfg(test)]
#[test]
fn native_v1_signing_vector() {
    let key = secret("a-dHlqRZSOZUkhy3C3qNs4q3jPfB1csgao5qOlBCfI0").unwrap();
    assert_eq!(
        signature(
            &key,
            "POST",
            "/v1/orders/%E6%94%B6%E6%AC%BE?note=%E6%B5%8B%E8%AF%95&order_id=A-1",
            1786708800,
            "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU",
            "client_test_01",
            r#"{"amount":"10.00","note":"收款\u0000"}"#.as_bytes()
        ),
        "8a71e37ddfaa23364e2610478b15ead1b4de71a43293c31a270b6e001594cbc2"
    );
}
