//! Wallet and marketplace notifications.
//!
//! * Buyer/Provider notices go through `market_notification_outbox`, written in
//!   the same transaction as the money event. A worker delivers them by email
//!   and, when the user has a ready Telegram binding, by Telegram. The same
//!   rows back an in-app feed.
//! * Owner alerts reuse `operator_alert_signal_outbox`, which the alerting
//!   service already delivers to the configured admin Telegram/Bark channels.
//!
//! Payloads never contain secrets, full payout addresses or checkout tokens.

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use crate::ServerState;
use crate::db::{Connection, OptionalExtension, TransactionBehavior, params};
use crate::error::AppError;

const CLAIM_SECS: i64 = 120;
const MAX_ATTEMPTS: i64 = 8;
const BATCH: i64 = 25;
pub(crate) const RESEND_WEBHOOK_PATH: &str = "/v1/webhooks/resend";

pub(crate) fn allow_resend_webhook_ip(ip: std::net::IpAddr) -> bool {
    tracking::allow_webhook_ip(ip)
}

mod account_quota;
pub(crate) mod chat_reply;
mod client;
mod client_console;
mod delivery;
#[cfg(test)]
mod delivery_tests;
mod diagnostics;
mod email;
mod email_check;
mod grouped;
pub(crate) use grouped::strip_group_keys;
mod market_copy;
pub(crate) mod owner_alert;
mod policy;
mod renewal;
mod safety;
#[cfg(test)]
mod safety_tests;
mod seller;
mod share_access;
pub(crate) use share_access::{count_tx as free_user_count_tx, safe_id as safe_share_id};
mod share_account;
mod topup;
mod tracking;
pub(crate) mod updates;
use policy::notice_current_tx;
pub(crate) use tracking::email_issue_tx;

