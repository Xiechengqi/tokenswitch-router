//! Semantic notification policy and independently persisted channel attempts.
//! No network call is made while holding a database lock.
use super::*;
use crate::notifications::{DeliveryFailure, FrozenEmailEnvelope};
use crate::telegram::TelegramFailureCode;
use sha2::{Digest, Sha256};

fn text_field<'a>(item: &'a Claimed, key: &str) -> &'a str {
    item.payload.get(key).and_then(Value::as_str).unwrap_or("")
}
pub(super) fn purpose(item: &Claimed) -> Option<&'static str> {
    if share_access::is_notice(item) {
        return Some("share_access");
    }
    let role = text_field(item, "role");
    let exited = item.payload["reason"] == "exit";
    match item.event_kind.as_str() {
        // Only an explicit Alipay review outcome warrants an external receipt.
        "topup_closed_unpaid" if item.payload["channel"] == "perpay" => Some("topup_review_closed"),
        event if IN_APP_ONLY.contains(&event) => None,
        "email_check" => Some("email_check"),
        "chat_reply" => Some("chat_reply"),
        "client_console_down" => Some("client_console_down"),
        "share_account_failed" => Some("share_account_failed"),
        "owner_alert" => Some("owner_alert"),
        "refund_status" => None,
        "share_pool_reached" | "share_pool_failed" => Some("share_pool_notice"),
        "share_pool_bound" if role == "buyer" => Some("share_pool_notice"),
        // Changing the next period replaces a pending renewal; the buyer just did that.
        "share_daily_failed"
            if role == "buyer" && !exited && item.payload["reason"] != "plan_changed" =>
        {
            Some("share_daily_failed")
        }
        "share_daily_ended" if item.payload["trial"] == true => (role == "buyer"
            && !matches!(text_field(item, "reason"), "trial_failed" | "purchased"))
        .then_some("share_daily_ended"),
        "share_daily_ended" if role == "provider" || (role == "buyer" && !exited) => {
            Some("share_daily_ended")
        }
        "share_daily_declined" | "share_daily_exit_available" if role == "buyer" => {
            Some("share_daily_subscription")
        }
        "share_daily_self_use" | "share_daily_private_use" if role == "provider" => {
            Some("share_daily_own_use")
        }
        "token_dismissed" | "token_refunded" | "token_matured" => Some("token_claim_result"),
        "token_restricted" | "token_released" if role == "provider" => Some("token_earnings"),
        "token_unlist_failed" if role == "provider" => Some("token_unlist_failed"),
        "share_termination_updated" => {
            let stage = text_field(item, "stage").split(':').next()?;
            let actor = text_field(item, "actorRole");
            (matches!(stage, "settled" | "timeout") || (!actor.is_empty() && actor != role))
                .then_some("share_termination_updated")
        }
        "voucher_order_updated" => match (text_field(item, "action"), text_field(item, "role")) {
            ("paymentReminder", "buyer") => Some("voucher_payment_reminder"),
            ("expired", "buyer") => Some("voucher_order_expired"),
            ("paid" | "reopened", "seller") => Some("voucher_payment_reported"),
            ("overdue", "buyer" | "seller") => Some("voucher_order_overdue"),
            ("withdrawn", "seller") => Some("voucher_payment_withdrawn"),
            ("reminder", "seller") => Some("voucher_delivery_reminder"),
            ("delivered", _) => Some("voucher_delivery"),
            ("disputed" | "escalated" | "late", _) => Some("voucher_review"),
            ("reversed", "buyer" | "handler") => Some("voucher_review"),
            ("note", "seller") if text_field(item, "status") == "delivered" => {
                Some("voucher_review")
            }
            ("asked", "buyer" | "seller") | ("appealed", "handler") => Some("voucher_review"),
            (
                "falsePayment" | "clearRestriction" | "returned" | "lateClosed" | "upheld"
                | "reversalConfirmed" | "reversalDismissed" | "reversalSettled",
                _,
            ) => Some("voucher_decision"),
            _ => None,
        },
        "voucher_seller_changed" => Some("voucher_seller_status"),
        "voucher_card_redeemed" => Some("voucher_card_redeemed"),
        // A daily summary drops the deadline and may combine Clients with Shares.
        "renewal_upcoming_shortfall" if item.payload["leaseId"].is_string() => {
            Some("client_renewal_shortfall")
        }
        "wallet_low_runway" | "renewal_upcoming_shortfall" => Some("funding_summary"),
        _ if share_access::is_rental_quota(item) => Some("share_quota_notice"),
        "share_daily_quota_low" | "share_daily_quota_used" => Some("share_daily_quota_notice"),
        "share_daily_down" | "share_daily_back" => Some("share_daily_outage_notice"),
        "share_daily_listing_idle" => Some("share_daily_listing_idle"),
        "share_daily_ending" => Some("share_daily_ending"),
        "share_listing_expiring" if role == "provider" => Some("share_listing_expiring"),
        "share_daily_order_waiting" if role == "provider" => Some("share_daily_order_waiting"),
        "share_daily_order_failed" if role == "provider" => Some("share_daily_order_failed"),
        "market_maintenance" => Some("market_maintenance"),
        "share_daily_changed" => Some("share_daily_changed"),
        "share_daily_refunded" if item.payload["items"].is_array() => {
            Some("share_daily_refund_receipt")
        }
        "share_daily_renewal" | "share_daily_renewal_short" | "share_daily_paused" => {
            Some("share_daily_renewal_notice")
        }
        "client_ai_unreachable" => Some("client_ai_unreachable"),
        "client_lease_changed" => Some("client_lease_changed"),
        "client_lease_down" | "client_lease_back" | "client_lease_exit_free" => {
            Some("client_lease_outage_notice")
        }
        "client_price_increase" | "client_price_changed" => Some("client_price_change"),
        "client_lease_expiring" => Some("client_lease_expiring"),
        "market_sold" => Some("market_sold"),
        "seller_income_week" => Some("seller_income_week"),
        "token_listing_stopped"
        | "token_listing_resumed"
        | "token_offer_changed"
        | "token_source_expiring" => Some("token_listing_notice"),
        "token_source_verified" | "token_source_declined" => Some("token_source_decision"),
        "token_balance_low" | "token_balance_out" => Some("token_balance_notice"),
        "share_daily_claim" | "token_claim" => Some("market_claim"),
        "usage_high" => Some("usage_comparison"),
        "secret_exposed" => Some("secret_exposure"),
        "login_password_changed" => Some("login_password_changed"),
        // Without a purpose a notice stays in the bell.
        "login_new_device" if item.payload["external"] == true => Some("login_new_device"),
        "token_key_limit_low"
        | "token_key_limit_used"
        | "token_price_blocked"
        | "token_price_up" => Some("token_key_notice"),
        "market_alert_matched" => Some("market_alert"),
        "market_access_requested" | "market_access_approved" | "market_access_rejected" => {
            Some("market_access")
        }
        "contract_resumed" => Some("service_recovery_summary"),
        "finance_hold" => Some("finance_hold"),
        "topup_credited" | "topup_credited_received" => Some("topup_receipt"),
        "topup_refunded" => Some("topup_refund_receipt"),
        "topup_duplicate_payment" => Some("topup_duplicate_review"),
        "topup_review_required" => Some("topup_payment_review"),
        "topup_payment_not_found" => Some("topup_payment_not_found"),
        "topup_reversed" => Some("topup_adjustment"),
        "wallet_transfer_sent" => Some("transfer_sent_receipt"),
        "wallet_transfer_received" => Some("transfer_received_receipt"),
        "wallet_transfer_pending" => Some("transfer_pending_receipt"),
        "wallet_transfer_cancelled" => Some("transfer_cancelled_receipt"),
        "wallet_transfer_return_requested" => Some("transfer_return_request"),
        "wallet_transfer_return_resolved" => Some("transfer_return_receipt"),
        "wallet_passkey_registered" => Some("wallet_passkey_registered"),
        "wallet_passkey_recovery" => Some("wallet_passkey_recovery"),
        "commission_policy_changed" => Some("provider_fee_change"),
        "earnings_held" => Some("provider_hold"),
        "earnings_released" => Some("provider_hold_released"),
        "contract_suspended" => Some("service_paused"),
        "service_status_summary" => Some("service_status_summary"),
        "contract_terminating_soon" => Some("service_ending_warning"),
        "contract_terminated" => Some("service_ended"),
        "client_termination_settled" => Some("client_termination_receipt"),
        "client_termination_claim" => Some("client_termination_claim"),
        "dispute_resolved" => Some("service_dispute_decision"),
        "share_account_low" | "share_account_used_up" => Some("account_quota"),
        _ => None,
    }
}

