//! Seller-first review shared by daily Share and Token purchases. All state
//! transitions below run in the caller's IMMEDIATE transaction.
use crate::{
    ServerState,
    db::{Connection, OptionalExtension, TransactionBehavior, params},
    error::AppError,
    market_finance_auth as auth, market_notifications as notices, share_daily, token_market,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, AppError>;
const DAY: i64 = 86_400_000;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Market {
    Share,
    Token,
}
use Market::*;

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Refund,
    Decline,
    Withdraw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: Action,
    #[serde(default)]
    reason: String,
}

pub(crate) fn other() -> String {
    "other".into()
}

pub(crate) fn validate(problem: &str, reason: &str) -> Result<()> {
    let n = reason.trim().chars().count();
    if n > 1000
        || !matches!(
            problem,
            "unavailable" | "slow" | "model" | "usage" | "other"
        )
        || (problem == "other" && n < 5)
    {
        return Err(AppError::BadRequest(
            "Choose a problem. For other issues, write at least 5 characters.".into(),
        ));
    }
    Ok(())
}

fn time(ts: i64) -> Result<String> {
    DateTime::from_timestamp_millis(ts)
        .map(|t| t.to_rfc3339())
        .ok_or_else(|| AppError::Internal("invalid claim timestamp".into()))
}

pub(crate) fn active(c: &Connection, seller: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND status='active')",
        params![seller],
        |r| r.get(0),
    )?)
}