fn db_error(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

/// Every notification kind with its audience default and whether a user may
/// opt out. Security and contract-state notices are mandatory.
pub(crate) struct NotificationKind {
    pub kind: &'static str,
    pub mandatory: bool,
    pub subject_en: &'static str,
    pub subject_zh: &'static str,
}

const fn receipt(kind: crate::notification_kinds::NoticeKind) -> NotificationKind {
    NotificationKind {
        kind: kind.kind,
        mandatory: true,
        subject_en: kind.copy.title_en,
        subject_zh: kind.copy.title_zh,
    }
}

const IN_APP_ONLY: &[&str] = &[
    "client_console_back",
    "share_account_ok",
    "share_daily_started",
    "share_daily_sold",
    "topup_closed_unpaid",
    "earnings_converted",
];

pub(crate) const KINDS: &[NotificationKind] = &[
    NotificationKind {
        kind: "owner_alert",
        mandatory: true,
        subject_en: "Operator alerts",
        subject_zh: "运维告警",
    },
    NotificationKind {
        kind: "email_check",
        mandatory: true,
        subject_en: "Test email",
        subject_zh: "测试邮件",
    },
    NotificationKind {
        kind: "token_claim",
        mandatory: true,
        subject_en: "Token order claim",
        subject_zh: "Token 订单申诉",
    },
    NotificationKind {
        kind: "token_restricted",
        mandatory: true,
        subject_en: "Token Market earnings on hold",
        subject_zh: "Token 市场订单收益已冻结",
    },
    NotificationKind {
        kind: "token_released",
        mandatory: true,
        subject_en: "Token Market earnings hold released",
        subject_zh: "Token 市场订单收益已解冻",
    },
    NotificationKind {
        kind: "token_dismissed",
        mandatory: true,
        subject_en: "Token Market claim dismissed",
        subject_zh: "Token 市场申诉已驳回",
    },
    NotificationKind {
        kind: "token_refunded",
        mandatory: true,
        subject_en: "Token Market order refunded",
        subject_zh: "Token 市场订单已退款",
    },
    NotificationKind {
        kind: "token_matured",
        mandatory: true,
        subject_en: "Token Market claim closed at payout without a ruling",
        subject_zh: "Token 市场订单到期已到账，申诉未经裁决结案",
    },
    NotificationKind {
        kind: "token_unlist_failed",
        mandatory: true,
        subject_en: "New orders stopped, authorization removal needs attention",
        subject_zh: "Token 市场已停止接单，授权移除需处理",
    },
    NotificationKind {
        kind: "chat_reply",
        mandatory: false,
        subject_en: "Chat replies",
        subject_zh: "聊天室回复",
    },
    NotificationKind {
        kind: "market_access_requested",
        mandatory: false,
        subject_en: "New market access request",
        subject_zh: "有新的租用申请",
    },
    NotificationKind {
        kind: "market_access_approved",
        mandatory: false,
        subject_en: "Market access approved",
        subject_zh: "租用申请已批准",
    },
    NotificationKind {
        kind: "market_access_rejected",
        mandatory: false,
        subject_en: "Market access rejected",
        subject_zh: "租用申请已拒绝",
    },
    NotificationKind {
        kind: "market_alert_matched",
        mandatory: false,
        subject_en: "Now available: what you were waiting for",
        subject_zh: "你等的商品有货了",
    },
    NotificationKind {
        kind: "share_daily_started",
        mandatory: false,
        subject_en: "Daily quota is active",
        subject_zh: "每日额度已生效",
    },
    NotificationKind {
        kind: "market_sold",
        mandatory: false,
        subject_en: "Sale notifications",
        subject_zh: "卖出通知",
    },
    NotificationKind {
        kind: "seller_income_week",
        mandatory: false,
        subject_en: "Weekly income summary",
        subject_zh: "每周收入汇总",
    },
    NotificationKind {
        kind: "market_maintenance",
        mandatory: false,
        subject_en: "Planned maintenance",
        subject_zh: "计划维护",
    },
    NotificationKind {
        kind: "share_daily_changed",
        mandatory: true,
        subject_en: "Your Share service changed",
        subject_zh: "Share 服务内容有变化",
    },
    NotificationKind {
        kind: "share_daily_listing_idle",
        mandatory: false,
        subject_en: "Share listings without a buyer",
        subject_zh: "还没有人买的 Share 挂售",
    },
    NotificationKind {
        kind: "share_daily_ending",
        mandatory: false,
        subject_en: "Account or Share ending soon",
        subject_zh: "账号或 Share 快到期",
    },
    NotificationKind {
        kind: "share_listing_expiring",
        mandatory: true,
        subject_en: "Listings at risk while your Client is offline",
        subject_zh: "Client 离线，挂售快下架",
    },
    NotificationKind {
        kind: "share_daily_order_waiting",
        mandatory: false,
        subject_en: "Orders are waiting for your Share",
        subject_zh: "有订单在等你恢复",
    },
    NotificationKind {
        kind: "share_daily_order_failed",
        mandatory: false,
        subject_en: "An order could not be activated",
        subject_zh: "有一笔订单没开通",
    },
    NotificationKind {
        kind: "share_daily_sold",
        mandatory: false,
        subject_en: "Daily quota sold",
        subject_zh: "每日额度已售出",
    },
    NotificationKind {
        kind: "share_daily_failed",
        mandatory: false,
        subject_en: "Daily quota could not be activated",
        subject_zh: "每日额度未能开通，款项已退回",
    },
    NotificationKind {
        kind: "share_daily_renewal",
        mandatory: false,
        subject_en: "Daily quota renews in 3 days",
        subject_zh: "每日额度将在 3 天后续订",
    },
    NotificationKind {
        kind: "share_daily_renewal_short",
        mandatory: true,
        subject_en: "Insufficient balance for renewal within 24 hours",
        subject_zh: "24 小时内续订，余额不够",
    },
    NotificationKind {
        kind: "share_daily_paused",
        mandatory: false,
        subject_en: "Daily quota paused, renewal pending",
        subject_zh: "每日额度已暂停，等待续订",
    },
    NotificationKind {
        kind: "share_daily_ended",
        mandatory: false,
        subject_en: "Daily quota subscription ended",
        subject_zh: "每日额度订阅已结束",
    },
    NotificationKind {
        kind: "share_daily_declined",
        mandatory: false,
        subject_en: "Renewal decision changed by the seller",
        subject_zh: "卖家更改了续订安排",
    },
    NotificationKind {
        kind: "share_daily_exit_available",
        mandatory: false,
        subject_en: "You can leave this subscription with a refund",
        subject_zh: "当前订阅可提前退出并退款",
    },
    NotificationKind {
        kind: "share_daily_refunded",
        mandatory: false,
        subject_en: "Unavailable daily quota refunded",
        subject_zh: "不可用的每日额度已退款",
    },
    NotificationKind {
        kind: "share_daily_claim",
        mandatory: true,
        subject_en: "Daily quota claim updated",
        subject_zh: "每日额度申诉有更新",
    },
    NotificationKind {
        kind: "client_console_down",
        mandatory: false,
        subject_en: "Client console unreachable",
        subject_zh: "Client 控制台打不开",
    },
    NotificationKind {
        kind: "client_console_back",
        mandatory: false,
        subject_en: "Client console is back",
        subject_zh: "Client 控制台已恢复",
    },
    NotificationKind {
        kind: "share_account_failed",
        mandatory: false,
        subject_en: "Upstream account sign-in expired",
        subject_zh: "上游账号登录失效",
    },
    NotificationKind {
        kind: "share_account_ok",
        mandatory: false,
        subject_en: "Upstream account works again",
        subject_zh: "上游账号已恢复",
    },
    NotificationKind {
        kind: "share_daily_down",
        mandatory: false,
        subject_en: "Share subscription interrupted",
        subject_zh: "Share 订阅停服",
    },
    NotificationKind {
        kind: "share_daily_back",
        mandatory: false,
        subject_en: "Share subscription restored",
        subject_zh: "Share 订阅已恢复",
    },
    NotificationKind {
        kind: "share_daily_quota_low",
        mandatory: false,
        subject_en: "Daily quota is running low",
        subject_zh: "每日额度快用完",
    },
    NotificationKind {
        kind: "share_daily_quota_used",
        mandatory: false,
        subject_en: "Daily quota is used up",
        subject_zh: "今日额度已用完",
    },
    NotificationKind {
        kind: "share_daily_self_use",
        mandatory: false,
        subject_en: "Today's own use of a rented Share is nearly used up",
        subject_zh: "整租 Share 今日自查额度快用完",
    },
    NotificationKind {
        kind: "share_daily_private_use",
        mandatory: true,
        subject_en: "Own use of a rented Share was recorded",
        subject_zh: "整租 Share 被记录私用",
    },
    NotificationKind {
        kind: "share_pool_reached",
        mandatory: false,
        subject_en: "Group buying target met",
        subject_zh: "拼团已成团",
    },
    NotificationKind {
        kind: "share_pool_bound",
        mandatory: false,
        subject_en: "Your group buy is online",
        subject_zh: "拼团已上线",
    },
    NotificationKind {
        kind: "share_pool_failed",
        mandatory: false,
        subject_en: "Group buy ended, money released",
        subject_zh: "拼团未成功，冻结的钱已退回",
    },
    NotificationKind {
        kind: "voucher_order_updated",
        mandatory: true,
        subject_en: "Voucher order updated",
        subject_zh: "卡密订单已更新",
    },
    NotificationKind {
        kind: "voucher_card_redeemed",
        mandatory: true,
        subject_en: "Voucher redeemed by another account",
        subject_zh: "卡密已被他人兑换",
    },
    NotificationKind {
        kind: "voucher_seller_changed",
        mandatory: true,
        subject_en: "Voucher selling status updated",
        subject_zh: "卡密出售状态已更新",
    },
    NotificationKind {
        kind: "wallet_transfer_return_requested",
        mandatory: true,
        subject_en: "Balance return requested",
        subject_zh: "余额退回申请待确认",
    },
    NotificationKind {
        kind: "wallet_transfer_return_resolved",
        mandatory: true,
        subject_en: "Balance return resolved",
        subject_zh: "余额退回申请已处理",
    },
    NotificationKind {
        kind: "wallet_passkey_registered",
        mandatory: true,
        subject_en: "Wallet Passkey registered",
        subject_zh: "钱包 Passkey 已登记",
    },
    NotificationKind {
        kind: "wallet_passkey_recovery",
        mandatory: true,
        subject_en: "Wallet security recovery",
        subject_zh: "钱包安全凭据已恢复",
    },
    NotificationKind {
        kind: "share_termination_updated",
        mandatory: true,
        subject_en: "Share rental termination updated",
        subject_zh: "Share 退租进度更新",
    },
    NotificationKind {
        kind: "client_lease_down",
        mandatory: false,
        subject_en: "Your rented Client is offline",
        subject_zh: "租用的 Client 已断线",
    },
    NotificationKind {
        kind: "client_lease_back",
        mandatory: false,
        subject_en: "Your rented Client is back online",
        subject_zh: "租用的 Client 已恢复",
    },
    NotificationKind {
        kind: "client_lease_exit_free",
        mandatory: false,
        subject_en: "You can end your Client rental without compensation",
        subject_zh: "Client 租约可免补偿退租",
    },
    NotificationKind {
        kind: "client_lease_changed",
        mandatory: false,
        subject_en: "Client rental changes that allow a free exit",
        subject_zh: "Client 租约变化，可免费退租",
    },
    NotificationKind {
        kind: "client_price_increase",
        mandatory: true,
        subject_en: "Your Client rent is going up",
        subject_zh: "你租的 Client 要涨价了",
    },
    NotificationKind {
        kind: "client_price_changed",
        mandatory: false,
        subject_en: "Your Client rent has changed",
        subject_zh: "你租的 Client 租金有调整",
    },
    NotificationKind {
        kind: "client_lease_expiring",
        mandatory: true,
        subject_en: "Your Client rental is ending",
        subject_zh: "租用的 Client 即将到期",
    },
    NotificationKind {
        kind: "client_ai_unreachable",
        mandatory: false,
        subject_en: "Your rented Client cannot reach an AI service",
        subject_zh: "你租用的 Client 无法访问模型服务",
    },
    NotificationKind {
        kind: "client_termination_claim",
        mandatory: true,
        subject_en: "Client termination compensation claim",
        subject_zh: "Client 退租补偿申诉",
    },
    NotificationKind {
        kind: "client_termination_settled",
        mandatory: true,
        subject_en: "Client rental termination settlement",
        subject_zh: "Client 退租结算",
    },
    NotificationKind {
        kind: "earnings_converted",
        mandatory: true,
        subject_en: "Earnings moved to your wallet",
        subject_zh: "收益已转入平台余额",
    },
    NotificationKind {
        kind: "commission_policy_changed",
        mandatory: true,
        subject_en: "Provider service fee updated",
        subject_zh: "Provider 平台服务费已更新",
    },
    NotificationKind {
        kind: "finance_hold",
        mandatory: true,
        subject_en: "Account review",
        subject_zh: "账户核对",
    },
    NotificationKind {
        kind: "wallet_transfer_sent",
        mandatory: true,
        subject_en: "Balance sent",
        subject_zh: "余额已转出",
    },
    NotificationKind {
        kind: "wallet_transfer_received",
        mandatory: true,
        subject_en: "Balance received",
        subject_zh: "余额已转入",
    },
    NotificationKind {
        kind: "wallet_transfer_pending",
        mandatory: true,
        subject_en: "Transfer scheduled",
        subject_zh: "转账已提交，等待到账",
    },
    NotificationKind {
        kind: "wallet_transfer_cancelled",
        mandatory: true,
        subject_en: "Transfer withdrawn",
        subject_zh: "转账已撤回",
    },
    receipt(crate::notification_kinds::TOPUP_RECEIVED),
    receipt(crate::notification_kinds::TOPUP_REFUNDED),
    receipt(crate::notification_kinds::TOPUP_DUPLICATE),
    NotificationKind {
        kind: "topup_credited",
        mandatory: true,
        subject_en: "Top-up credited",
        subject_zh: "充值已到账",
    },
    NotificationKind {
        kind: "topup_closed_unpaid",
        mandatory: false,
        subject_en: "Top-up closed without payment",
        subject_zh: "充值已关闭（未付款）",
    },
    receipt(crate::notification_kinds::TOPUP_REVIEW),
    receipt(crate::notification_kinds::TOPUP_NOT_FOUND),
    receipt(crate::notification_kinds::TOPUP_REVERSED),
    NotificationKind {
        kind: "wallet_low_runway",
        mandatory: false,
        subject_en: "Wallet balance is running low",
        subject_zh: "钱包余额即将不足",
    },
    NotificationKind {
        kind: "share_access_granted",
        mandatory: false,
        subject_en: "Share access granted",
        subject_zh: "Share 使用权限已开通",
    },
    NotificationKind {
        kind: "share_access_ended",
        mandatory: false,
        subject_en: "Share access ended",
        subject_zh: "Share 使用权限已结束",
    },
    NotificationKind {
        kind: "share_free_ended",
        mandatory: false,
        subject_en: "Free Share access ended",
        subject_zh: "Share 不再免费开放",
    },
    NotificationKind {
        kind: "share_free_listed",
        mandatory: false,
        subject_en: "A Share you used for free is now for rent",
        subject_zh: "免费用过的 Share 开始出租",
    },
    NotificationKind {
        kind: "share_quota_low",
        mandatory: false,
        subject_en: "Less than 20% of the Share allowance remains",
        subject_zh: "Share 本期剩余额度不足 20%",
    },
    NotificationKind {
        kind: "share_quota_exhausted",
        mandatory: false,
        subject_en: "Share allowance exhausted",
        subject_zh: "Share 本期额度已用尽",
    },
    NotificationKind {
        kind: "renewal_upcoming_shortfall",
        mandatory: false,
        subject_en: "Upcoming renewal needs funds",
        subject_zh: "即将续费但余额不足",
    },
    NotificationKind {
        kind: "contract_suspended",
        mandatory: true,
        subject_en: "Service suspended",
        subject_zh: "服务已暂停",
    },
    NotificationKind {
        kind: "service_status_summary",
        mandatory: true,
        subject_en: "Service status summary",
        subject_zh: "服务状态汇总",
    },
    NotificationKind {
        kind: "contract_resumed",
        mandatory: true,
        subject_en: "Service resumed",
        subject_zh: "服务已恢复",
    },
    NotificationKind {
        kind: "contract_terminating_soon",
        mandatory: true,
        subject_en: "Suspended service will end soon",
        subject_zh: "暂停的服务即将终止",
    },
    NotificationKind {
        kind: "contract_terminated",
        mandatory: true,
        subject_en: "Service ended",
        subject_zh: "服务已终止",
    },
    NotificationKind {
        kind: "dispute_resolved",
        mandatory: true,
        subject_en: "Service dispute resolved",
        subject_zh: "服务争议已处理",
    },
    NotificationKind {
        kind: "earnings_held",
        mandatory: true,
        subject_en: "Earnings placed on hold",
        subject_zh: "收入已冻结",
    },
    NotificationKind {
        kind: "earnings_released",
        mandatory: true,
        subject_en: "Earnings released",
        subject_zh: "收入已解冻",
    },
    NotificationKind {
        kind: "token_offer_changed",
        mandatory: false,
        subject_en: "Your Token Market listings changed",
        subject_zh: "Token 挂售价格或可售模型有变化",
    },
    NotificationKind {
        kind: "token_listing_stopped",
        mandatory: false,
        subject_en: "Your Share stopped taking Token Market orders",
        subject_zh: "你的 Share 已停止接单",
    },
    NotificationKind {
        kind: "token_listing_resumed",
        mandatory: false,
        subject_en: "Your Share is taking Token Market orders again",
        subject_zh: "你的 Share 已恢复接单",
    },
    NotificationKind {
        kind: "token_source_expiring",
        mandatory: false,
        subject_en: "Custom source verification expires soon",
        subject_zh: "自定义来源核验快到期了",
    },
    NotificationKind {
        kind: "token_source_verified",
        mandatory: false,
        subject_en: "Custom source verified",
        subject_zh: "自定义来源已核验",
    },
    NotificationKind {
        kind: "token_source_declined",
        mandatory: false,
        subject_en: "Custom source review declined",
        subject_zh: "自定义来源核验未通过",
    },
    NotificationKind {
        kind: "token_balance_low",
        mandatory: false,
        subject_en: "Token Market balance is running low",
        subject_zh: "Token 余额快用完",
    },
    NotificationKind {
        kind: "token_balance_out",
        mandatory: false,
        subject_en: "Token Market requests stopped: balance used up",
        subject_zh: "余额不足，Token 请求已停止",
    },
    NotificationKind {
        kind: "token_key_limit_low",
        mandatory: false,
        subject_en: "API key limit is almost reached",
        subject_zh: "API Key 额度快用完",
    },
    NotificationKind {
        kind: "token_key_limit_used",
        mandatory: false,
        subject_en: "API key limit is reached",
        subject_zh: "API Key 额度已用完",
    },
    NotificationKind {
        kind: "usage_high",
        mandatory: true,
        subject_en: "High reported usage",
        subject_zh: "上报用量偏高",
    },
    NotificationKind {
        kind: "secret_exposed",
        mandatory: true,
        subject_en: "A request sent a key to a seller",
        subject_zh: "请求中有密钥发给了卖家",
    },
    NotificationKind {
        kind: "login_password_changed",
        mandatory: true,
        subject_en: "Login password changed",
        subject_zh: "登录密码已修改",
    },
    NotificationKind {
        kind: "login_new_device",
        mandatory: true,
        subject_en: "New device signed in",
        subject_zh: "新设备登录",
    },
    NotificationKind {
        kind: "token_price_blocked",
        mandatory: false,
        subject_en: "Token Market price exceeds your cap",
        subject_zh: "Token 市场价格超过上限",
    },
    NotificationKind {
        kind: "token_price_up",
        mandatory: false,
        subject_en: "You paid a higher Token Market price",
        subject_zh: "Token 市场实付价格上涨",
    },
    NotificationKind {
        kind: "share_account_low",
        mandatory: false,
        subject_en: "Upstream account quota may run out before reset",
        subject_zh: "上游账号额度可能撑不到重置",
    },
    NotificationKind {
        kind: "share_account_used_up",
        mandatory: false,
        subject_en: "Upstream account quota used up",
        subject_zh: "上游账号额度已用完",
    },
];

pub(crate) fn kind(kind: &str) -> Option<&'static NotificationKind> {
    KINDS.iter().find(|entry| entry.kind == kind)
}