pub(super) fn semantic_key(item: &Claimed, purpose: &str) -> String {
    let created = text_field(item, "notificationTime");
    if purpose == "share_access" || item.event_kind == "secret_exposed" {
        return format!("{purpose}:{}", item.id);
    }
    if purpose == "service_paused" {
        let contract = text_field(item, "contractId");
        let started = text_field(item, "suspensionStartedAt");
        if !contract.is_empty() && !started.is_empty() {
            // Keep the historical key shape so an attempted legacy envelope
            // keeps its original provider idempotency key after an upgrade.
            return format!("service_paused:contract_suspended:{contract}:{started}");
        }
    }
    if purpose == "funding_summary" {
        return format!("funding:{}", created.get(..10).unwrap_or(&item.id));
    }
    if purpose == "service_recovery_summary" && !item.payload["leaseId"].is_string() {
        let bucket = DateTime::parse_from_rfc3339(created)
            .map(|t| t.timestamp() / 300)
            .unwrap_or(0);
        return format!("service-recovery:{bucket}");
    }
    format!(
        "{purpose}:{}",
        item.payload
            .get("notificationEventKey")
            .and_then(Value::as_str)
            .unwrap_or(&item.id)
    )
}

pub(super) fn configured_sender(config: &crate::config::Config) -> Option<String> {
    config
        .resend_api_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())?;
    english_sender(&crate::notifications::notification_sender(config)?)
}

pub(super) fn english_sender(configured: &str) -> Option<String> {
    let address = if let Some((_, tail)) = configured.rsplit_once('<') {
        tail.strip_suffix('>')?.trim()
    } else {
        configured.trim()
    };
    if !address.is_ascii()
        || !address.contains('@')
        || address
            .bytes()
            .any(|c| c.is_ascii_whitespace() || matches!(c, b'<' | b'>'))
    {
        return None;
    }
    Some(format!("TokenSwitch <{address}>"))
}

pub(super) fn failure(
    message: &str,
    retryable: bool,
    retry_at: Option<DateTime<Utc>>,
) -> DeliveryFailure {
    DeliveryFailure {
        retryable,
        platform_rejected: false,
        retry_at,
        message: message.into(),
        failure_code: None,
        failure_hint: None,
        failure_details: None,
    }
}

const BACKLOG_PER_HOUR: i64 = 20;
const BACKLOG_PER_DAY: i64 = 50;

pub(super) struct Attempt {
    pub id: String,
    pub token: String,
    pub envelope: Value,
    telegram_binding: Option<(String, Option<String>, i64)>,
    pub key: String,
    pub attempts: i64,
    first_attempt: bool,
    deadline: DateTime<Utc>,
}
pub(super) enum Prepared {
    Done(String),
    Deferred(DateTime<Utc>),
    Send(Attempt),
}