// A third dismissal starts its own 30-day window even if the first dismissal
// ages out the next day. Withdrawals and seller disagreements never count.
fn manual(c: &Connection, buyer: &str, ts: i64) -> Result<bool> {
    Ok(c.query_row("WITH rejections(t) AS (
        SELECT resolved_ms FROM share_daily_claims WHERE buyer_user_id=?1 AND resolution='reject' AND resolved_ms BETWEEN ?2 AND ?3
        UNION ALL SELECT resolved_ms FROM token_market_claims WHERE buyer=?1 AND resolution='dismissed' AND resolved_ms BETWEEN ?2 AND ?3
    ) SELECT EXISTS(SELECT 1 FROM (SELECT t,lag(t,2) OVER (ORDER BY t) AS first FROM rejections)
        WHERE t>?4 AND t-first<=?5)", params![buyer,ts-60*DAY,ts,ts-30*DAY,30*DAY], |r|r.get(0))?)
}

impl Market {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Share => "share",
            Token => "token",
        }
    }

    pub(crate) fn routes(self) -> Router<ServerState> {
        let path = match self {
            Share => "/v1/share-daily/me/claims",
            Token => "/v1/token-market/me/claims",
        };
        Router::new()
            .route(path, get(list))
            .route(&format!("{path}/:id"), post(act))
            .layer(Extension(self))
    }

    fn parties(self, c: &Connection, id: &str) -> Result<(String, String)> {
        let sql = match self {
            Share => {
                "SELECT k.buyer_user_id,s.provider_user_id FROM share_daily_claims k JOIN share_daily_subscriptions s ON s.id=k.subscription_id WHERE k.id=?1"
            }
            Token => "SELECT buyer,seller FROM token_market_orders WHERE id=?1",
        };
        c.query_row(sql, params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(missing)
    }

    pub(crate) fn open(
        self,
        c: &Connection,
        id: &str,
        problem: &str,
        facts: Value,
        ts: i64,
    ) -> Result<()> {
        let (buyer, seller) = self.parties(c, id)?;
        c.execute("INSERT INTO market_claim_feedback(market,claim_id,seller,problem,facts_json,deadline_ms)
            VALUES(?1,?2,?3,?4,?5,?6)",params![self.name(),id,seller,problem,facts.to_string(),ts+3*DAY])?;
        self.start(c, id, &buyer, &seller, ts, true)
    }

    fn start(
        self,
        c: &Connection,
        id: &str,
        buyer: &str,
        seller: &str,
        ts: i64,
        fresh: bool,
    ) -> Result<()> {
        if !active(c, seller)? {
            return self.escalate(c, id, "manual", "", ts);
        }
        if manual(c, buyer, ts)? {
            self.escalate(c, id, "manual", "", ts)?;
            if fresh {
                self.notice(c, id, seller, "manual", ts)?;
            }
            return Ok(());
        }
        self.notice(c, id, seller, "opened", ts)
    }

    fn notice(self, c: &Connection, id: &str, user: &str, stage: &str, ts: i64) -> Result<()> {
        let role = if stage == "declined" {
            "buyer"
        } else {
            "provider"
        };
        let mut data = json!({"claimId":id,"stage":stage,"role":role});
        // Only the informational notice quotes the seller's net hold. A
        // request for a refund still quotes what the buyer paid.
        data["amountUnits"] = if stage == "manual" {
            let sql = match self {
                Share => {
                    "SELECT sum(d.fee_units-d.refund_units-d.commission_units)
                    FROM share_daily_claims k JOIN share_daily_settlements d
                    ON d.subscription_id=k.subscription_id AND d.day=k.day
                    WHERE k.id=?1 AND d.payout='disputed'"
                }
                Token => "SELECT paid_units-fee_units FROM token_market_orders WHERE id=?1",
            };
            c.query_row(sql, params![id], |r| r.get::<_, i64>(0))?
                .to_string()
                .into()
        } else {
            c.query_row(
                "SELECT json_extract(facts_json,'$.amountUnits') FROM market_claim_feedback WHERE market=?1 AND claim_id=?2",
                params![self.name(), id],
                |r| r.get::<_, Option<String>>(0),
            )?.into()
        };
        let (kind, object, subject) = match self {
            Share => {
                let (sub,name,day):(String,Option<String>,i64)=c.query_row("SELECT k.subscription_id,h.subdomain,k.day FROM share_daily_claims k
                    JOIN share_daily_subscriptions s ON s.id=k.subscription_id LEFT JOIN shares h ON h.share_id=s.share_id WHERE k.id=?1",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
                let name = crate::share_daily::subscription_name(c, &sub, name)?;
                data["share"] = json!(crate::share_daily::notice_label(name));
                data["day"] = json!(day);
                data["subscriptionId"] = json!(sub);
                ("share_daily_claim", "share_daily", sub)
            }
            Token => {
                data["orderId"] = json!(id);
                let (model, day): (String, i64) = c.query_row(
                    "SELECT model,started_ms/86400000 FROM token_market_orders WHERE id=?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                data["model"] = model.into();
                if stage == "manual" {
                    data["day"] = day.into();
                }
                ("token_claim", "token_order", id.to_owned())
            }
        };
        notices::enqueue_user_notification_tx(
            c,
            role,
            user,
            kind,
            object,
            &subject,
            &format!("{kind}:{id}:{stage}"),
            data,
            &time(ts)?,
        )?;
        if matches!(stage, "opened" | "reminder") {
            c.execute(
                "UPDATE market_claim_feedback SET notified=?3 WHERE market=?1 AND claim_id=?2",
                params![self.name(), id, if stage == "reminder" { 2 } else { 1 }],
            )?;
        }
        Ok(())
    }

    fn escalate(self, c: &Connection, id: &str, state: &str, reply: &str, ts: i64) -> Result<()> {
        c.execute(
            "UPDATE market_claim_feedback SET response=?3,reply=?4 WHERE market=?1 AND claim_id=?2",
            params![self.name(), id, state, reply],
        )?;
        match self {
            Share => share_daily::claims::escalate(c, id, ts),
            Token => token_market::review::escalate(c, id, ts),
        }
    }

    pub(crate) fn respond(
        self,
        c: &Connection,
        id: &str,
        user: &str,
        action: Action,
        reason: &str,
        ts: i64,
    ) -> Result<()> {
        let (buyer, seller) = self.parties(c, id)?;
        let withdraw = action == Action::Withdraw;
        if user != if withdraw { &buyer } else { &seller } {
            return Err(missing());
        }
        let (state, deadline): (String, i64) = c
            .query_row(
                "SELECT response,deadline_ms FROM market_claim_feedback
            WHERE market=?1 AND claim_id=?2 AND closed_ms IS NULL",
                params![self.name(), id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(changed)?;
        if !(state == "waiting" && deadline > ts || withdraw && state == "manual") {
            return Err(changed());
        }
        if !withdraw && !active(c, &seller)? {
            return Err(missing());
        }
        match action {
            Action::Decline => {
                if !(5..=1000).contains(&reason.trim().chars().count()) {
                    return Err(AppError::BadRequest(
                        "Give a reason in 5 to 1000 characters.".into(),
                    ));
                }
                self.escalate(c, id, "declined", reason.trim(), ts)?;
                self.notice(c, id, &buyer, "declined", ts)
            }
            Action::Withdraw => self.finish(c, id, user, "withdrawn", ts),
            Action::Refund => self.finish(c, id, user, "refund", ts),
        }
    }

    fn finish(self, c: &Connection, id: &str, actor: &str, response: &str, ts: i64) -> Result<()> {
        let withdraw = response == "withdrawn";
        match self {
            Share => share_daily::claims::finish(c, actor, id, !withdraw, withdraw, "", ts),
            Token => token_market::review::act(
                c,
                id,
                actor,
                if withdraw { "withdraw" } else { "refunded" },
                "",
                None,
                ts,
            ),
        }?;
        c.execute(
            "UPDATE market_claim_feedback SET response=?3 WHERE market=?1 AND claim_id=?2",
            params![self.name(), id, response],
        )?;
        Ok(())
    }

    pub(crate) fn waiting(self, c: &Connection, id: &str) -> Result<bool> {
        Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM market_claim_feedback WHERE market=?1 AND claim_id=?2 AND response='waiting')",
            params![self.name(),id],|r|r.get(0))?)
    }

    pub(crate) fn due(self, c: &Connection, ts: i64) -> Result<Vec<String>> {
        Ok(c.prepare(
            "SELECT claim_id FROM market_claim_feedback f
            WHERE market=?1 AND response='waiting' AND closed_ms IS NULL AND
            (notified=0 OR deadline_ms<=?2 OR (notified=1 AND deadline_ms<=?3)
            OR NOT EXISTS(SELECT 1 FROM users WHERE id=f.seller AND status='active'))
            ORDER BY deadline_ms LIMIT 100",
        )?
        .query_map(params![self.name(), ts, ts + DAY], |r| r.get(0))?
        .collect::<crate::db::Result<Vec<_>>>()?)
    }

    pub(crate) fn tick(self, c: &Connection, id: &str, ts: i64) -> Result<()> {
        let Some((seller, due, stage)) = c
            .query_row(
                "SELECT seller,deadline_ms,notified FROM market_claim_feedback
            WHERE market=?1 AND claim_id=?2 AND response='waiting' AND closed_ms IS NULL",
                params![self.name(), id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(());
        };
        if stage == 0 {
            // Old claims did not capture a snapshot. Use the records still available.
            let facts = match self {
                Share => share_daily::claims::snapshot_for_claim(c, id, ts)?,
                Token => token_market::review::snapshot(c, id)?,
            };
            c.execute(
                "UPDATE market_claim_feedback SET facts_json=?3 WHERE market=?1 AND claim_id=?2",
                params![self.name(), id, facts.to_string()],
            )?;
            // The owner was alerted when it was filed. It is the seller's turn now.
            match self {
                Share => share_daily::claims::hand_back(c, id, ts)?,
                Token => token_market::review::hand_back(c, id, ts)?,
            }
            let (buyer, _) = self.parties(c, id)?;
            if due > ts + DAY {
                return self.start(c, id, &buyer, &seller, ts, false);
            }
            if manual(c, &buyer, ts)? {
                return self.escalate(c, id, "manual", "", ts);
            }
        }
        if !active(c, &seller)? {
            return self.escalate(c, id, "manual", "", ts);
        }
        if due <= ts {
            self.finish(c, id, "timeout", "timeout", ts)
        } else if due <= ts + DAY && stage < 2 {
            self.notice(c, id, &seller, "reminder", ts)
        } else {
            Ok(())
        }
    }

    pub(crate) fn attach(self, c: &Connection, id: &str, claim: &mut Value) -> Result<()> {
        let row=c.batch_row(crate::db::By::Claim,"SELECT problem,facts_json,deadline_ms,response,reply,note,claim_id FROM market_claim_feedback WHERE market=?2 AND claim_id IN (SELECT value FROM json_each(?1))",
            params![id,self.name()],|r|Ok(json!({"problem":r.get::<_,String>(0)?,
                "facts":serde_json::from_str::<Value>(&r.get::<_,String>(1)?).unwrap_or_default(),
                "deadlineMs":r.get::<_,i64>(2)?,"response":r.get::<_,String>(3)?,
                "reply":r.get::<_,String>(4)?,"reviewNote":r.get::<_,String>(5)?}))).optional()?;
        if let Some(Value::Object(fields)) = row
            && let Some(obj) = claim.as_object_mut()
        {
            obj.extend(fields)
        }
        Ok(())
    }

    pub(crate) fn owner_count(self, c: &Connection) -> Result<i64> {
        Ok(c.query_row(
            "SELECT count(*) FROM market_claim_feedback
            WHERE market=?1 AND closed_ms IS NULL AND response IN ('manual','declined')",
            params![self.name()],
            |r| r.get(0),
        )?)
    }

    // Keep the private seller detail out of the bell projection.
    fn seller_query(self, summary: bool) -> String {
        let (label, amount, detail, source) = match self {
            Share => ("h.subdomain", "(SELECT sum(fee_units-refund_units) FROM share_daily_settlements d
                WHERE d.subscription_id=k.subscription_id AND d.day=k.day AND d.payout='disputed')",
                "'day',k.day,'share',h.subdomain,'buyerEmail',s.buyer_email",
                "JOIN share_daily_claims k ON k.id=f.claim_id
                 JOIN share_daily_subscriptions s ON s.id=k.subscription_id AND s.provider_user_id=f.seller
                 LEFT JOIN shares h ON h.share_id=s.share_id"),
            Token => ("o.model","o.paid_units","'day',o.started_ms/86400000,'model',o.model",
                "JOIN token_market_claims k ON k.order_id=f.claim_id
                 JOIN token_market_orders o ON o.id=k.order_id AND o.seller=f.seller"),
        };
        let select = if summary {
            format!("f.claim_id,{label},{amount},f.deadline_ms")
        } else {
            format!("json_object('id',f.claim_id,'deadlineMs',f.deadline_ms,'response',f.response,
            'problem',f.problem,'facts',json(f.facts_json),'reason',k.reason,{detail},'amountUnits',cast({amount} AS TEXT))")
        };
        format!(
            "SELECT {select} FROM market_claim_feedback f {source}
            WHERE f.market=?1 AND f.seller=?2 AND f.response='waiting' AND f.closed_ms IS NULL"
        )
    }

    pub(crate) fn todos(
        self,
        c: &Connection,
        user: &str,
        ts: i64,
        list: &mut crate::market_todos::List,
    ) -> Result<()> {
        let mut sql = self.seller_query(true);
        sql.push_str(" AND f.deadline_ms>?3");
        let mut query = c.prepare(&sql)?;
        for row in query.query_map(params![self.name(), user, ts], |r| {
            let kind = if self == Share {
                "share_claim"
            } else {
                "token_claim"
            };
            let mut item = crate::market_todos::Todo::new(
                kind,
                self.name(),
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            );
            item.amount_units = r.get::<_, Option<i64>>(2)?.map(|n| n.to_string());
            item.deadline_ms = r.get(3)?;
            Ok(item)
        })? {
            list.push(row?);
        }
        Ok(())
    }

    pub(crate) fn selling(self, c: &Connection, user: &str) -> Result<Value> {
        let mut sql = self.seller_query(false);
        sql.push_str(" ORDER BY f.deadline_ms");
        let items = c
            .prepare(&sql)?
            .query_map(params![self.name(), user], |r| {
                Ok(serde_json::from_str::<Value>(&r.get::<_, String>(0)?).unwrap_or_default())
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        Ok(json!({"items":items}))
    }
}

fn changed() -> AppError {
    AppError::Conflict("Claim changed. Refresh before deciding.".into())
}
fn missing() -> AppError {
    AppError::NotFound("claim not found".into())
}

async fn list(
    State(s): State<ServerState>,
    Extension(m): Extension<Market>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let u = crate::api::resolve_router_session(&s, &h)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
    let c = s.store.conn.lock().await;
    auth::require_live_session_tx(&c, &u, &Utc::now().to_rfc3339())?;
    Ok(Json(m.selling(&c, &u.user_id)?))
}

async fn act(
    State(s): State<ServerState>,
    Extension(m): Extension<Market>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Input>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ts = Utc::now().timestamp_millis();
    auth::require_live_session_tx(&tx, &u, &time(ts)?)?;
    m.respond(&tx, &id, &u.user_id, input.action, &input.reason, ts)?;
    tx.commit()?;
    Ok(Json(json!({"ok":true})))
}