/// Queue a buyer or Provider notice. `dedupe_key` makes the call idempotent
/// across retries of the surrounding money operation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_user_notification_tx(
    conn: &Connection,
    audience: &str,
    recipient_user_id: &str,
    event_kind: &str,
    object_kind: &str,
    object_id: &str,
    dedupe_key: &str,
    payload: Value,
    time: &str,
) -> Result<(), AppError> {
    let Some(entry) = kind(event_kind) else {
        return Err(AppError::Internal(format!(
            "unknown market notification kind {event_kind}"
        )));
    };
    if !matches!(audience, "buyer" | "provider") || recipient_user_id.is_empty() {
        return Err(AppError::Internal(
            "invalid market notification recipient".into(),
        ));
    }
    // The outbox also feeds the bell. Skip opted-out seller notices here and
    // check preferences again at delivery in case they changed while queued.
    if matches!(
        event_kind,
        "market_sold"
            | "seller_income_week"
            | "share_daily_listing_idle"
            | "share_daily_ending"
            | "share_daily_order_failed"
            | "share_daily_order_waiting"
    ) && opted_out_tx(conn, recipient_user_id, event_kind)?
    {
        return Ok(());
    }
    let insert = |p: &Value, next: &str| {
        conn.execute(
            "INSERT OR IGNORE INTO market_notification_outbox
         (id, audience, recipient_user_id, event_kind, object_kind, object_id, dedupe_key,
          payload_json, mandatory, status, next_attempt_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'queued', ?11, ?10)",
            params![
                Uuid::new_v4().to_string(),
                audience,
                recipient_user_id,
                event_kind,
                object_kind,
                object_id,
                dedupe_key,
                p.to_string(),
                entry.mandatory,
                time,
                next
            ],
        )
        .map_err(db_error("enqueue market notification"))
    };
    if grouped::enqueue_tx(
        conn,
        recipient_user_id,
        audience,
        event_kind,
        dedupe_key,
        &payload,
        time,
        insert,
    ) {
        return Ok(());
    }
    let inserted = insert(&payload, time)?;
    // A fresh password event is unique. A skipped insert must roll it back.
    if event_kind == "login_password_changed" && inserted != 1 {
        return Err(AppError::Internal("password notice was not queued".into()));
    }
    Ok(())
}

struct OwnerSignal {
    severity: &'static str,
    title: &'static str,
}

/// Severity and wording come from the notification kind registry; an
/// unregistered market kind fails closed to a record-only (never paged)
/// signal, so a new producer must register its wording explicitly.
fn owner_signal(kind: &str) -> OwnerSignal {
    let registered = crate::notification_kinds::describe(&format!("market_{kind}"));
    OwnerSignal {
        severity: crate::notification_kinds::severity_for_level(
            registered
                .map(|entry| entry.level)
                .unwrap_or(crate::notification_kinds::NoticeLevel::Record),
        ),
        title: registered
            .map(|entry| entry.copy.title_en)
            .unwrap_or("Marketplace finance notice"),
    }
}