/// Persist before the provider request. A changed template/config can never
/// mutate the body under an already-used provider idempotency key.
#[cfg(test)]
pub(super) fn prepare_tx(
    conn: &Connection,
    item: &Claimed,
    channel: &str,
    purpose: &str,
    envelope: Value,
    ready: bool,
    time: &str,
) -> Result<Prepared, AppError> {
    prepare_with_limits_tx(
        conn,
        item,
        channel,
        purpose,
        envelope,
        ready,
        time,
        &crate::config::ServiceNoticeLimits::default(),
        |_| {},
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_with_limits_tx(
    conn: &Connection,
    item: &Claimed,
    channel: &str,
    purpose: &str,
    envelope: Value,
    ready: bool,
    time: &str,
    limits: &crate::config::ServiceNoticeLimits,
    render_mail: impl FnOnce(&mut Value),
) -> Result<Prepared, AppError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin channel notification claim"))?;
    let prepared = prepare_in_tx(
        &tx,
        item,
        channel,
        purpose,
        envelope,
        ready,
        time,
        limits,
        render_mail,
    )?;
    tx.commit()
        .map_err(db_error("commit channel notification claim"))?;
    Ok(prepared)
}

/// Mail held back by an outage goes out slowly once it is over, so that it
/// leaves quota for sign-in codes and new mail. Refused attempts do not count:
/// they restore `first_attempt_at` to NULL.
fn backlog_is_full_tx(conn: &Connection, time: &str) -> Result<bool, AppError> {
    let (hour, day): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(julianday(first_attempt_at)>julianday(?1,'-1 hour')),0),COUNT(*)
             FROM market_notification_deliveries
             WHERE channel='email' AND first_attempt_at>=date(?1,'-1 day')
               AND julianday(first_attempt_at)>julianday(?1,'-1 day')
               AND julianday(first_attempt_at)-julianday(created_at)>=9.0/1440",
            params![time],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_error("read delayed email budget"))?;
    Ok(hour >= BACKLOG_PER_HOUR || day >= BACKLOG_PER_DAY)
}

