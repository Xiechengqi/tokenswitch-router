//! At most two admissions for one buyer request. Both use the buyer's original
//! fingerprint, cancellation marker, rate reservation and lifetime.
use super::*;

pub(super) const HEADER: &str = "x-tokenswitch-fallback-model";

pub(super) struct Purchase<'a> {
    pub state: &'a ServerState,
    pub buyer: &'a Buyer,
    pub peer: SocketAddr,
    pub origin: ClientMetadata,
    pub headers: &'a HeaderMap,
    pub scope: Option<keys::Scope>,
    pub progress: Option<&'a keep_open::Progress>,
    pub body_bytes: usize,
    pub has_secrets: bool,
    pub conversation: Option<String>,
    pub session: Option<String>,
    pub home: Option<String>,
    pub tool: Option<crate::agent_detect::AgentKey>,
    pub idem: String,
    pub fingerprint: String,
    pub deadline: i64,
    pub requested: String,
    pub pace: Option<(Option<tokio::time::Instant>, AppError)>,
    pub paced_drops: bool,
}

#[derive(Default)]
pub(super) struct Route {
    pub fallback: Option<String>,
    pub checked: bool,
    pub second: bool,
    pub retry: bool,
    pub previous: Option<String>,
    pub until: Option<tokio::time::Instant>,
}

impl Route {
    pub fn wait_until(&mut self) -> Option<tokio::time::Instant> {
        if self.fallback.is_none() || self.second {
            return None;
        }
        Some(
            *self
                .until
                .get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_secs(10)),
        )
    }

    // Called only on a personal key, after scope, API and price checks.
    pub fn prefer(
        &self,
        c: &Connection,
        buyer: &Buyer,
        requested: &str,
        api: Api,
        tag: Option<&str>,
        ts: i64,
    ) -> Result<bool> {
        let (Some(model), Some(tag)) = (&self.fallback, tag) else {
            return Ok(false);
        };
        // token_market_orders_session bounds even a long conversation to ten minutes.
        Ok(c.query_row(
            "SELECT model=?6 AND requested_model IS NOT NULL AND status IN ('active','awaiting_usage','success')
             FROM token_market_orders INDEXED BY token_market_orders_session WHERE buyer=?1 AND session=?2 AND started_ms>?3
             AND key_id=?4 AND api=?5 AND coalesce(requested_model,model)=?7
             ORDER BY started_ms DESC,id LIMIT 1",
            params![buyer.uid,tag,ts-600_000,buyer.key,api.id(),model,requested],
            |r| r.get(0),
        ).optional()?.unwrap_or(false))
    }
}

// The HTTP status alone cannot rule out a charge, a stop or a moderation
// refusal. Only cross a committed, unpaid failure before returning a body.
pub(super) async fn failed_unpaid(state: &ServerState, id: &str) -> bool {
    let c = state.store.conn.lock().await;
    c.query_row(
        "SELECT o.status IN ('failed','interrupted') AND o.settlement_seq IS NOT NULL
            AND o.cancel_ms IS NULL AND o.due_units=0 AND o.paid_units=0 AND coalesce(o.trial_value_units,0)=0
            AND a.output_ms IS NULL AND a.result=o.reason
            AND (a.retry_safe=1 AND a.result<>'model_throttled' OR a.result IN ('upstream_error','upstream_timeout','invalid_stream',
                 'invalid_response_body','stream_error','incomplete_response'))
         FROM token_market_orders o JOIN token_market_attempts a ON a.id=o.attempt_id WHERE o.id=?1",
        params![id], |r| r.get(0),
    ).unwrap_or(false)
}

pub(super) fn unavailable_error(error: &AppError) -> bool {
    matches!(error, AppError::Coded { code:"model_temporarily_unavailable",details,.. }
        if matches!(details["reason"].as_str(), Some("no_supply" | "busy" | "seller_failed" | "supplier_scope" | "excluded_sellers"))
            && details["trial"] != "busy")
}

impl Purchase<'_> {
    pub async fn run(mut self, mut request: request::Request) -> Result<Response> {
        let mut route = Route::default();
        // None selects a recent fallback before the original creates an order.
        let original = execute(&mut self, &request, &mut route).await.transpose();
        let Some(model) = route
            .fallback
            .as_deref()
            .filter(|_| original.is_none() || route.retry)
        else {
            return original.unwrap_or_else(|| Err(inactive()));
        };
        request.retarget(model);
        route.second = original.is_some();
        route.retry = false;
        let backup = execute(&mut self, &request, &mut route)
            .await
            .and_then(|r| r.ok_or_else(inactive));
        if backup.as_ref().is_ok_and(|r| r.status().is_success()) {
            return backup;
        }
        if let Some(first) = original {
            return first;
        }
        // A sticky choice that has lost supply goes back to normal admission once.
        if !route.retry {
            return backup;
        }
        request.retarget(&self.requested);
        route.second = true;
        route.retry = false;
        execute(&mut self, &request, &mut route)
            .await
            .and_then(|r| r.ok_or_else(inactive))
    }
}