/// Raise (or, with `resolved`, clear) an Owner alert through the operator
/// alert outbox. The fingerprint groups repeats of the same condition.
#[allow(clippy::too_many_arguments)]
pub(crate) fn owner_signal_tx(
    conn: &Connection,
    kind: &str,
    entity_kind: &str,
    entity_id: &str,
    details: Value,
    time: &str,
    resolved: bool,
) -> Result<(), AppError> {
    let signal = owner_signal(kind);
    let occurred_at = DateTime::parse_from_rfc3339(time)
        .map(|value| value.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let fingerprint = format!("market:{kind}:{entity_kind}:{entity_id}");
    // Overlapping Pay history pages describe the same one-off event, even
    // when the owner already dismissed its incident.
    let source_event_id = if kind == "binance_possible_refund" {
        fingerprint.clone()
    } else {
        Uuid::new_v4().to_string()
    };
    let message = match details.get("summary").and_then(Value::as_str) {
        Some(summary) => summary.to_string(),
        None => format!("{} ({entity_kind} {entity_id})", signal.title),
    };
    crate::store::enqueue_operator_alert_signal_tx(
        conn,
        &source_event_id,
        &fingerprint,
        if resolved { "resolved" } else { "firing" },
        &format!("market_{kind}"),
        entity_kind,
        Some(entity_id),
        signal.severity,
        signal.title,
        &message,
        details,
        occurred_at,
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NotificationView {
    id: String,
    audience: String,
    event_kind: String,
    object_kind: String,
    object_id: String,
    payload: Value,
    mandatory: bool,
    read_at: Option<String>,
    created_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FeedQuery {
    cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FeedPage {
    items: Vec<NotificationView>,
    next_cursor: Option<String>,
    unread: i64,
}

fn feed_tx(conn: &Connection, user_id: &str, cursor: Option<&str>) -> Result<FeedPage, AppError> {
    let cursor_at = cursor
        .map(|id| {
            conn.query_row(
                "SELECT created_at FROM market_notification_outbox
                 WHERE id = ?1 AND recipient_user_id = ?2 AND event_kind NOT IN ('email_check','owner_alert')
                   AND (object_kind NOT IN ('share_access','account_quota') OR delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)",
                params![id, user_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error("read notification cursor"))?
            .ok_or_else(|| AppError::BadRequest("invalid notification cursor".into()))
        })
        .transpose()?;
    let mut statement = conn
        .prepare(
            "SELECT id, audience, event_kind, object_kind, object_id, payload_json, mandatory,
                    read_at, created_at
             FROM market_notification_outbox WHERE recipient_user_id = ?1
               AND event_kind NOT IN ('email_check','owner_alert')
               AND (event_kind!='chat_reply' OR (json_extract(payload_json,'$.merged') IS NULL AND coalesce(json_extract(payload_json,'$.count'),1)>0))
               AND ((object_kind NOT IN ('share_access','account_quota') AND event_kind NOT IN ('share_account_failed','client_console_down')) OR delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
               AND (object_kind NOT IN ('token_price','secret_exposure','usage_comparison','token_verification') OR delivered_channels IS NOT 'superseded')
               AND (event_kind!='voucher_seller_changed' OR delivered_channels IS NOT 'superseded' OR json_extract(payload_json,'$.rate') IS NULL)
               AND (?2 IS NULL OR created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT 51",
        )
        .map_err(db_error("prepare notification feed"))?;
    let mut items = statement
        .query_map(params![user_id, cursor_at, cursor], |row| {
            let payload: String = row.get(5)?;
            Ok(NotificationView {
                id: row.get(0)?,
                audience: row.get(1)?,
                event_kind: row.get(2)?,
                object_kind: row.get(3)?,
                object_id: row.get(4)?,
                payload: serde_json::from_str(&payload).unwrap_or_else(|_| json!({})),
                mandatory: row.get::<_, i64>(6)? == 1,
                read_at: row.get(7)?,
                created_at: row.get(8)?,
            })
        })
        .map_err(db_error("query notification feed"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read notification feed"))?;
    let has_more = items.len() > 50;
    items.truncate(50);
    for item in &mut items {
        strip_group_keys(&item.event_kind, &mut item.payload);
        if item.event_kind == "share_daily_renewal" {
            crate::share_daily::renewal_plan::filter_fit_tx(conn, user_id, &mut item.payload)?;
        }
    }
    let next_cursor = has_more
        .then(|| items.last().map(|item| item.id.clone()))
        .flatten();
    let unread: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM market_notification_outbox
             WHERE recipient_user_id = ?1 AND read_at IS NULL
               AND event_kind NOT IN ('email_check','owner_alert')
               AND (event_kind!='chat_reply' OR (json_extract(payload_json,'$.merged') IS NULL AND coalesce(json_extract(payload_json,'$.count'),1)>0))
               AND ((object_kind NOT IN ('share_access','account_quota') AND event_kind NOT IN ('share_account_failed','client_console_down')) OR delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
               AND (object_kind NOT IN ('token_price','secret_exposure','usage_comparison','token_verification') OR delivered_channels IS NOT 'superseded')
               AND (event_kind!='voucher_seller_changed' OR delivered_channels IS NOT 'superseded' OR json_extract(payload_json,'$.rate') IS NULL)",
            params![user_id],
            |row| row.get(0),
        )
        .map_err(db_error("count unread notifications"))?;
    Ok(FeedPage {
        items,
        next_cursor,
        unread,
    })
}

async fn list_feed(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<FeedQuery>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((
        no_store(),
        Json(feed_tx(&conn, &session.user_id, query.cursor.as_deref())?),
    ))
}

async fn mark_read(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let time = Utc::now().to_rfc3339();
    if id == "all" {
        conn.execute(
            "UPDATE market_notification_outbox SET read_at = ?2
             WHERE recipient_user_id = ?1 AND read_at IS NULL AND event_kind NOT IN ('email_check','owner_alert')
                   AND (event_kind!='chat_reply' OR (json_extract(payload_json,'$.merged') IS NULL AND coalesce(json_extract(payload_json,'$.count'),1)>0))
                   AND (object_kind NOT IN ('share_access','account_quota') OR delivered_channels IS NOT 'superseded')",
            params![session.user_id, time],
        )
        .map_err(db_error("mark notifications read"))?;
    } else {
        conn.execute(
            "UPDATE market_notification_outbox SET read_at = COALESCE(read_at, ?3)
             WHERE id = ?1 AND recipient_user_id = ?2 AND event_kind NOT IN ('email_check','owner_alert')
                   AND (event_kind!='chat_reply' OR (json_extract(payload_json,'$.merged') IS NULL AND coalesce(json_extract(payload_json,'$.count'),1)>0))
                   AND (object_kind NOT IN ('share_access','account_quota') OR delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)",
            params![id, session.user_id, time],
        )
        .map_err(db_error("mark notification read"))?;
    }
    Ok((no_store(), Json(json!({ "ok": true }))))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreferenceView {
    event_kind: &'static str,
    mandatory: bool,
    in_app_only: bool,
    enabled: bool,
}

fn preferences_tx(conn: &Connection, user_id: &str) -> Result<Vec<PreferenceView>, AppError> {
    KINDS
        .iter()
        .filter(|entry| {
            !matches!(
                entry.kind,
                "email_check" | "owner_alert" | "topup_closed_unpaid" | "earnings_converted"
            )
        })
        .map(|entry| {
            let enabled = entry.mandatory || !opted_out_tx(conn, user_id, entry.kind)?;
            Ok(PreferenceView {
                event_kind: entry.kind,
                mandatory: entry.mandatory,
                in_app_only: IN_APP_ONLY.contains(&entry.kind),
                enabled,
            })
        })
        .collect()
}

async fn get_preferences(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    Ok((no_store(), Json(preferences_tx(&conn, &session.user_id)?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreferenceUpdate {
    event_kind: String,
    enabled: bool,
}

async fn put_preferences(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<Vec<PreferenceUpdate>>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    if input.len() > KINDS.len() {
        return Err(AppError::BadRequest("too many preference updates".into()));
    }
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin notification preferences"))?;
    let time = Utc::now().to_rfc3339();
    for update in &input {
        let entry = kind(&update.event_kind)
            .ok_or_else(|| AppError::BadRequest("unknown notification kind".into()))?;
        if entry.mandatory && !update.enabled {
            return Err(AppError::BadRequest(
                "security and service-state notices cannot be disabled".into(),
            ));
        }
        tx.execute(
            "INSERT INTO market_notification_preferences (user_id, event_kind, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id, event_kind) DO UPDATE SET enabled = excluded.enabled,
                 updated_at = excluded.updated_at",
            params![session.user_id, entry.kind, update.enabled, time],
        )
        .map_err(db_error("save notification preference"))?;
    }
    let view = preferences_tx(&tx, &session.user_id)?;
    tx.commit()
        .map_err(db_error("commit notification preferences"))?;
    Ok((no_store(), Json(view)))
}

async fn require_session(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<crate::models::AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

fn no_store() -> [(axum::http::header::HeaderName, &'static str); 1] {
    [(axum::http::header::CACHE_CONTROL, "private, no-store")]
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .merge(tracking::router())
        .merge(diagnostics::router())
        .route("/v1/admin/alerting/email", get(owner_alert::status))
        .route("/v1/me/notifications/email-test", post(email_check::send))
        .route("/v1/market-notifications", get(list_feed))
        .route("/v1/market-notifications/:id/read", post(mark_read))
        .route(
            "/v1/market-notifications/preferences",
            get(get_preferences).put(put_preferences),
        )
}

#[derive(Clone)]
struct Claimed {
    id: String,
    recipient_user_id: String,
    event_kind: String,
    payload: Value,
    attempts: i64,
}

#[cfg(test)]
fn claim_tx(conn: &Connection, worker: &str, now: &str) -> Result<Vec<Claimed>, AppError> {
    claim_ready_tx(conn, worker, now, true)
}

fn claim_ready_tx(
    conn: &Connection,
    worker: &str,
    now: &str,
    reconnected: bool,
) -> Result<Vec<Claimed>, AppError> {
    let at = DateTime::parse_from_rfc3339(now)
        .map_err(|_| AppError::Internal("invalid notification claim time".into()))?;
    let expires = (at + chrono::Duration::seconds(CLAIM_SECS)).to_rfc3339();
    let ids = {
        let mut statement = conn
            .prepare(
                "SELECT id FROM market_notification_outbox
                 WHERE ((status = 'queued' AND next_attempt_at <= ?1)
                    OR (status = 'claimed' AND claim_expires_at <= ?1))
                   AND (?3 OR event_kind!='share_listing_expiring')
                 ORDER BY CASE WHEN event_kind IN ('contract_suspended','contract_resumed',
                    'contract_terminating_soon','contract_terminated','wallet_low_runway',
                    'renewal_upcoming_shortfall','service_status_summary') THEN 1 ELSE 0 END,
                    next_attempt_at, id LIMIT ?2",
            )
            .map_err(db_error("prepare notification claim"))?;
        statement
            .query_map(params![now, 1, reconnected], |row| row.get::<_, String>(0))
            .map_err(db_error("query notification claim"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read notification claim"))?
    };
    let mut claimed = Vec::new();
    for id in ids {
        let changed = conn
            .execute(
                "UPDATE market_notification_outbox
                 SET status = 'claimed', claimed_by = ?2, claim_expires_at = ?3,
                     attempts = attempts + 1
                 WHERE id = ?1 AND ((status = 'queued' AND next_attempt_at <= ?4)
                    OR (status = 'claimed' AND claim_expires_at <= ?4))",
                params![id, worker, expires, now],
            )
            .map_err(db_error("claim notification"))?;
        if changed != 1 {
            continue;
        }
        let row = conn
            .query_row(
                "SELECT recipient_user_id, event_kind, payload_json, attempts, dedupe_key, created_at, object_id, object_kind
                 FROM market_notification_outbox WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .map_err(db_error("read claimed notification"))?;
        let mut payload = serde_json::from_str::<Value>(&row.2)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        payload["notificationEventKey"] = json!(row.4);
        payload["notificationTime"] = json!(row.5);
        payload["notificationObjectId"] = json!(row.6);
        payload["notificationObjectKind"] = json!(row.7);
        claimed.push(Claimed {
            id,
            recipient_user_id: row.0,
            event_kind: row.1,
            payload,
            attempts: row.3,
        });
    }
    Ok(claimed)
}

#[derive(PartialEq)]
struct Recipient {
    email: Option<String>,
    telegram_chat: Option<String>,
    opted_out: bool,
}

pub(crate) fn opted_out_tx(conn: &Connection, user: &str, event: &str) -> Result<bool, AppError> {
    // Honour an existing group opt-out until the new kinds have explicit preferences.
    let fallback =
        matches!(event, "share_free_ended" | "share_free_listed").then_some("share_access_ended");
    conn.query_row(
        "SELECT coalesce((SELECT enabled=0 FROM market_notification_preferences
         WHERE user_id=?1 AND event_kind IN (?2,?3) ORDER BY event_kind=?2 DESC LIMIT 1),0)",
        params![user, event, fallback],
        |row| row.get(0),
    )
    .map_err(db_error("read notification preference"))
}

fn recipient_tx(conn: &Connection, item: &Claimed) -> Result<Recipient, AppError> {
    let email: Option<String> = conn
        .query_row(
            "SELECT email_normalized FROM users WHERE id = ?1 AND status='active' AND email_verified_at IS NOT NULL",
            params![item.recipient_user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("read notification recipient"))?
        .flatten();
    if item.event_kind == "email_check" {
        return Ok(Recipient {
            email,
            telegram_chat: None,
            opted_out: false,
        });
    }
    let telegram_chat: Option<String> = conn
        .query_row(
            "SELECT target FROM user_notification_channels
             WHERE user_id = ?1 AND channel = 'telegram' AND enabled = 1 AND state = 'ready'
             AND EXISTS(SELECT 1 FROM users WHERE id=?1 AND status='active' AND email_verified_at IS NOT NULL)",
            params![item.recipient_user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error("read notification telegram binding"))?
        .flatten();
    let opted_out = !kind(&item.event_kind).is_some_and(|kind| kind.mandatory)
        && opted_out_tx(conn, &item.recipient_user_id, &item.event_kind)?;
    Ok(Recipient {
        email,
        telegram_chat,
        opted_out,
    })
}

/// The bell writes amounts as $1.23 everywhere else.
fn dollars(p: &Value) -> Option<String> {
    email::amount(p).map(|v| v.replacen("USD ", "$", 1))
}

fn listing_copy(p: &Value, language: &str) -> &'static str {
    static COPY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../frontend/lib/token-listing.json"))
            .expect("listing copy")
    });
    let reason = match p["reason"].as_str() {
        Some("suspended") if p["allShares"] == true => "suspended_seller",
        other => other.unwrap_or_default(),
    };
    COPY[reason][language].as_str().unwrap_or_default()
}

fn daily_share(p: &Value) -> &str {
    p["share"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 80
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        })
        .unwrap_or("Share")
}

fn daily_list<T>(items: &[T], zh: bool, unit: &str, label: impl Fn(&T) -> String) -> String {
    let mut list = items
        .iter()
        .take(5)
        .map(label)
        .collect::<Vec<_>>()
        .join(if zh { "、" } else { ", " });
    if items.len() > 5 {
        list += &if zh {
            format!(" 等 {} {unit}", items.len())
        } else {
            format!(" and {} more", items.len() - 5)
        };
    }
    list
}

fn idle_copy(p: &Value) -> LocalizedCopy {
    let mut zh = Vec::new();
    let mut en = Vec::new();
    for part in p["items"].as_array().into_iter().flatten() {
        let share = daily_share(part);
        let days = part["idleDays"].as_i64().unwrap_or_default();
        let (cn, english) = match part["reason"].as_str() {
            Some("unsteady") => (
                "可用率低，排在稳定的 Share 后面",
                "low uptime puts it behind stable Shares",
            ),
            Some("usage") => (
                "报的用量偏高，商店按实际价格排序",
                "it reports high usage, and the shop sorts by actual price",
            ),
            Some("price") => ("有更便宜的稳定同类", "similar stable Shares cost less"),
            Some("minimum") => (
                "最低购买高于多数同类",
                "higher minimum than most similar Shares",
            ),
            Some("noTrial") => (
                "没开试用，至少一半同类开了",
                "no free trial, unlike at least half of similar Shares",
            ),
            Some("alone") => (
                "目前没有能比较的同类",
                "no similar Shares to compare right now",
            ),
            _ => (
                "价格和条件都没有明显问题",
                "no clear issue with price or terms",
            ),
        };
        zh.push(format!("{share} 挂了 {days} 天，{cn}。"));
        en.push(format!(
            "{share} has been listed for {days} days ({english})."
        ));
    }
    LocalizedCopy {
        title_zh: "这些 Share 还没有人买".into(),
        title_en: "No buyers yet for your Share listings".into(),
        zh: zh.join(" "),
        en: en.join(" "),
    }
}

fn ending_copy(p: &Value, external: bool) -> LocalizedCopy {
    let items = p["items"].as_array().map_or(&[][..], Vec::as_slice);
    let day = |value: &Value| value.as_i64().and_then(DateTime::from_timestamp_millis);
    let has = |kind: &str| items.iter().any(|part| part["kind"] == kind);
    let (account, share) = (has("account"), has("share"));
    let mut zh = String::new();
    let mut en = String::new();
    for part in items.iter().take(5) {
        let (Some(at), Some(last)) = (day(&part["atMs"]), day(&part["lastEndMs"])) else {
            continue;
        };
        let name = daily_share(part);
        let buyers = part["buyers"].as_i64().unwrap_or_default();
        let (cn, english) = if part["kind"] == "share" {
            ("", "")
        } else {
            (" 的账号套餐", "'s account plan")
        };
        let utc = "%Y-%m-%d %H:%M UTC";
        zh += &format!(
            "{name}{cn} {}到期，{buyers} 位付费买家用到 {}。",
            at.format(if external {
                "%Y-%m-%d %H:%M UTC "
            } else {
                "%-m月%-d日（UTC）"
            }),
            last.format(if external { utc } else { "%-m月%-d日" }),
        );
        en += &format!(
            "{name}{english} ends on {}. {buyers} paying {} until {}. ",
            at.format(if external { utc } else { "%b %-d (UTC)" }),
            if buyers == 1 {
                "buyer is covered"
            } else {
                "buyers are covered"
            },
            last.format(if external { utc } else { "%b %-d" }),
        );
    }
    if items.len() > 5 {
        zh += &format!("另有 {} 个 Share 同一天到期。", items.len() - 5);
        en += &format!("{} more end the same day. ", items.len() - 5);
    }
    if account {
        zh += "账号没开自动续费的话，请在那之前续上。已开自动续费就不用管。";
        en += "Renew the account before then, or do nothing if it renews automatically. ";
    }
    if share {
        zh += "要继续卖，请先延长 Share 的到期时间。";
        en += "To keep selling, extend the Share's expiry first.";
    }
    let (title_zh, title_en) = if share {
        ("Share 快到期", "Your Share ends soon")
    } else {
        ("账号套餐快到期", "Your account plan ends soon")
    };
    LocalizedCopy {
        title_zh: title_zh.into(),
        title_en: title_en.into(),
        zh,
        en: en.trim_end().into(),
    }
}

fn refund_copy(p: &Value) -> Option<LocalizedCopy> {
    let items = p["items"].as_array()?;
    let at = DateTime::from_timestamp(p["day"].as_i64()?.checked_mul(86_400)?, 0)?;
    let total = dollars(p)?;
    let late = p["late"] == true;
    let list = |zh| {
        daily_list(items, zh, "个 Share", |part| {
            format!(
                "{} {}",
                daily_share(part),
                dollars(part).unwrap_or_default()
            )
        })
    };
    Some(LocalizedCopy {
        title_zh: format!(
            "{}中断{}退款 {total}，已回到余额",
            at.format("%-m月%-d日"),
            if late { "补充" } else { "" }
        ),
        title_en: format!(
            "{} downtime refund for {} credited to your balance",
            if late {
                format!("Additional {total}")
            } else {
                total
            },
            at.format("%b %-d")
        ),
        zh: list(true),
        en: list(false),
    })
}

fn outage_duration(minutes: i64, zh: bool) -> String {
    match (minutes / 60, minutes % 60, zh) {
        (0, m, true) => format!("{m} 分钟"),
        (0, m, false) => format!("{m} min"),
        (h, 0, true) => format!("{h} 小时"),
        (h, 0, false) => format!("{h} h"),
        (h, m, true) => format!("{h} 小时 {m} 分"),
        (h, m, false) => format!("{h} h {m} min"),
    }
}

/// The bell, subscription cards and both delivery channels share the same
/// allowlisted descriptions. Never interpolate a raw diagnostic into a notice.
fn outage_copy(event: &str, payload: &Value, external: bool) -> LocalizedCopy {
    static COPY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../frontend/lib/share-daily-outage.json"))
            .expect("outage copy")
    });
    let items = payload["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let p = items.first().unwrap_or(payload);
    let seller = payload["role"] == "provider";
    let back = event == "share_daily_back";
    let unsold = |v: &Value| v["affectedBuyers"] == 0;
    let no_buyers = seller && !back && unsold(p) && items.iter().all(unsold);
    let template = &COPY[match (seller, back) {
        (true, false) => "providerDown",
        (true, true) => "providerBack",
        (false, false) if p["overflowLimitUsd"].is_number() && p["reason"] == "quota" => {
            "buyerLimit"
        }
        (false, false) if p["overflowLimitUsd"].is_number() && p["reason"] == "account" => {
            "buyerAccount"
        }
        (false, false) if p["overflowLimitUsd"].is_number() && p["reason"] == "offline" => {
            "buyerOffline"
        }
        (false, false) => "buyerDown",
        (false, true) => "buyerBack",
    }];
    let share = daily_share(p);
    let reason = p["reason"].as_str().unwrap_or_default();
    let causes = COPY["seller"].as_array().unwrap();
    let cause = causes
        .iter()
        .find(|c| c["reasons"].as_array().unwrap().iter().any(|r| r == reason))
        .unwrap_or_else(|| causes.last().unwrap());
    let down = |v: &Value| (v["downMs"].as_i64().unwrap_or(0) + 30_000) / 60_000;
    let minutes = items.iter().map(down).max().unwrap_or_else(|| down(p));
    let localized = |lang: &str| {
        let zh = lang == "zh";
        let duration = outage_duration(minutes, zh);
        let label = if seller {
            cause[lang][0].as_str().unwrap()
        } else if !items.is_empty() && reason == "offline" {
            if zh {
                "卖家的 Client 离线"
            } else {
                "The seller's Client is offline"
            }
        } else {
            let label = if reason == "quota" && p["overflowLimitUsd"].is_number() {
                "official"
            } else {
                reason
            };
            COPY["buyer"][label][lang]
                .as_str()
                .unwrap_or_else(|| COPY["buyer"]["account"][lang].as_str().unwrap())
        };
        let mut label = label.to_owned();
        let overflow = |item: &Value| {
            let limit = item["overflowLimitUsd"].as_i64()?;
            let key = match (item["reason"].as_str()?, limit > 0) {
                ("quota", true) => "continueLimit",
                ("account", true) => "continueAccount",
                ("quota" | "account", false) => "enableLimit",
                ("offline", true) => "continue",
                ("offline", false) => "enable",
                _ => return None,
            };
            Some(
                COPY[key][lang]
                    .as_str()?
                    .replace("{limit}", &limit.to_string()),
            )
        };
        let mut action = cause[lang][1]
            .as_str()
            .unwrap_or_else(|| listing_copy(&json!({"reason": cause["listing"]}), lang))
            .to_owned();
        let recovery = |at: DateTime<Utc>| {
            COPY["quotaRecovery"][lang].as_str().unwrap().replace(
                "{at}",
                &at.format(if external {
                    "%Y-%m-%d %H:%M UTC"
                } else if zh {
                    "%-m月%-d日 %H:%M UTC"
                } else {
                    "%b %-d %H:%M UTC"
                })
                .to_string(),
            )
        };
        let same_reset = items
            .iter()
            .all(|v| v["outageResetMs"] == p["outageResetMs"]);
        if same_reset
            && let Some(at) = p["outageResetMs"]
                .as_i64()
                .and_then(DateTime::from_timestamp_millis)
        {
            if !seller && !back && reason == "quota" {
                label.push_str(&recovery(at));
            } else if seller {
                action.push_str(
                    &at.format(match (external, zh) {
                        (true, true) => "预计 %Y-%m-%d %H:%M UTC 重置。",
                        (true, false) => " Expected reset: %Y-%m-%d %H:%M UTC.",
                        (false, true) => "预计 %m-%d %H:%M UTC 重置。",
                        (false, false) => " Expected reset: %b %d %H:%M UTC.",
                    })
                    .to_string(),
                );
            }
        }
        if !seller
            && !back
            && let Some(message) = overflow(p)
        {
            action = message;
        }
        let no_buyers_detail = || {
            COPY["providerNoBuyers"][lang]
                .as_str()
                .unwrap()
                .replace("{action}", &action)
        };
        if !items.is_empty() {
            let n = items.len();
            let mixed = !seller && !back && items.iter().any(|v| v["reason"] != p["reason"]);
            if mixed {
                label = COPY["buyer"]["account"][lang].as_str().unwrap().into();
            }
            let list = daily_list(items, zh, "个 Share", |v| {
                let share = daily_share(v);
                if seller && !back {
                    if unsold(v) {
                        return COPY["noBuyersItem"][lang]
                            .as_str()
                            .unwrap()
                            .replace("{share}", share);
                    }
                    let buyers = v["affectedBuyers"].as_u64().unwrap_or(0);
                    if zh {
                        format!("{share}（{buyers} 位买家）")
                    } else {
                        format!("{share} (buyers affected: {buyers})")
                    }
                } else if !seller
                    && !back
                    && let Some(message) = overflow(v)
                {
                    let mut text = share.to_owned();
                    if mixed {
                        let cause = match v["reason"].as_str() {
                            Some("quota") => "official",
                            Some("account") => "account",
                            _ => "offline",
                        };
                        text.push_str(" · ");
                        text.push_str(COPY["buyer"][cause][lang].as_str().unwrap());
                    }
                    if (!same_reset || mixed)
                        && v["reason"] == "quota"
                        && let Some(at) = v["outageResetMs"]
                            .as_i64()
                            .and_then(DateTime::from_timestamp_millis)
                    {
                        text.push_str(&recovery(at));
                    }
                    format!("{text} · {message}")
                } else {
                    share.to_owned()
                }
            });
            if back {
                let varies = items.iter().any(|v| down(v) != minutes);
                return if zh {
                    let prefix = if varies { "最长" } else { "" };
                    let refund = if seller {
                        ""
                    } else {
                        "退款按 UTC 日逐日结算。"
                    };
                    (
                        format!("{n} 个 Share 又能用了"),
                        format!("{list}。{prefix}停了 {duration}。{refund}"),
                    )
                } else {
                    let prefix = if varies {
                        "Longest downtime"
                    } else {
                        "Downtime"
                    };
                    let refund = if seller {
                        ""
                    } else {
                        " Refunds settle at the end of each UTC day."
                    };
                    (
                        format!("{n} Shares are available again"),
                        format!("{list}. {prefix}: {duration}.{refund}"),
                    )
                };
            }
            if no_buyers {
                let detail = no_buyers_detail();
                return if zh {
                    (
                        format!("{n} 个 Share 停服：{label}"),
                        format!("{list}。{detail}"),
                    )
                } else {
                    (
                        format!("{n} Shares are down: {label}"),
                        format!("{list}. {detail}"),
                    )
                };
            }
            return match (zh, seller) {
                (true, true) => (
                    format!("{n} 个 Share 停服：{label}"),
                    format!("{list}。停服期间按时长退款，当天收入会减少。{action}"),
                ),
                (true, false) => (
                    format!("{n} 个 Share 停服：{label}"),
                    format!("{list}。停服期间按时长自动退款，当天结束后结算。"),
                ),
                (false, true) => (
                    format!("{n} Shares are down: {label}"),
                    format!("{list}. Refunds for downtime reduce that day's earnings. {action}"),
                ),
                (false, false) => (
                    format!("{n} Shares are down: {label}"),
                    format!(
                        "{list} Downtime refunds are automatic and settle at the end of each UTC day."
                    ),
                ),
            };
        }
        let fill = |index: usize| {
            template[lang][index]
                .as_str()
                .unwrap()
                .replace("{share}", share)
                .replace(
                    "{count}",
                    &p["affectedBuyers"].as_u64().unwrap_or(0).to_string(),
                )
                .replace("{duration}", &duration)
                .replace("{reason}", &label)
                .replace("{action}", &action)
        };
        (
            fill(0),
            if no_buyers {
                no_buyers_detail()
            } else {
                fill(1)
            },
        )
    };
    let (title_en, en) = localized("en");
    let (title_zh, zh) = localized("zh");
    LocalizedCopy {
        title_zh,
        title_en,
        zh,
        en,
    }
}

const EARNINGS_USAGE_EN: &str = "Spend your balance, send it to others, or sell it as vouchers on the voucher market. Buyers pay you directly. The platform does not offer withdrawals.";

/// Voucher stock-alert copy. `{}` waits for any card; an amount is the face
/// total across one or more sellers.
fn voucher_alert_copy(payload: &Value, language: &str) -> (String, String) {
    let amount = payload["criteria"]["amountUsd"].as_i64();
    if language == "zh" {
        (
            "卡密有货了".into(),
            match amount {
                Some(amount) => format!("有够 ${amount} 的卡密在售，去看看。先到先得，不预留。"),
                None => "有卡密在售，去看看。先到先得，不预留。".into(),
            },
        )
    } else {
        (
            "Vouchers are on sale".into(),
            match amount {
                Some(amount) => format!(
                    "Vouchers for ${amount} or more are on sale. First come, first served; nothing is reserved."
                ),
                None => {
                    "Vouchers are on sale. First come, first served; nothing is reserved.".into()
                }
            },
        )
    }
}

/// Short bilingual text. It names the state change and the amount; detail
/// stays behind the authenticated wallet page link.
pub(crate) struct LocalizedCopy {
    pub title_zh: String,
    pub title_en: String,
    pub zh: String,
    pub en: String,
}

/// Name what the claim is about and the sum at stake, never the free text.
fn claim_copy(p: &Value) -> Option<LocalizedCopy> {
    let day = p["day"]
        .as_i64()
        .and_then(|d| DateTime::from_timestamp(d.checked_mul(86_400)?, 0));
    if p["stage"] == "manual" {
        use crate::market_common::MONEY_UNITS_PER_MINOR as CENT;
        let name = p["model"].as_str().unwrap_or_else(|| daily_share(p));
        let subject = |fmt: &str| match day {
            Some(at) => format!("{name} {}", at.format(fmt)),
            None => name.to_owned(),
        };
        let units = p["amountUnits"].as_str()?.parse::<i64>().ok()?;
        let cents = units.saturating_add(CENT / 2) / CENT;
        let amount = if units > 0 && units < CENT {
            "<$0.01".to_owned()
        } else {
            format!("${}.{:02}", cents / 100, cents % 100)
        };
        return Some(LocalizedCopy {
            title_zh: "买家提出申诉".into(),
            title_en: "Buyer filed a claim".into(),
            zh: format!(
                "买家对 {} 提出申诉，由站长处理，你不用操作。{amount} 先冻结。",
                subject("%-m月%-d日")
            ),
            en: format!(
                "A buyer filed a claim for {}. The site admin will decide. No action needed. {amount} is on hold.",
                subject("%b %-d")
            ),
        });
    }
    let amount = dollars(p);
    let what = |zh: bool| match (p["model"].as_str(), day) {
        (Some(model), _) if zh => format!("{model} 订单"),
        (Some(model), _) => format!("{model} order"),
        (_, Some(at)) => format!(
            "{} {}",
            daily_share(p),
            at.format(if zh { "%-m月%-d日" } else { "%b %-d" })
        ),
        _ if p["share"].is_string() => daily_share(p).into(),
        _ if zh => "订单".into(),
        _ => "order".into(),
    };
    let sum = |zh: &str, en: &str| match &amount {
        Some(v) => (zh.replace("{}", v), en.replace("{}", v)),
        None => Default::default(),
    };
    let (title, body) = match p["stage"].as_str() {
        Some("opened") => {
            let at_stake = sum("涉及 {}。", "{} is at stake. ");
            (
                ("买家反馈问题", "Buyer reported a problem"),
                (
                    format!("{}请在72小时内退款或说明理由，逾期自动退款。", at_stake.0),
                    format!(
                        "{}Refund or explain within 72 hours. No reply means an automatic refund.",
                        at_stake.1
                    ),
                ),
            )
        }
        Some("reminder") => {
            let due = sum(
                "逾期自动退回 {}。",
                "After that, {} is refunded automatically.",
            );
            (
                ("买家反馈快到期", "Buyer report due soon"),
                (
                    format!("还剩不到24小时，请退款或说明理由。{}", due.0),
                    format!("Less than 24 hours left to refund or explain. {}", due.1),
                ),
            )
        }
        Some("declined") => (
            ("卖家不同意退款", "Seller disagreed with the refund"),
            (
                "卖家的理由在申诉记录里，接下来由站长处理。".into(),
                "Their reason is in the claim. The site owner will decide.".into(),
            ),
        ),
        Some("refund") => {
            let paid = if p["role"] == "buyer" {
                sum("已退回 {} 到你的钱包。", "{} went back to your wallet.")
            } else {
                sum(
                    "已退回 {} 到买家钱包。",
                    "{} went back to the buyer’s wallet.",
                )
            };
            let late = p["timeout"] == true;
            (
                ("申诉已退款", "Claim refunded"),
                (
                    format!(
                        "{}{}",
                        if late {
                            "卖家72小时没有回应。"
                        } else {
                            ""
                        },
                        paid.0
                    ),
                    format!(
                        "{}{}",
                        if late {
                            "The seller did not reply within 72 hours. "
                        } else {
                            ""
                        },
                        paid.1
                    ),
                ),
            )
        }
        Some("reject") => (
            ("申诉已驳回", "Claim dismissed"),
            (
                "站长已驳回，理由在申诉记录里。款项按原计划放给卖家。".into(),
                "The site owner’s reason is in the claim. The seller is paid as planned.".into(),
            ),
        ),
        _ => (
            ("申诉有更新", "Claim updated"),
            (
                "打开申诉记录查看。".into(),
                "Open the claim to see it.".into(),
            ),
        ),
    };
    Some(LocalizedCopy {
        title_zh: format!("{}：{}", title.0, what(true)),
        title_en: format!("{}: {}", title.1, what(false)),
        zh: body.0,
        en: body.1,
    })
}

pub(crate) fn is_tenant_lease_advice(event: &str, p: &Value) -> bool {
    matches!(
        event,
        "client_lease_expiring"
            | "client_lease_exit_free"
            | "client_lease_changed"
            | "client_price_increase"
            | "client_termination_settled"
    ) && p["role"] != "provider"
}

/// Refresh suggestions on the response or channel copy only. Each lookup is
/// optional: a failed read must never turn the notice into a failed delivery.
pub(crate) fn recheck_advice(c: &Connection, user: &str, event: &str, p: &mut Value, ts: i64) {
    if !p.is_object() {
        return;
    }
    if policy::token_open(c, user, event, p) != Some(true) {
        p["tokenActions"] = json!(false);
        if let Some(fields) = p.as_object_mut() {
            fields.remove("planAdvice");
        }
        return;
    }
    if p.get("planAdvice").is_some()
        && (!p["planAdvice"]["offerId"].is_string()
            || crate::share_daily::plan_advice::recheck(c, user, p, ts).is_err())
    {
        p["planAdvice"].take();
    }
    match event {
        "share_daily_quota_low" | "share_daily_quota_used" => {
            crate::share_daily::orders::quota_advice(c, user, p, ts);
        }
        "share_daily_ended" if p["trial"] == true => {
            p["rentalsPaused"] = json!(crate::market_payments::rentals_paused_tx(c).ok());
            crate::share_daily::orders::trial_advice(c, user, p, ts);
        }
        _ if is_tenant_lease_advice(event, p) => {
            p["rentalsPaused"] = json!(crate::market_payments::rentals_paused_tx(c).ok());
        }
        "market_access_approved" => {
            p["canRent"] = json!(crate::market_access::approved_rental_tx(c, user, p, ts));
        }
        // Delivery has already filtered and rebuilt the group in free::current_tx.
        "share_free_listed" if c.is_page() => {
            let paused = crate::market_payments::rentals_paused_tx(c).ok();
            p["rentalsPaused"] = json!(paused);
            if paused != Some(false)
                && let Some(shares) = p["shares"].as_array_mut()
            {
                for share in shares.iter_mut().filter(|s| s.is_object()) {
                    share["trial"] = json!(false);
                }
            }
        }
        "share_free_ended" if c.is_page() => {
            let available = c
                .page_value("free_share_market_available", || {
                    Ok::<_, AppError>(
                        !crate::market_payments::rentals_paused_tx(c)?
                            && !crate::share_daily::views::starting_prices(
                                c,
                                ts,
                                &Default::default(),
                            )?
                            .is_empty(),
                    )
                })
                .unwrap_or(false);
            if let Some(shares) = p["shares"].as_array_mut() {
                for share in shares.iter_mut().filter(|s| s.is_object()) {
                    share["marketAvailable"] = json!(available);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn localized_copy(event: &str, p: &Value) -> Option<LocalizedCopy> {
    copy_for(event, p, false)
}

// The bell keeps its compact dates. External messages include the year and UTC.
fn copy_for(event: &str, p: &Value, external: bool) -> Option<LocalizedCopy> {
    match event {
        "voucher_seller_changed" => market_copy::voucher_rate_copy(p),
        "topup_review_required" | "topup_payment_not_found" if external && (email::field(p, "orderId").is_none() || email::amount(p).is_none()) => {
            let copy = &crate::notification_kinds::describe(event)?.copy;
            Some(LocalizedCopy {
                title_zh: copy.title_zh.into(), title_en: copy.title_en.into(),
                zh: copy.summary_zh.into(), en: copy.summary_en.into(),
            })
        }
        "topup_review_required" | "topup_payment_not_found" => topup::copy(event, p),
        "topup_closed_unpaid" if p["channel"] == "perpay" => Some(LocalizedCopy {
            title_zh: "支付宝充值已关闭".into(),
            title_en: "Alipay top-up closed".into(),
            zh: "支付宝付款已核对。这笔充值未入账，余额不变。".into(),
            en: "We checked the Alipay payment. No wallet credit was added. Your balance is unchanged.".into(),
        }),
        "topup_credited_received"
        | "topup_refunded"
        | "topup_duplicate_payment"
        | "topup_reversed" => {
            use crate::notification_kinds::{describe, fill};
            let copy = &describe(event)?.copy;
            let money = |k: &str| {
                let cents = p[k].as_i64().unwrap_or_default();
                format!("${}.{:02}", cents / 100, cents % 100)
            };
            if event == "topup_reversed" {
                // Old receipts carry only gross amountMinor. Never present it as a debit.
                let (channel_zh, channel_en) = match p["channel"].as_str()? {
                    "binance_pay" => ("币安", "Binance Pay"),
                    "dujiaopay" => ("DujiaoPay ", "DujiaoPay"),
                    "perpay" => ("支付宝", "Alipay"),
                    _ => return None,
                };
                let reference = email::field(p, "reference")?;
                p["fromWalletMinor"].as_i64()?;
                p["remainingCreditMinor"].as_i64()?;
                let facts = |channel: &str| {
                    json!({"channel":channel, "reference":reference,
                        "debit":money("fromWalletMinor"),"remaining":money("remainingCreditMinor")})
                };
                return Some(LocalizedCopy {
                    title_zh: copy.title_zh.into(),
                    title_en: copy.title_en.into(),
                    zh: fill(copy.summary_zh, &facts(channel_zh)),
                    en: fill(copy.summary_en, &facts(channel_en)),
                });
            }
            let text = |k: &str| {
                p[k].as_str()
                    .and_then(email::clean_text)
                    .unwrap_or_default()
            };
            let facts = json!({"credit":money("creditMinor"), "fee":money("feeMinor"),
                "ordered":text("ordered"), "received":text("received"), "reference":text("reference")});
            if p["channel"] == "perpay" {
                let mut facts = facts;
                // The sign is added here: stored payload text is limited to ASCII.
                if let Some(fen) = p["receivedFen"].as_i64() {
                    facts["received"] = json!(format!("¥{}.{:02}", fen / 100, fen % 100));
                }
                let (title_zh, title_en, zh, en) = if event == "topup_refunded" {
                    ("支付宝付款已退回", "Alipay payment returned",
                     "支付宝付款已退回，未入账。退款编号为 {reference}。",
                     "Your Alipay payment was returned. No wallet credit was added. Refund reference {reference}.")
                } else {
                    ("支付宝充值已更正", "Alipay top-up corrected",
                     "支付宝实收 {received}。扣除维护费 {fee}，已入账 {credit}。",
                     "We received {received} via Alipay and credited {credit} after a {fee} maintenance fee.")
                };
                return Some(LocalizedCopy { title_zh: title_zh.into(), title_en: title_en.into(),
                    zh: fill(zh, &facts), en: fill(en, &facts) });
            }
            if p["channel"] == "dujiaopay" {
                let (title_zh, title_en, zh, en) = if event == "topup_refunded" {
                    (
                        "付款已退回",
                        "Payment returned",
                        "这笔 DujiaoPay 付款已退回，未入账。退款编号为 {reference}。",
                        "Your DujiaoPay payment was returned. No wallet credit was added. Refund reference {reference}.",
                    )
                } else if p["received"].is_string() {
                    (
                        "充值已更正",
                        "Top-up corrected",
                        "DujiaoPay 实收 {received}。扣除维护费 {fee}，已入账 {credit}。",
                        "DujiaoPay received {received}. We credited {credit} after a {fee} maintenance fee.",
                    )
                } else {
                    (
                        "充值已入账",
                        "Top-up credited",
                        "DujiaoPay 付款已核对。扣除维护费 {fee}，已入账 {credit}。",
                        "We verified your DujiaoPay payment and credited {credit} after a {fee} maintenance fee.",
                    )
                };
                return Some(LocalizedCopy {
                    title_zh: title_zh.into(),
                    title_en: title_en.into(),
                    zh: fill(zh, &facts),
                    en: fill(en, &facts),
                });
            }
            let (zh, en) = if event == "topup_credited_received" && p["duplicate"] == true {
                (
                    "多收到的 {received} 已按实收入账 {credit}（扣维护费 {fee}）。",
                    "We credited {credit} for the extra {received} after a {fee} maintenance fee.",
                )
            } else {
                (copy.summary_zh, copy.summary_en)
            };
            Some(LocalizedCopy {
                title_zh: copy.title_zh.into(),
                title_en: copy.title_en.into(),
                zh: fill(zh, &facts),
                en: fill(en, &facts),
            })
        }
        "finance_hold" => Some(if p["state"] == "ended" {
            LocalizedCopy {
                title_zh: "核对完成，账户已恢复".into(),
                title_en: "Review complete, account restored".into(),
                zh: "现在付款、收款和续租都恢复正常。".into(),
                en: "Payments, earnings and renewals are back to normal.".into(),
            }
        } else if p["state"] == "earnings" {
            LocalizedCopy {
                title_zh: "你的收入正在核对账目".into(),
                title_en: "We’re checking your earnings".into(),
                zh: "正在核对你的一笔收入，金额不会变。核对期间收入先不转入余额，Share 和 Client 暂不接新买家。Token 照常卖，已有买家照常使用。充值、转账和购买不受影响。核对完会通知你。".into(),
                en: "We’re checking some of your earnings. The amount won’t change. Until we finish, earnings won’t be added to your balance and your Share and Client listings won’t take new buyers. Token sales and current buyers aren’t affected. Top-ups, transfers and purchases still work. We’ll let you know when the check is complete.".into(),
            }
        } else {
            LocalizedCopy {
                title_zh: "你的账户正在核对账目".into(),
                title_en: "We’re checking your account".into(),
                zh: "正在核对你账户的一笔账目，余额不受影响。API 照常使用，Share 照常续订，也可以充值。核对期间不能转账、买卖或兑换卡密，也不能新买 Share 或 Client。核对完会通知你。".into(),
                en: "We’re checking a transaction on your account. Your balance isn’t affected. API calls, Share renewals and top-ups keep working. Transfers, vouchers and new Share or Client purchases are paused. We’ll let you know when the check is complete.".into(),
            }
        }),
        "share_daily_claim" | "token_claim" => claim_copy(p),
        "usage_high" => Some(crate::token_market::usage_check::copy(p)),
        "secret_exposed" => Some(crate::secret_protection::copy(p)),
        "login_password_changed" => {
            let (title_zh, title_en) = if p["firstSet"] == true {
                ("登录密码已设置", "Login password set")
            } else {
                ("登录密码已修改", "Login password changed")
            };
            let (zh, en) = if p["source"] == "local_cli" {
                (
                    "由站长在服务器上操作，所有登录已退出。如果你不知情，请用邮箱验证码登录并重设密码，再联系站长。",
                    "The site owner did this on the server. All devices were signed out. If you did not expect this, sign in with an email code, reset your password and contact the site owner.",
                )
            } else if p["firstSet"] == true {
                (
                    "以后可以用邮箱加密码登录，邮箱验证码仍然可用。其他设备上的登录已退出。如果不是你设的，请立即用邮箱验证码登录并重设密码。",
                    "You can now sign in with your email and password. Email codes still work. Other devices were signed out. If this wasn't you, sign in with an email code and reset your password now.",
                )
            } else {
                (
                    "其他设备上的登录已退出。如果不是你改的，请立即用邮箱验证码登录并重设密码。",
                    "Other devices were signed out. If this wasn't you, sign in with an email code and reset your password now.",
                )
            };
            Some(LocalizedCopy {
                title_zh: title_zh.into(),
                title_en: title_en.into(),
                zh: zh.into(),
                en: en.into(),
            })
        }
        "login_new_device" => Some(crate::store::login_devices::copy(p, external)),
        "token_price_blocked" | "token_price_up" => {
            crate::token_market::price_notices::copy_for(event, p, external)
        }
        "token_key_limit_low" | "token_key_limit_used" if p["tokenActions"] == false => {
            let entry = kind(event)?;
            let (zh, en) = if event == "token_key_limit_low" {
                ("已用到额度的 80% 或以上。", "At least 80% of the limit has been used.")
            } else {
                ("额度已用完。", "The limit has been reached.")
            };
            Some(LocalizedCopy { title_zh: entry.subject_zh.into(), title_en: entry.subject_en.into(), zh: zh.into(), en: en.into() })
        }
        "token_key_limit_low" | "token_key_limit_used" if email::field(p, "subscriptionId").is_some() => {
            Some(market_copy::overflow_limit(event, p))
        }
        "market_maintenance" => crate::share_daily::maintenance::copy(p, external),
        "share_daily_down" | "client_lease_down"
            if p["overdue"] == true
                || p["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|v| v["overdue"] == true)) =>
        {
            let mut copy = if event == "client_lease_down" {
                client::copy_for(event, p, external)?
            } else {
                outage_copy(event, p, external)
            };
            copy.zh.insert_str(0, "超过了计划的维护时间。");
            copy.en
                .insert_str(0, "Maintenance has run past its scheduled end. ");
            Some(copy)
        }
        "share_daily_down" | "share_daily_back" => Some(outage_copy(event, p, external)),
        "share_daily_refunded" => refund_copy(p),
        "share_daily_listing_idle" => Some(idle_copy(p)),
        "share_daily_ending" => Some(ending_copy(p, external)),
        "share_listing_expiring" => updates::listing_expiring(p, external),
        "share_daily_order_waiting" => updates::copy(event, p, external),
        "share_daily_paused" if p["waitingStart"] == true => updates::copy(event, p, external),
        "share_daily_order_failed" => {
            let entry = kind(event)?;
            let name = daily_share(p);
            let amount = dollars(p)?;
            let (zh, en) = if p["reason"] == "start_unavailable" {
                ("Share 24 小时没有恢复。", "The Share did not recover within 24 hours.")
            } else if p["reason"] == "client_refused" {
                ("Client 拒绝了开通。请在 Client 确认存储和供应商状态。",
                 "The Client refused activation. Check storage and provider status in the Client.")
            } else {
                ("Client 10 分钟没有回应。请确认 Client 在线。",
                 "The Client did not respond for 10 minutes. Check that the Client is online.")
            };
            Some(LocalizedCopy {
                title_zh: entry.subject_zh.into(),
                title_en: entry.subject_en.into(),
                zh: format!("{name} 的一笔订单没开通，{amount} 已退给买家。{zh}"),
                en: format!("An order for {name} could not be activated. The buyer was refunded {amount}. {en}"),
            })
        }
        "share_daily_changed" => Some(renewal::changed(p)),
        "market_access_approved" => {
            let entry = kind(event)?;
            let (zh, en) = market_copy::approval(p);
            Some(LocalizedCopy {
                title_zh: entry.subject_zh.into(),
                title_en: entry.subject_en.into(),
                zh: zh.into(),
                en: en.into(),
            })
        }
        "share_daily_quota_low" | "share_daily_quota_used" => {
            let entry = kind(event)?;
            let (zh, en) = market_copy::quota_body(event == "share_daily_quota_used", p);
            Some(LocalizedCopy {
                title_zh: entry.subject_zh.into(),
                title_en: entry.subject_en.into(),
                zh, en,
            })
        }
        "market_sold" | "seller_income_week" => Some(seller::copy(event, p, external)),
        "client_lease_down"
        | "client_lease_back"
        | "client_lease_changed"
        | "client_lease_restored"
        | "client_lease_exit_free"
        | "client_lease_expiring"
        | "client_price_increase"
        | "client_price_changed"
        | "client_price_decision"
        | "client_termination_claim"
        | "client_termination_settled"
        | "contract_suspended" | "contract_terminating_soon" | "contract_resumed"
        | "renewal_upcoming_shortfall" => client::copy_for(event, p, external),
        _ => renewal::copy(event, p).or_else(|| updates::copy(event, p, external)),
    }
}

/// "A daily subscription would be cheaper", in both languages, and its link.
/// Extra to a balance notice: topping up stays the main action.
fn plan_advice(p: &Value, dashboard: &str) -> Option<(String, String, String)> {
    let p = &p["planAdvice"];
    let units = |key: &str| p[key].as_str()?.parse::<i64>().ok();
    let dollar = 100 * crate::market_common::MONEY_UNITS_PER_MINOR;
    let (offer, daily, days) = (
        email::field(p, "offerId")?,
        p["dailyUsd"].as_i64()?,
        p["days"].as_i64()?,
    );
    let family = crate::market_alerts::provider_family_name(email::field(p, "family")?);
    let spent = crate::token_market::spend::units_usd(units("tokenUnits")?);
    let saving = units("savingUnits")? / dollar;
    let mut link = reqwest::Url::parse(dashboard)
        .ok()?
        .join("/share-market/")
        .ok()?;
    link.query_pairs_mut()
        .append_pair("offer", offer)
        .append_pair("dailyUsd", &daily.to_string());
    Some((
        format!(
            "最近 {days} 天 {family} 按量花了 {spent}；换成每天 ${daily} 的包月，30 天约省 ${saving}。"
        ),
        format!(
            "You spent {spent} on {family} tokens in the last {days} days. A ${daily}-a-day subscription would save about ${saving} every 30 days."
        ),
        link.into(),
    ))
}

fn overflow_link(item: &Claimed, link: &str) -> Option<String> {
    if item.event_kind != "share_daily_quota_used" || item.payload["overflowLimitUsd"] != 0 {
        return None;
    }
    let base = link.strip_suffix("&adjust=1").unwrap_or(link);
    Some(format!("{base}&adjust=overflow"))
}

fn daily_action(item: &Claimed) -> Option<&'static str> {
    match item.event_kind.as_str() {
        "share_daily_listing_idle"
        | "share_daily_ending"
        | "share_listing_expiring"
        | "share_daily_order_failed"
        | "share_daily_order_waiting" => Some("查看挂售 / View listings"),
        "share_daily_renewal" if item.payload["fit"]["dailyUsd"].is_i64() => {
            Some("改额度 / Change quota")
        }
        _ => None,
    }
}

fn render(item: &Claimed, dashboard: &str) -> (String, String) {
    if item.event_kind == "owner_alert" {
        return owner_alert::telegram(item, dashboard);
    }
    let notice = market_copy::outgoing(item, dashboard);
    let text = notice.text(item.event_kind.starts_with("token_balance_"));
    (notice.title, text)
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn render_email(item: &Claimed, dashboard: &str) -> (String, String, String) {
    email::render(item, dashboard)
}

/// Old password jobs may contain only an event, with no frozen email or firstSet.
pub(crate) fn render_legacy_password_email(
    at: &str,
    source: &str,
    dashboard: &str,
) -> (String, String, String) {
    render_email(
        &Claimed {
            id: String::new(),
            recipient_user_id: String::new(),
            event_kind: "login_password_changed".into(),
            payload: json!({"source":source, "notificationTime":at}),
            attempts: 0,
        },
        dashboard,
    )
}

fn voucher_seller_notice_current_tx(
    conn: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<bool, AppError> {
    if item.payload.get("rate").is_some() {
        let at = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid voucher rate notice time".into()))?;
        return Ok(
            !crate::market_fx::load_snapshot(conn, 0)?.is_fresh_at(at.timestamp())
                && crate::market_vouchers::has_cny_listing_tx(conn, Some(&item.recipient_user_id))?,
        );
    }
    let suspended = item.payload.get("suspended").and_then(Value::as_bool) != Some(false);
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_voucher_seller_suspensions WHERE user_id=?1 AND suspended=?2)",
        params![item.recipient_user_id, suspended],
        |r| r.get(0),
    )
    .map_err(db_error("recheck voucher seller notice"))
}

fn finish_tx(
    conn: &Connection,
    item: &Claimed,
    result: &Result<String, crate::notifications::DeliveryFailure>,
    now: &str,
) -> Result<(), AppError> {
    match result {
        Ok(channels) => {
            // A receipt may have succeeded before a sibling was retried and
            // superseded. Keep that historical delivery visible in the total.
            let mut outcomes = channels.split(',').map(str::to_string).collect::<Vec<_>>();
            let mut statement = conn
                .prepare(
                    "SELECT channel,status FROM market_notification_deliveries
                 WHERE event_id=?1 AND status IN ('sent','failed','uncertain')",
                )
                .map_err(db_error("prepare completed notification channels"))?;
            let rows = statement
                .query_map(params![item.id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(db_error("read completed notification channels"))?;
            for row in rows {
                let (channel, status) =
                    row.map_err(db_error("read notification channel status"))?;
                // A failed attempt stays in the channel ledger, but must not
                // turn an unseen cancellation into a visible owner warning.
                if status == "failed" && channels == "superseded" && share_access::is_own(item) {
                    continue;
                }
                if !outcomes
                    .iter()
                    .any(|outcome| outcome.starts_with(&format!("{channel}:")))
                {
                    outcomes.push(format!("{channel}:{status}"));
                }
            }
            let channels = outcomes.join(",");
            let sent = channels
                .split(',')
                .any(|channel| channel.ends_with(":sent"));
            let failed = channels
                .split(',')
                .any(|channel| channel.ends_with(":failed") || channel.ends_with(":uncertain"));
            let status = if sent {
                "sent"
            } else if failed {
                "failed"
            } else {
                "suppressed"
            };
            conn.execute(
                "UPDATE market_notification_outbox
                 SET status = ?5, delivered_channels = ?2,
                     sent_at = CASE WHEN ?5='sent' THEN ?3 ELSE NULL END, claimed_by = NULL,
                     claim_expires_at = NULL, last_error = NULL
                 WHERE id = ?1 AND status='claimed' AND attempts=?4",
                params![item.id, channels, now, item.attempts, status],
            )
        }
        Err(error) => {
            let at = DateTime::parse_from_rfc3339(now)
                .map_err(|_| AppError::Internal("invalid notification finish time".into()))?
                .with_timezone(&Utc);
            let delay = 60_i64 * 2_i64.pow(item.attempts.clamp(0, 8) as u32);
            let next = error
                .retry_at
                .unwrap_or(at + chrono::Duration::seconds(delay.min(21_600)))
                .max(at + chrono::Duration::seconds(1))
                .to_rfc3339();
            // Channel tasks own their bounded retry counts. Do not exhaust the
            // aggregate event while a sibling task is leased or rate-limited.
            conn.execute(
                "UPDATE market_notification_outbox
                 SET status = CASE WHEN ?4=0 THEN 'failed' ELSE 'queued' END,
                     next_attempt_at = ?3, last_error = ?2, claimed_by = NULL,
                     claim_expires_at = NULL
                 WHERE id = ?1 AND status='claimed' AND attempts=?5",
                params![
                    item.id,
                    crate::notifications::sanitize_delivery_error(&error.message),
                    next,
                    error.retryable,
                    item.attempts
                ],
            )
        }
    }
    .map_err(db_error("finish market notification"))?;
    Ok(())
}

pub async fn run_service(
    state: ServerState,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .user_agent("tokenswitch-router/0.1 market-notifications")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?;
    let worker = format!("market-notify-{}", Uuid::new_v4());
    let started = tokio::time::Instant::now();
    let mut interval = tokio::time::interval(Duration::from_secs(10));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reminders = tokio::time::interval(Duration::from_secs(3_600));
    reminders.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut accounts = share_account::Monitor::default();
    let mut consoles = client_console::Monitor::default();
    let mut access = share_access::Monitor::default();
    let mut quotas = account_quota::Monitor::default();
    let mut free = share_access::Monitor::default();
    let mut free_checks = tokio::time::interval(Duration::from_secs(600));
    free_checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut digests = tokio::time::interval(Duration::from_secs(60));
    digests.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = free_checks.tick() => {
                let conn = state.store.conn.lock().await;
                if free.tick_free(&conn, Utc::now()).is_err() {
                    tracing::warn!("free Share notice check deferred");
                }
            }
            _ = digests.tick() => {
                let online = state.proxy.active_subdomains().await;
                let conn = state.store.conn.lock().await;
                let result = conn.transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_error("begin service digest queue"))
                    .and_then(|tx| {
                        safety::queue_digests_tx(&tx, &Utc::now().to_rfc3339(), &state.config.service_notice_limits)?;
                        tx.commit().map_err(db_error("commit service digests"))
                    });
                if result.is_err() { tracing::warn!("service digest queue deferred"); }
                if accounts.tick(&conn, Utc::now()).is_err() {
                    tracing::warn!("Share account notice check deferred");
                }
                if consoles.tick(&conn, Utc::now(), client_console::excluded_owner(&state.config)).is_err() {
                    tracing::warn!("Client console notice check deferred");
                }
                if access.tick(&conn, Utc::now()).is_err() {
                    tracing::warn!("Share access notice check deferred");
                }
                if quotas.tick(&conn, Utc::now(), &online).is_err() {
                    tracing::warn!("Share account quota check deferred");
                }
            }
            _ = reminders.tick() => {
                let conn = state.store.conn.lock().await;
                let result = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_error("begin funding reminders"))
                    .and_then(|tx| {
                        let queued = crate::market_platform_contracts::queue_funding_reminders_tx(&tx, Utc::now())?;
                        tx.commit().map_err(db_error("commit funding reminders"))?;
                        Ok(queued)
                    });
                if result.is_err() {
                    tracing::warn!("market funding reminders deferred");
                }
                drop(conn);
                if let Err(error) = crate::market_provider_finance::queue_weekly_income(&state, Utc::now()).await {
                    tracing::warn!(%error, "weekly seller income pass deferred");
                }
            }
            _ = interval.tick() => {
                // Claim immediately before I/O. A batch of 25 serial deliveries
                // used to outlive the lease of the later events in the batch.
                for _ in 0..BATCH {
                    if *shutdown.borrow() { break; }
                    let now = Utc::now().to_rfc3339();
                    let claimed = {
                        let conn = state.store.conn.lock().await;
                        // A warning queued before a restart needs the same
                        // reconnect grace as a fresh scan. Other mail can go out.
                        let ready = crate::share_daily::listing_expiring::ready(&state.config, started.elapsed());
                        claim_ready_tx(&conn, &worker, &now, ready)
                    };
                    let item = match claimed {
                        Ok(mut claimed) if !claimed.is_empty() => claimed.remove(0),
                        Ok(_) => break,
                        Err(_) => {
                            tracing::warn!("market notification queue unavailable");
                            break;
                        }
                    };
                    let result = delivery::deliver(&state, &http, &item).await;
                    let conn = state.store.conn.lock().await;
                    if finish_tx(&conn, &item, &result, &Utc::now().to_rfc3339()).is_err() {
                        tracing::warn!("market notification result could not be recorded");
                    }
                }
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { break; }
            }
        }
    }
    Ok(())
}

pub async fn run_tracking_service(
    state: ServerState,
    shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    tracking::run_service(state, shutdown).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        crate::test_support::database().expect("copy notification schema")
    }

    #[test]
    fn voucher_seller_notices_follow_the_current_suspension() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE market_voucher_seller_suspensions(user_id TEXT,suspended INTEGER);
            INSERT INTO market_voucher_seller_suspensions VALUES('seller',1);",
        )
        .unwrap();
        let mut item = Claimed {
            id: "notice".into(),
            recipient_user_id: "seller".into(),
            event_kind: "voucher_seller_changed".into(),
            payload: json!({"suspended":true}),
            attempts: 1,
        };
        let time = "2026-12-30T09:00:00Z";
        assert!(voucher_seller_notice_current_tx(&c, &item, time).unwrap());
        let (_, text) = render(&item, "https://router.example");
        assert!(text.contains("卡密出售已暂停"));
        assert!(text.ends_with("/vouchers/?view=selling"));
        c.execute(
            "UPDATE market_voucher_seller_suspensions SET suspended=0",
            [],
        )
        .unwrap();
        assert!(!voucher_seller_notice_current_tx(&c, &item, time).unwrap());
        item.payload = json!({"suspended":false});
        assert!(voucher_seller_notice_current_tx(&c, &item, time).unwrap());
        let (_, text) = render(&item, "https://router.example");
        assert!(text.contains("已恢复"));
    }

    #[test]
    fn mandatory_finance_hold_uses_wallet_and_state_copy_on_both_channels() {
        assert!(kind("finance_hold").unwrap().mandatory);
        for (state, title) in [
            ("started", "你的账户正在核对账目"),
            ("earnings", "你的收入正在核对账目"),
            ("ended", "核对完成，账户已恢复"),
        ] {
            let item = Claimed {
                id: state.into(),
                recipient_user_id: "u".into(),
                event_kind: "finance_hold".into(),
                payload: json!({"state":state}),
                attempts: 1,
            };
            assert_eq!(delivery::purpose(&item), Some("finance_hold"));
            if state != "ended" {
                let copy = localized_copy("finance_hold", &item.payload).unwrap();
                let field = if state == "started" {
                    "account"
                } else {
                    "earnings"
                };
                for (catalog, text) in [
                    (
                        include_str!("../frontend/lib/i18n-catalogs/zh-CN/market.ts"),
                        copy.zh,
                    ),
                    (
                        include_str!("../frontend/lib/i18n-catalogs/en/market.ts"),
                        copy.en,
                    ),
                ] {
                    assert!(catalog.contains(&format!(r#""marketWallet.hold.{field}": "{text}""#)));
                }
            }
            let dashboard = "https://example.test/";
            let (_, telegram) = render(&item, dashboard);
            let (_, text, html) = render_email(&item, dashboard);
            for body in [telegram, text, html] {
                assert!(
                    body.contains(title) && body.contains("/account/wallet/"),
                    "{state}"
                );
            }
        }
    }

    #[test]
    fn enqueue_is_idempotent_and_rejects_unknown_kinds() {
        let conn = memory();
        for _ in 0..2 {
            enqueue_user_notification_tx(
                &conn,
                "buyer",
                "buyer-1",
                "topup_credited",
                "topup",
                "order-1",
                "topup_credited:order-1",
                json!({ "amountMinor": 2000 }),
                "2026-10-21T00:00:00Z",
            )
            .unwrap();
        }
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_notification_outbox",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert!(
            enqueue_user_notification_tx(
                &conn,
                "buyer",
                "buyer-1",
                "nope",
                "topup",
                "o",
                "k",
                json!({}),
                "2026-10-21T00:00:00Z"
            )
            .is_err()
        );
        let feed = feed_tx(&conn, "buyer-1", None).unwrap();
        assert_eq!(feed.unread, 1);
        assert_eq!(feed.items[0].event_kind, "topup_credited");
        assert!(feed_tx(&conn, "buyer-2", None).unwrap().items.is_empty());
    }

    #[test]
    fn token_balance_telegram_copy_distinguishes_low_from_out() {
        let item = |kind: &str| Claimed {
            id: "notice".into(),
            recipient_user_id: "buyer".into(),
            event_kind: kind.into(),
            payload: json!({
                "availableUnits":"17280000",
                "perDayUnits":"8640000",
                "hoursLeft":12
            }),
            attempts: 0,
        };
        let (_, low) = render(&item("token_balance_low"), "https://router.example");
        let (_, out) = render(&item("token_balance_out"), "https://router.example");
        assert!(low.contains("按最近用量撑不到一天。用完后新请求会被拒绝。"));
        assert!(
            low.contains("may run out within a day; new requests are refused when it is gone.")
        );
        assert!(!low.contains("新请求正在被拒绝"));
        assert!(!low.contains("being refused"));
        assert!(out.contains("余额不足 $0.10，新请求正在被拒绝。充值后自动恢复，Key 不用换。"));
        assert!(out.contains("new requests are being refused"));
        assert_ne!(low, out);
    }

    #[test]
    fn a_balance_notice_names_the_cheaper_subscription_only_when_there_is_one() {
        let mut item = Claimed {
            id: "notice".into(),
            recipient_user_id: "buyer".into(),
            event_kind: "token_balance_low".into(),
            payload: json!({"availableUnits": "17280000", "perDayUnits": "8640000"}),
            attempts: 0,
        };
        let plain = render(&item, "https://router.example");
        item.payload["planAdvice"] = Value::Null;
        assert_eq!(plain, render(&item, "https://router.example"));
        item.payload["planAdvice"] = json!({"family": "openai", "days": 14, "dailyUsd": 30,
            "offerId": "sdo_1", "tokenUnits": "277344000", "savingUnits": "360000000"});
        let (_, text) = render(&item, "https://router.example/");
        let zh = "最近 14 天 ChatGPT 按量花了 $32.10；换成每天 $30 的包月，30 天约省 $41。";
        let link = "https://router.example/share-market/?offer=sdo_1&dailyUsd=30";
        assert!(text.contains(zh) && text.contains(link), "{text}");
        assert!(text.ends_with(plain.1.rsplit("\n\n").next().unwrap()));
        let (_, html, text) = email::render(&item, "https://router.example");
        assert!(
            text.contains(zh) && html.contains(zh) && html.contains("offer=sdo_1&amp;dailyUsd=30")
        );
        assert!(text.find("/account/wallet/").unwrap() < text.find(link).unwrap());
    }

    #[test]
    fn owner_signals_reuse_the_operator_alert_outbox() {
        let conn = memory();
        owner_signal_tx(
            &conn,
            "finance_critical_case",
            "wallet",
            "user-1",
            json!({}),
            "2026-10-21T00:00:00Z",
            false,
        )
        .unwrap();
        let (kind, severity): (String, String) = conn
            .query_row(
                "SELECT kind, severity FROM operator_alert_signal_outbox",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "market_finance_critical_case");
        assert_eq!(severity, "critical");
    }
}