#[allow(clippy::too_many_arguments)]
fn prepare_in_tx(
    conn: &Connection,
    item: &Claimed,
    channel: &str,
    purpose: &str,
    mut envelope: Value,
    ready: bool,
    time: &str,
    limits: &crate::config::ServiceNoticeLimits,
    render_mail: impl FnOnce(&mut Value),
) -> Result<Prepared, AppError> {
    let mut semantic = semantic_key(item, purpose);
    if let Some(ids) = envelope
        .get("outageIds")
        .or_else(|| envelope.get("exitIds"))
        .or_else(|| envelope.get("listingIds"))
        .or_else(|| envelope.get("accountShares"))
        .or_else(|| envelope.get("consoleClients"))
        .or_else(|| envelope.get("accessShares"))
        .or_else(|| envelope.get("chatReplies"))
    {
        // An attempted envelope is immutable. Only a pending channel may
        // replace its obsolete list, never repeat a successful sibling.
        let digest = hex::encode(Sha256::digest(ids.to_string()));
        semantic.push_str(&format!(":{digest}"));
        conn.execute(
            "UPDATE market_notification_deliveries SET status=CASE WHEN status='claimed'
                    OR (purpose='share_access' AND channel='email' AND first_attempt_at IS NOT NULL)
                 THEN 'uncertain' ELSE 'suppressed' END,
                 claim_token=NULL, claim_expires_at=NULL, last_error='notification list changed'
             WHERE event_id=?1 AND channel=?2 AND semantic_key!=?3 AND (status IN ('queued','blocked_config')
                OR (status='claimed' AND claim_expires_at<=?4))",
            params![item.id,channel,semantic,time],
        ).map_err(db_error("replace obsolete notification list"))?;
        if let Some(status) = conn
            .query_row(
                "SELECT status FROM market_notification_deliveries
             WHERE event_id=?1 AND channel=?2 AND semantic_key!=?3
               AND status IN ('sent','failed','uncertain','claimed') LIMIT 1",
                params![item.id, channel, semantic],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error("check previous group delivery"))?
        {
            if status == "claimed" {
                return Err(AppError::ServiceUnavailable(
                    "previous group delivery in flight".into(),
                ));
            }
            return Ok(Prepared::Done(status));
        }
    }
    let id = Uuid::new_v4().to_string();
    let key = format!("market-delivery-{id}");
    conn.execute("INSERT OR IGNORE INTO market_notification_deliveries(id,event_id,recipient_user_id,channel,purpose,semantic_key,status,envelope_json,idempotency_key,next_attempt_at,created_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
        params![id,item.id,item.recipient_user_id,channel,purpose,semantic,if ready {"queued"}else{"blocked_config"},envelope.to_string(),key,time]).map_err(db_error("create channel notification"))?;
    let (id,status,saved,key,attempts,first,lease,next,created,refused):(String,String,String,String,i64,Option<String>,Option<String>,String,String,bool)=conn.query_row(
        "SELECT id,status,envelope_json,idempotency_key,attempts,first_attempt_at,claim_expires_at,next_attempt_at,created_at,last_error IS NOT NULL FROM market_notification_deliveries WHERE recipient_user_id=?1 AND channel=?2 AND semantic_key=?3",
        params![item.recipient_user_id,channel,semantic],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?))).map_err(db_error("read channel notification"))?;
    if matches!(
        status.as_str(),
        "sent" | "suppressed" | "failed" | "uncertain"
    ) {
        return Ok(Prepared::Done(status));
    }
    let saved: Value = serde_json::from_str(&saved)
        .map_err(|_| AppError::Internal("invalid frozen notification envelope".into()))?;
    let parse = |value: &str| {
        DateTime::parse_from_rfc3339(value)
            .map(|t| t.with_timezone(&Utc))
            .map_err(|_| AppError::Internal("invalid persisted notification deadline".into()))
    };
    if status == "claimed" && lease.as_deref().is_some_and(|at| at > time) {
        return Ok(Prepared::Deferred(parse(lease.as_deref().unwrap())?));
    }
    let deadline = parse(&created)? + chrono::Duration::hours(24);
    let overdue = channel == "email" && parse(time)? >= deadline;
    if overdue && status == "queued" && first.is_none() {
        conn.execute(
            "UPDATE market_notification_deliveries SET status='failed' WHERE id=?1",
            params![id],
        )
        .map_err(db_error("expire rejected market email"))?;
        return Ok(Prepared::Done("failed".into()));
    }
    if status == "queued" && next.as_str() > time {
        return Ok(Prepared::Deferred(parse(&next)?));
    }
    // Telegram has no idempotency key. A crashed in-flight send cannot be
    // replayed safely: preserve an explicit uncertain result, not a duplicate.
    if channel == "telegram" && status == "claimed" && first.is_some() {
        conn.execute("UPDATE market_notification_deliveries SET status='uncertain',claim_token=NULL,claim_expires_at=NULL,last_error='Telegram acceptance uncertain after expired lease' WHERE id=?1",params![id]).map_err(db_error("record uncertain Telegram delivery"))?;
        return Ok(Prepared::Done("uncertain".into()));
    }
    if let Some(first) = first.as_deref() {
        let age = DateTime::parse_from_rfc3339(time)
            .ok()
            .zip(DateTime::parse_from_rfc3339(first).ok())
            .map(|(a, b)| a - b);
        let changed_account =
            saved.get("credentialFingerprint") != envelope.get("credentialFingerprint");
        if age.is_none_or(|age| age >= chrono::Duration::hours(23)) || changed_account || overdue {
            conn.execute("UPDATE market_notification_deliveries SET status='uncertain',claim_token=NULL,claim_expires_at=NULL,last_error='delivery acceptance uncertain; automatic resend suppressed' WHERE id=?1",params![id]).map_err(db_error("bound ambiguous notification retry"))?;
            return Ok(Prepared::Done("uncertain".into()));
        }
    }
    let password_email = channel == "email" && item.event_kind == "login_password_changed";
    if !ready && password_email && envelope["target"].is_string() {
        // Keep a verified recipient's security notice while mail is unconfigured.
        let later = (parse(time)? + chrono::Duration::minutes(10)).min(deadline);
        conn.execute(
            "UPDATE market_notification_deliveries SET status='queued',next_attempt_at=?2,
             last_error='notification channel is not configured' WHERE id=?1",
            params![id, later.to_rfc3339()],
        )
        .map_err(db_error("defer password notification"))?;
        return Ok(Prepared::Deferred(later));
    }
    if !ready {
        // Explicitly unconfigured email is feed-only, not a successful email.
        // Configuring mail later does not flood users with historical receipts.
        conn.execute("UPDATE market_notification_deliveries SET status='blocked_config',last_error='notification channel is not configured' WHERE id=?1",params![id]).map_err(db_error("record disabled notification channel"))?;
        return Ok(Prepared::Done("blocked_config".into()));
    }
    if purpose == "owner_alert"
        && let Some(at) = owner_alert::retry_at_tx(conn, item, channel, time)?
    {
        return Ok(Prepared::Deferred(at));
    }
    if let Some(reason) = super::safety::reason_tx(conn, item, &id, channel, purpose, limits, time)?
    {
        let status = super::safety::suppress_tx(
            conn,
            item,
            &id,
            purpose,
            first.as_deref(),
            reason,
            limits,
            time,
        )?;
        return Ok(Prepared::Done(status));
    }
    if (first.is_some() || status == "queued") && saved.get("target") != envelope.get("target") {
        conn.execute("UPDATE market_notification_deliveries SET status='suppressed',last_error='verified recipient changed' WHERE id=?1",params![id]).map_err(db_error("suppress old notification target"))?;
        return Ok(Prepared::Done("suppressed".into()));
    }
    // Only a definitive refusal leaves an error on a row that was never attempted.
    if channel == "email"
        && !password_email
        && status == "queued"
        && first.is_none()
        && refused
        && backlog_is_full_tx(conn, time)?
    {
        let later = parse(time)? + chrono::Duration::minutes(10);
        return Ok(Prepared::Deferred(later.min(deadline)));
    }
    if first.is_none() {
        // Only build a new email when freezing its first attempt. Retrying a
        // stored envelope must not depend on the current template.
        if channel == "email" {
            render_mail(&mut envelope);
        }
        conn.execute("UPDATE market_notification_deliveries SET envelope_json=?2,status='queued' WHERE id=?1 AND first_attempt_at IS NULL",params![id,envelope.to_string()]).map_err(db_error("freeze notification envelope"))?;
    }
    let token = Uuid::new_v4().to_string();
    let at = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("invalid notification claim time".into()))?;
    let expires = (at + chrono::Duration::seconds(CLAIM_SECS)).to_rfc3339();
    let changed=conn.execute("UPDATE market_notification_deliveries SET status='claimed',claim_token=?2,claim_expires_at=?3,attempts=attempts+1,first_attempt_at=COALESCE(first_attempt_at,?4)
        WHERE id=?1 AND next_attempt_at<=?4 AND (status IN ('queued','blocked_config') OR (status='claimed' AND claim_expires_at<=?4))",
        params![id,token,expires,time]).map_err(db_error("claim channel notification"))?;
    if changed != 1 {
        return Err(AppError::ServiceUnavailable(
            "channel notification deferred".into(),
        ));
    }
    // Capture the binding for this attempt, including retries of frozen envelopes.
    let telegram_binding = if channel == "telegram" {
        conn.query_row(
            "SELECT user_id, provider_identity, revision FROM user_notification_channels
             WHERE user_id=?1 AND channel='telegram' AND state='ready' AND target=?2",
            params![item.recipient_user_id, envelope["target"].as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(db_error("read Telegram delivery binding"))?
    } else {
        None
    };
    Ok(Prepared::Send(Attempt {
        telegram_binding,
        id,
        token,
        envelope: if first.is_some() { saved } else { envelope },
        key,
        attempts: attempts + 1,
        first_attempt: first.is_none(),
        deadline,
    }))
}

pub(super) fn finish_attempt_tx(
    conn: &Connection,
    a: &Attempt,
    result: &Result<String, DeliveryFailure>,
    time: &str,
) -> Result<bool, AppError> {
    let (status, provider, error, next) = match result {
        Ok(provider) => ("sent", Some(provider.as_str()), None, time.to_string()),
        Err(e) => {
            let at = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid delivery finish time".into()))?
                .with_timezone(&Utc);
            let (status, next) = if e.platform_rejected {
                let earliest = at + chrono::Duration::minutes(10);
                let next = e.retry_at.unwrap_or(earliest).max(earliest);
                let status = if at < a.deadline { "queued" } else { "failed" };
                // A fresh envelope can expire without another provider request.
                (
                    status,
                    if a.first_attempt {
                        next.min(a.deadline)
                    } else {
                        next
                    },
                )
            } else {
                let delay = 60_i64 * 2_i64.pow(a.attempts.clamp(0, 8) as u32);
                let next = e
                    .retry_at
                    .unwrap_or(at + chrono::Duration::seconds(delay.min(21600)))
                    .max(at + chrono::Duration::seconds(1));
                let status = if e.failure_code.as_deref() == Some("telegram_acceptance_uncertain") {
                    "uncertain"
                } else if e.retryable && a.attempts < MAX_ATTEMPTS {
                    "queued"
                } else {
                    "failed"
                };
                (status, next)
            };
            (
                status,
                None,
                // Provider diagnostics can echo the request, including a public
                // chat preview. Keep the retry decision without the response body.
                Some(if a.envelope.get("chatReplies").is_some() {
                    "chat reply delivery failed".into()
                } else {
                    crate::notifications::sanitize_delivery_error(&e.message)
                }),
                next.to_rfc3339(),
            )
        }
    };
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin channel result"))?;
    let rejected = result.as_ref().is_err_and(|e| e.platform_rejected);
    let changed = if rejected && a.first_attempt {
        // 0086 forbids updating first_attempt_at once set. Only the owner of a
        // definitively rejected first send can restore the unattempted row.
        // The next envelope may differ, and Resend refuses a used key with a new
        // body. Nothing was accepted under the old key, so a new one is safe.
        tx.execute(
            "INSERT OR REPLACE INTO market_notification_deliveries
             (id,event_id,recipient_user_id,channel,purpose,semantic_key,status,envelope_json,
              template_version,idempotency_key,attempts,first_attempt_at,next_attempt_at,created_at,last_error)
             SELECT id,event_id,recipient_user_id,channel,purpose,semantic_key,?3,envelope_json,
                    template_version,?6,attempts-1,NULL,?4,created_at,?5
             FROM market_notification_deliveries
             WHERE id=?1 AND claim_token=?2 AND status='claimed' AND channel='email'
               AND attempts=1 AND provider_message_id IS NULL AND sent_at IS NULL",
            params![
                a.id,
                a.token,
                status,
                next,
                error,
                format!("market-delivery-{}", Uuid::new_v4())
            ],
        )
    } else {
        tx.execute("UPDATE market_notification_deliveries SET status=?3,provider_message_id=?4,last_error=?5,next_attempt_at=?6,sent_at=CASE WHEN ?3='sent' THEN ?7 ELSE sent_at END,claim_token=NULL,claim_expires_at=NULL,attempts=attempts-?8
            WHERE id=?1 AND claim_token=?2 AND status='claimed'",params![a.id,a.token,status,provider,error,next,time,rejected])
    }.map_err(db_error("finish channel notification"))?;
    if changed == 1 && status == "sent" {
        super::tracking::accepted_tx(&tx, &a.id, time)?;
    } else if changed == 1
        && let Err(error) = result
        && error.failure_code.as_deref() == Some(TelegramFailureCode::ChatUnreachable.as_str())
        && let Some((user_id, bot_id, revision)) = &a.telegram_binding
        && let Some(chat) = a.envelope["target"].as_str()
    {
        crate::telegram::bind::invalidate_telegram_binding_tx(
            &tx,
            user_id,
            chat,
            bot_id.as_deref(),
            *revision,
            time,
        )?;
    }
    tx.commit().map_err(db_error("commit channel result"))?;
    Ok(changed == 1)
}

fn merge_retry(current: &mut Option<DeliveryFailure>, next: DeliveryFailure) {
    if current
        .as_ref()
        .is_none_or(|prior| next.retry_at < prior.retry_at)
    {
        *current = Some(next);
    }
}

pub(super) fn skip_obsolete_tx(
    conn: &Connection,
    item: &Claimed,
    time: &str,
    live: bool,
) -> Result<Option<&'static str>, DeliveryFailure> {
    let retry = |e: AppError| failure(&e.to_string(), true, None);
    if live && notice_current_tx(conn, item, time).map_err(retry)? {
        return Ok(None);
    }
    if let Some(lease) = policy::suppress_obsolete_deliveries_tx(conn, item, time).map_err(retry)? {
        return Err(failure(
            "obsolete notification awaits an in-flight delivery result",
            true,
            Some(lease),
        ));
    }
    Ok(Some("superseded"))
}

pub(super) fn telegram_failure(error: crate::telegram::TelegramFailure) -> DeliveryFailure {
    let uncertain = error.http_status.is_none()
        && !matches!(
            error.code,
            TelegramFailureCode::Configuration
                | TelegramFailureCode::DnsResolutionFailed
                | TelegramFailureCode::ApiEndpointUnreachable
                | TelegramFailureCode::TlsHandshakeFailed
                | TelegramFailureCode::ChatUnreachable
        );
    let mut result = crate::notifications::telegram_delivery_failure(error);
    if uncertain {
        result.retryable = false;
        result.failure_code = Some("telegram_acceptance_uncertain".into());
    }
    result
}

fn refresh_expiry_tx(conn: &Connection, content: &mut Claimed) -> Result<bool, AppError> {
    let Some(live) = crate::token_market::admission::expiry::current_tx(
        conn,
        &content.recipient_user_id,
        &content.payload,
        Utc::now().timestamp_millis(),
    )?
    else {
        return Ok(false);
    };
    for key in ["pending", "share", "today"] {
        content.payload[key] = live[key].clone();
    }
    Ok(true)
}

pub(super) fn refresh_exits_tx(
    c: &Connection,
    content: &mut Claimed,
    envelope: &mut Value,
) -> Result<bool, AppError> {
    let Some(items) = content.payload["items"].as_array() else {
        return Ok(false);
    };
    let mut live = policy::current_exits_tx(c, &content.recipient_user_id, items)?;
    if live.is_empty() {
        return Ok(false);
    }
    envelope["exitIds"] = live.iter().map(|p| p["subscriptionId"].clone()).collect();
    if live.len() == 1 {
        let mut one = live.remove(0);
        one["notificationTime"] = content.payload["notificationTime"].take();
        content.payload = one;
    } else {
        content.payload["items"] = Value::Array(live);
    }
    Ok(true)
}

pub(super) fn telegram_content(content: &Claimed, dashboard: &str, envelope: &mut Value) {
    envelope["text"] = super::render(content, dashboard).1.into();
    let action = super::daily_action(content).or_else(|| {
        if matches!(
            content.event_kind.as_str(),
            "share_daily_ended" | "share_daily_exit_available" | "token_restricted"
        ) && content.payload["items"].is_array()
        {
            updates::action(&content.event_kind, &content.payload)
        } else {
            None
        }
    });
    if let Some(action) = action
        && let Some(url) = email::destination(content, dashboard)
    {
        envelope["button"] = action.into();
        envelope["url"] = url.into();
    }
}

pub(super) async fn deliver(
    state: &ServerState,
    http: &reqwest::Client,
    item: &Claimed,
) -> Result<String, DeliveryFailure> {
    let Some(purpose) = purpose(item) else {
        return Ok("suppressed".into());
    };
    let (recipient, base) = {
        let live = policy::supply_live(state, item)
            .await
            .map_err(|e| failure(&e.to_string(), true, None))?;
        let conn = state.store.conn.lock().await;
        let time = crate::market_wallet::now();
        if let Some(status) = skip_obsolete_tx(&conn, item, &time, live)? {
            return Ok(status.into());
        }
        // Another batch (e.g. one already read in the bell) may have sent
        // after this one was queued. Never count our own sibling's receipt.
        if item.event_kind == "token_restricted"
            && let Some(after) = grouped::hold_until(&conn, &item.recipient_user_id, &item.id)
                .map_err(|e| failure(&e.to_string(), true, None))?
            && after > Utc::now()
        {
            return Err(failure(
                "waiting for previous order notice",
                true,
                Some(after),
            ));
        }
        let recipient =
            recipient_tx(&conn, item).map_err(|e| failure(&e.to_string(), true, None))?;
        let mut content = item.clone();
        if purpose == "voucher_payment_reminder" {
            let left =
                crate::market_vouchers::payment_minutes_left(text_field(item, "dueAt"), &time)
                    .map_err(|e| failure(&e.to_string(), false, None))?;
            content.payload["minutes"] = json!(left);
        }
        if purpose == "service_status_summary" {
            let (total, paused, active) = super::safety::digest_counts_tx(&conn, item)
                .map_err(|e| failure(&e.to_string(), true, None))?;
            if total == 0 {
                return Ok("superseded".into());
            }
            content.payload["relatedCount"] = json!(total);
            content.payload["pausedCount"] = json!(paused);
            content.payload["activeCount"] = json!(active);
            content.payload["statusAsOf"] = json!(time);
        } else if (super::safety::is_service(purpose) && !item.payload["leaseId"].is_string())
            || purpose == "service_dispute_decision"
        {
            super::email::enrich_service_tx(&conn, &mut content)
                .map_err(|e| failure(&e.to_string(), true, None))?;
        }
        if matches!(purpose, "funding_summary" | "service_recovery_summary")
            && !item.payload["leaseId"].is_string()
        {
            let count =
                super::policy::related_count_tx(&conn, item, purpose, &crate::market_wallet::now())
                    .map_err(|e| failure(&e.to_string(), true, None))?;
            if count == 0 {
                return Ok("superseded".into());
            }
            content.payload["relatedCount"] = json!(count);
            // A grouped reminder can cover unrelated rentals. Only a single
            // current contract can be named or given a specific deadline.
            if count > 1
                && let Some(p) = content.payload.as_object_mut()
            {
                p.remove("contractId");
                p.remove("rentalKind");
                p.remove("rentalId");
                p.remove("serviceName");
                p.remove("runwaySeconds");
                p.remove("amountMinor");
                p.remove("renewsAt");
            }
        }
        (recipient, content)
    };
    if recipient.opted_out {
        return Ok("suppressed".into());
    }
    if item.event_kind == "voucher_order_updated" && text_field(item, "role") == "handler" {
        let dynamic = state.dynamic.read().await;
        if recipient
            .email
            .as_ref()
            .is_none_or(|email| !dynamic.is_admin(email))
        {
            return Ok("superseded".into());
        }
    }
    let scheme = if state.config.use_localhost {
        "http"
    } else {
        "https"
    };
    let dashboard = format!(
        "{scheme}://{}",
        state.config.tunnel_domain.trim_end_matches('/')
    );
    // Both channels reuse a semantic task; only failed channels are retried.
    let sender = configured_sender(&state.config);
    let email_ready = recipient.email.is_some() && sender.is_some();
    let fingerprint = |key: &str| hex::encode(Sha256::digest(key.as_bytes()));
    let email = json!({"target":recipient.email,"from":sender,"replyTo":state.config.resend_reply_to,"credentialFingerprint":state.config.resend_api_key.as_deref().map(fingerprint)});
    let mut channels = vec![(
        "email",
        email,
        email_ready,
        state.config.resend_api_key.clone(),
    )];
    if let Some(chat) = recipient.telegram_chat.as_deref() {
        let token = state
            .dynamic
            .read()
            .await
            .telegram_bot
            .token()
            .map(str::to_string);
        channels.push((
            "telegram",
            json!({"target":chat,"credentialFingerprint":token.as_deref().map(fingerprint)}),
            token.is_some(),
            token,
        ));
    }
    let mut outcomes = Vec::new();
    let mut retry: Option<DeliveryFailure> = None;
    for (channel, mut envelope, ready, credential) in channels {
        let mut content = base.clone();
        let prepared = {
            let live = policy::supply_live(state, item).await;
            let online = if purpose == "account_quota" {
                Some(state.proxy.active_subdomains().await)
            } else if purpose == "share_listing_expiring" {
                Some(state.proxy.active_client_installation_ids().await)
            } else {
                None
            };
            let owner_alerts = if purpose == "owner_alert" {
                Some(owner_alert::live(state, item, &recipient, Utc::now().timestamp()).await)
            } else {
                None
            };
            let conn = state.store.conn.lock().await;
            let time = crate::market_wallet::now();
            // Recheck each channel immediately before claiming: Telegram/config
            // lookups and a sibling network attempt may have outlived the state.
            let mut chat = None;
            // Reuse the same read-only inputs across checks within this channel only.
            let snapshot = matches!(
                purpose,
                "token_balance_notice"
                    | "token_key_notice"
                    | "share_daily_quota_notice"
                    | "share_daily_ended"
                    | "market_access"
            )
            .then(|| conn.page());
            let checks = snapshot.as_ref().unwrap_or(&conn);
            let current = live.and_then(|ok| {
                if purpose == "chat_reply" {
                    let Some(reply) = chat_reply::current_tx(&conn, item, &time)? else {
                        return Ok(false);
                    };
                    if recipient_tx(&conn, item)? != recipient {
                        return Ok(false);
                    }
                    reply.identify(&mut envelope);
                    content.payload["count"] = json!(reply.count);
                    chat = Some(reply);
                    return Ok(true);
                }
                if let Some(alerts) = owner_alerts {
                    return owner_alert::refresh_tx(
                        &conn,
                        item,
                        &recipient,
                        &alerts?,
                        &mut content,
                        &time,
                    );
                }
                if matches!(
                    purpose,
                    "share_account_failed"
                        | "client_console_down"
                        | "share_access"
                        | "account_quota"
                ) {
                    let (field, live) = if purpose == "share_access" {
                        (
                            "accessShares",
                            share_access::current_tx(&conn, item, &time)?,
                        )
                    } else if purpose == "client_console_down" {
                        (
                            "consoleClients",
                            client_console::current_tx(
                                &conn,
                                item,
                                &time,
                                client_console::excluded_owner(&state.config),
                            )?,
                        )
                    } else if purpose == "account_quota" {
                        (
                            "accountShares",
                            account_quota::current_tx(&conn, item, &time, online.as_deref())?,
                        )
                    } else {
                        (
                            "accountShares",
                            share_account::current_tx(&conn, item, &time)?,
                        )
                    };
                    let Some(live) = live else {
                        return Ok(false);
                    };
                    if recipient_tx(&conn, item)? != recipient {
                        return Ok(false);
                    }
                    if purpose == "share_access" {
                        envelope[field] = share_access::share_ids(&live["shares"]);
                        content.payload["shares"] = live["shares"].clone();
                    } else {
                        envelope[field] = if purpose == "account_quota" {
                            share_access::share_ids(&live["shares"])
                        } else {
                            live.clone()
                        };
                        content.payload = live;
                    }
                    return Ok(true);
                }
                if item.event_kind == "token_source_expiring" {
                    return refresh_expiry_tx(&conn, &mut content);
                }
                if matches!(
                    purpose,
                    "share_daily_listing_idle"
                        | "share_daily_ending"
                        | "share_listing_expiring"
                        | "share_daily_order_failed"
                        | "share_daily_order_waiting"
                ) {
                    let id = if purpose == "share_daily_listing_idle" {
                        "offerId"
                    } else {
                        "shareId"
                    };
                    let Some(live) = policy::current_listings_tx(
                        &conn,
                        item,
                        Utc::now().timestamp_millis(),
                        online.as_deref().map(|ids| (&state.config, ids)),
                    )?
                    else {
                        return Ok(false);
                    };
                    envelope["listingIds"] = live["items"]
                        .as_array()
                        .map_or(std::slice::from_ref(&live), Vec::as_slice)
                        .iter()
                        .map(|p| {
                            if purpose == "share_listing_expiring" {
                                // Counts can change without changing the first Share.
                                p.clone()
                            } else {
                                p[id].clone()
                            }
                        })
                        .collect();
                    content.payload = live;
                    return Ok(true);
                }
                if item.event_kind == "share_daily_exit_available"
                    && item.payload["items"].is_array()
                {
                    return refresh_exits_tx(&conn, &mut content, &mut envelope);
                }
                if purpose == "share_daily_outage_notice"
                    && let Some(items) = item.payload["items"].as_array()
                {
                    let live = crate::share_daily::outage_notices::current_items_tx(
                        &conn,
                        &item.recipient_user_id,
                        &item.event_kind,
                        items,
                    )?;
                    if live.is_empty() {
                        return Ok(false);
                    }
                    let field = if item.payload["role"] == "buyer" {
                        "subscriptionId"
                    } else {
                        "shareId"
                    };
                    envelope["outageIds"] = live.iter().map(|p| p[field].clone()).collect();
                    content.payload = match live.as_slice() {
                        [one] => one.clone(),
                        _ => json!({"role":item.payload["role"],"items":live}),
                    };
                    return Ok(true);
                }
                Ok(ok && super::notice_current_tx(checks, item, &time)?)
            });
            match current {
                Err(e) => Err(e),
                Ok(false) => super::policy::suppress_obsolete_deliveries_tx(&conn, item, &time)
                    .map(|lease| {
                        lease
                            .map(Prepared::Deferred)
                            .unwrap_or_else(|| Prepared::Done("superseded".into()))
                    }),
                Ok(true) => {
                    if let Some(at) = chat.as_ref().and_then(|reply| reply.defer) {
                        return Err(failure(
                            "chat reply waiting for previous delivery",
                            true,
                            Some(at),
                        ));
                    }
                    super::recheck_advice(
                        checks,
                        &item.recipient_user_id,
                        &item.event_kind,
                        &mut content.payload,
                        chrono::Utc::now().timestamp_millis(),
                    );
                    let mut chat_mail = None;
                    if let Some(reply) = chat {
                        // The preview belongs to the outgoing envelope only. Neither
                        // the bell payload nor the semantic key receives message text.
                        let compose = market_copy::chat_notice(&content, &dashboard)
                            .ok_or_else(|| failure("invalid chat reply notice", false, None))?;
                        if channel == "email" {
                            chat_mail = Some((compose, reply.preview));
                        } else {
                            let notice = compose(&reply.preview);
                            envelope["text"] = notice.text(false).into();
                            envelope["button"] = notice.cta.into();
                            envelope["url"] = json!(notice.url);
                        }
                    } else if channel == "telegram"
                        && matches!(
                            purpose,
                            "share_account_failed"
                                | "client_console_down"
                                | "share_access"
                                | "account_quota"
                        )
                    {
                        let notice = market_copy::notice(&content, &dashboard)
                            .ok_or_else(|| failure("invalid owner notice", false, None))?;
                        envelope["text"] = notice.text(false).into();
                        envelope["button"] = notice.cta.into();
                        envelope["url"] = json!(notice.url);
                    } else if channel == "telegram" {
                        telegram_content(&content, &dashboard, &mut envelope);
                    }
                    prepare_with_limits_tx(
                        &conn,
                        item,
                        channel,
                        purpose,
                        envelope,
                        ready,
                        &time,
                        &state.config.service_notice_limits,
                        |envelope| {
                            let (subject, html, text) = match chat_mail {
                                Some((compose, preview)) => {
                                    super::email::chat_email(compose(&preview))
                                }
                                None => super::render_email(&content, &dashboard),
                            };
                            envelope["subject"] = subject.into();
                            envelope["html"] = html.into();
                            envelope["text"] = text.into();
                        },
                    )
                }
            }
        };
        let prepared = match prepared {
            Ok(v) => v,
            Err(e) => {
                merge_retry(&mut retry, failure(&e.to_string(), true, None));
                continue;
            }
        };
        let a = match prepared {
            Prepared::Done(status)
                if matches!(
                    purpose,
                    "client_console_down" | "share_access" | "account_quota" | "chat_reply"
                ) && status == "superseded" =>
            {
                // finish_tx preserves a sibling's successful receipt.
                return Ok(status);
            }
            Prepared::Done(status) => {
                outcomes.push(format!("{channel}:{status}"));
                continue;
            }
            Prepared::Deferred(at) => {
                merge_retry(
                    &mut retry,
                    failure("channel delivery deferred", true, Some(at)),
                );
                continue;
            }
            Prepared::Send(a) => a,
        };
        let value = |key: &str| a.envelope.get(key).and_then(Value::as_str).unwrap_or("");
        let result = if channel == "email" {
            crate::notifications::send_resend_frozen_email_to(
                http,
                credential.as_deref().unwrap_or(""),
                FrozenEmailEnvelope {
                    from: value("from"),
                    recipient: value("target"),
                    subject: value("subject"),
                    html: value("html"),
                    text: value("text"),
                    reply_to: a.envelope.get("replyTo").and_then(Value::as_str),
                    idempotency_key: &a.key,
                },
                &state.store.platform_email,
            )
            .await
        } else {
            crate::telegram::send_message_with_button(
                http,
                credential.as_deref().unwrap_or(""),
                value("target"),
                None,
                value("text"),
                crate::telegram::TelegramParseMode::Plain,
                a.envelope["button"]
                    .as_str()
                    .zip(a.envelope["url"].as_str()),
            )
            .await
            .map(|sent| {
                sent.provider_message_id
                    .unwrap_or_else(|| "telegram-accepted".into())
            })
            .map_err(telegram_failure)
        };
        let finished = {
            let conn = state.store.conn.lock().await;
            finish_attempt_tx(&conn, &a, &result, &crate::market_wallet::now())
        };
        if !finished.unwrap_or(false) {
            retry = Some(failure("notification claim ownership changed", true, None));
            continue;
        }
        match result {
            Ok(_) => outcomes.push(format!("{channel}:sent")),
            Err(e) => {
                tracing::warn!(
                    channel,
                    retryable = e.retryable,
                    "market channel notification failed"
                );
                let next = {
                    let conn = state.store.conn.lock().await;
                    conn.query_row("SELECT next_attempt_at FROM market_notification_deliveries WHERE id=?1 AND status='queued'",params![a.id],|r|r.get::<_,String>(0))
                        .optional().map_err(|e| failure(&e.to_string(), true, None))?
                };
                if let Some(next) = next {
                    let next = DateTime::parse_from_rfc3339(&next)
                        .ok()
                        .map(|at| at.with_timezone(&Utc));
                    merge_retry(
                        &mut retry,
                        failure("notification channel retry scheduled", true, next),
                    );
                } else {
                    let status =
                        if e.failure_code.as_deref() == Some("telegram_acceptance_uncertain") {
                            "uncertain"
                        } else {
                            "failed"
                        };
                    outcomes.push(format!("{channel}:{status}"));
                }
            }
        }
    }
    if let Some(error) = retry {
        Err(error)
    } else {
        Ok(outcomes.join(","))
    }
}
