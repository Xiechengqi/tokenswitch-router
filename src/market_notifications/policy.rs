//! Live-state checks run before retrying instructions. Historical receipts
//! remain facts; stale requests for action must never be resurrected by mail.
use super::*;

pub(super) async fn supply_live(state: &ServerState, item: &Claimed) -> Result<bool, AppError> {
    if item.event_kind == "token_price_blocked" {
        return crate::token_market::price_notices::blocked_live(
            state,
            &item.recipient_user_id,
            &item.payload,
        )
        .await;
    }
    if !item.event_kind.starts_with("token_listing_") {
        return Ok(true);
    }
    crate::token_market::listing_notices::live(state, &item.recipient_user_id, &item.payload).await
}

pub(super) fn current_listings_tx(
    conn: &Connection,
    item: &Claimed,
    ts: i64,
    runtime: Option<(&crate::config::Config, &[String])>,
) -> Result<Option<Value>, AppError> {
    let current = match item.event_kind.as_str() {
        // A refund remains a fact even if a later order succeeded.
        "share_daily_order_failed" => {
            return Ok(
                (item.payload["role"] == "provider" && item.payload["shareId"].is_string())
                    .then(|| item.payload.clone()),
            );
        }
        "share_daily_order_waiting" => crate::share_daily::starts::current_tx,
        "share_daily_ending" => crate::share_daily::ending::current_tx,
        "share_listing_expiring" => {
            return crate::share_daily::listing_expiring::current_tx(
                conn,
                &item.recipient_user_id,
                &item.payload,
                ts,
                runtime,
            );
        }
        "share_daily_listing_idle" => crate::share_daily::listing_notices::current_tx,
        _ => return Ok(None),
    };
    current(conn, &item.recipient_user_id, &item.payload, ts)
}

pub(super) fn token_open(c: &Connection, user: &str, event: &str, p: &Value) -> Option<bool> {
    if !matches!(
        event,
        "token_balance_low"
            | "token_balance_out"
            | "token_key_limit_low"
            | "token_key_limit_used"
            | "token_price_blocked"
            | "token_price_up"
    ) || (event == "token_price_up" && p.get("official").is_some())
    {
        return Some(true);
    }
    crate::token_market::buyer_open_tx(c, user).ok()
}

// One indexed lookup per batch, preserving the order in the notice snapshot.
pub(super) fn current_exits_tx(
    conn: &Connection,
    user: &str,
    items: &[Value],
) -> Result<Vec<Value>, AppError> {
    let ids: Vec<_> = items
        .iter()
        .filter_map(|p| p["subscriptionId"].as_str())
        .collect();
    let mut query = conn.prepare(
        "SELECT id FROM share_daily_subscriptions WHERE id IN (SELECT value FROM json_each(?1))
         AND buyer_user_id=?2 AND status='active' AND exit_notice_ms IS NOT NULL",
    )?;
    let live = query
        .query_map(params![json!(ids).to_string(), user], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<std::collections::HashSet<_>, _>>()?;
    Ok(items
        .iter()
        .filter(|p| {
            p["subscriptionId"]
                .as_str()
                .is_some_and(|id| live.contains(id))
        })
        .cloned()
        .collect())
}

pub(super) fn notice_current_tx(
    conn: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<bool, AppError> {
    if item.event_kind == "chat_reply" {
        return Ok(chat_reply::current_tx(conn, item, time)?.is_some());
    }
    if share_access::is_notice(item) {
        return Ok(share_access::current_tx(conn, item, time)?.is_some());
    }
    if item.event_kind == "client_console_down" {
        return Ok(client_console::current_tx(conn, item, time, None)?.is_some());
    }
    if item.event_kind == "share_account_failed" {
        return Ok(share_account::current_tx(conn, item, time)?.is_some());
    }
    if account_quota::is_notice(&item.event_kind) {
        return Ok(account_quota::current_tx(conn, item, time, None)?.is_some());
    }
    if item.event_kind == "owner_alert" {
        return Ok(!owner_alert::current_tx(conn, item, time)?.is_empty());
    }
    if matches!(
        item.event_kind.as_str(),
        "token_claim" | "share_daily_claim"
    ) && matches!(item.payload["stage"].as_str(), Some("opened" | "reminder"))
    {
        let now = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid reminder time".into()))?
            .timestamp_millis();
        return Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM market_claim_feedback
            WHERE market=?1 AND claim_id=?2 AND seller=?3 AND closed_ms IS NULL AND response='waiting'
            AND deadline_ms>?4 AND notified=?5)",
            params![if item.event_kind=="token_claim" {"token"} else {"share"},item.payload["claimId"].as_str(),
            item.recipient_user_id,now,if item.payload["stage"]=="reminder"{2}else{1}],|r|r.get(0))?);
    }
    if item.event_kind == "usage_high" {
        return Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM usage_comparisons u
            WHERE u.episode=?1 AND ((?2='provider' AND u.seller=?3) OR (?2='buyer' AND EXISTS (
                SELECT 1 FROM share_daily_subscriptions s WHERE s.id=?4 AND s.buyer_user_id=?3
                AND s.share_id=u.source AND s.provider_user_id=u.seller AND s.status='active'))))",
            params![
                item.payload["episode"].as_str(),
                item.payload["role"].as_str(),
                item.recipient_user_id,
                item.payload["subscriptionId"].as_str()
            ],
            |r| r.get(0),
        )?);
    }
    if item.event_kind == "login_password_changed" {
        return Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND auth_version=?2)",
            params![item.recipient_user_id, item.payload["authVersion"].as_i64()],
            |r| r.get(0),
        )?);
    }
    if item.event_kind == "secret_exposed" {
        return Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE id=?1
             AND recipient_user_id=?2 AND delivered_channels IS NOT 'superseded'
             AND json_extract(payload_json,'$.items')=json_extract(?3,'$.items'))",
            params![item.id, item.recipient_user_id, item.payload.to_string()],
            |r| r.get(0),
        )?);
    }
    let field = |key: &str| item.payload.get(key).and_then(Value::as_str);
    if item.event_kind == "token_source_expiring" {
        let at = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid verification reminder time".into()))?;
        return Ok(crate::token_market::admission::expiry::current_tx(
            conn,
            &item.recipient_user_id,
            &item.payload,
            at.timestamp_millis(),
        )?
        .is_some());
    }
    if item.event_kind.starts_with("token_listing_") {
        return crate::token_market::listing_notices::current_tx(
            conn,
            &item.recipient_user_id,
            &item.event_kind,
            &item.payload,
        );
    }
    if token_open(
        conn,
        &item.recipient_user_id,
        &item.event_kind,
        &item.payload,
    ) == Some(false)
    {
        return Ok(false);
    }
    if item.event_kind.starts_with("token_balance_") {
        let at = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid token balance notice time".into()))?;
        return crate::token_market::spend::notice_balance_current_tx(
            conn,
            &item.recipient_user_id,
            &item.event_kind,
            at.timestamp_millis(),
        );
    }
    if item.event_kind.starts_with("token_price_") {
        let at = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid token price notice time".into()))?;
        return crate::token_market::price_notices::current_tx(
            conn,
            &item.recipient_user_id,
            &item.payload,
            at.timestamp_millis(),
        );
    }
    if item.event_kind.starts_with("token_key_limit_") {
        let at = DateTime::parse_from_rfc3339(time)
            .map_err(|_| AppError::Internal("invalid token key notice time".into()))?;
        return crate::token_market::spend::notice_key_current_tx(
            conn,
            &item.event_kind,
            field("keyId").unwrap_or(""),
            field("limitUnits"),
            field("periodStart"),
            at.timestamp_millis(),
        );
    }
    match item.event_kind.as_str() {
        "market_sold" if field("market") == Some("client") => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE id=?1 AND seller_id=?2
             AND state='active' AND cutoff_at IS NULL AND released_at IS NULL)",
            params![field("notificationObjectId"),item.recipient_user_id],|r|r.get(0))
            .map_err(db_error("recheck rented Client")),
        "service_status_summary" => conn.query_row("SELECT EXISTS(SELECT 1 FROM market_notification_service_digests
            WHERE user_id=?1 AND queued_version=?2)",
            params![item.recipient_user_id,item.payload.get("digestVersion").and_then(Value::as_i64)],|r|r.get(0))
            .map_err(db_error("recheck service status digest")),
        "voucher_order_updated" => conn.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM market_voucher_orders o JOIN users u ON u.id=?2
             WHERE o.id=?1 AND o.state=?3 AND u.status='active' AND u.email_verified_at IS NOT NULL
               AND ((?5='buyer' AND o.buyer=u.id) OR (?5='seller' AND o.seller=u.id)
                    OR (?5='handler' AND u.id NOT IN(o.buyer,o.seller)
                        AND (o.state='disputed' OR o.late_state='open' OR ?6='appealed'
                            OR (o.state='delivered' AND ?6 IN ('reversed','note')))
                        AND EXISTS(SELECT 1 FROM market_voucher_dispute_handlers h WHERE h.user_id=u.id AND h.enabled=1)))
               AND (?6!='asked' OR (?5 IN ('buyer','seller') AND (o.state IN ('disputed','delivered') OR o.late_state='open')))
               AND (?6 NOT IN ('reversed','reversalConfirmed','reversalDismissed','reversalSettled') OR o.state='delivered')
               AND (o.state!='delivered' OR CASE WHEN ?6 IN ('reversed','asked','note')
                    THEN {} IS NOT NULL ELSE o.version=?7 END)
               AND (?6 NOT IN ('appealed','upheld') OR (o.version=?7 AND {} IS NOT NULL))
               AND (?6!='reminder' OR (o.state='paid' AND ?5='seller'))
               AND (?6!='overdue' OR (o.state='paid' AND ?5 IN ('buyer','seller')))
               AND (?6!='withdrawn' OR (o.state='cancelled' AND ?5='seller' AND o.late_state IS NULL))
               AND (?6!='paymentReminder' OR (o.state='awaiting_payment' AND ?5='buyer'))
               AND (?6!='expired' OR (o.state='expired' AND ?5='buyer' AND o.late_state IS NULL
                    AND julianday(?4)<=julianday(o.deadline,'+1 day')
                    AND NOT EXISTS(SELECT 1 FROM market_voucher_orders r WHERE r.reopened_from=o.id)))
               AND (?6!='reopened' OR (o.state='paid' AND ?5='seller' AND o.reopened_from IS NOT NULL))
               AND (?6 NOT IN('late','lateClosed') OR o.late_state=CASE WHEN ?6='late' THEN 'open' ELSE 'closed' END)
               AND (?6 NOT IN('falsePayment','clearRestriction') OR o.version=?7)
               AND (o.state!='awaiting_payment' OR julianday(o.deadline)>julianday(?4)))",
                crate::market_vouchers::open_reversal_sql("o.id"), crate::market_vouchers::restriction_sql()),
            params![field("orderId"), item.recipient_user_id, field("status"), time,
                field("role"), field("action"), item.payload.get("version").and_then(Value::as_i64)],
            |row| row.get(0),
        ).map_err(db_error("verify voucher order notice")),
        "voucher_seller_changed" => super::voucher_seller_notice_current_tx(conn, item, time),
        "wallet_transfer_return_requested" => conn.query_row("SELECT EXISTS(SELECT 1 FROM market_transfer_returns r JOIN market_wallet_transfers t ON t.id=r.transfer_id WHERE r.id=?1 AND r.status='requested' AND t.recipient_user_id=?2)",params![field("returnId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck return request")),
        "topup_refunded" | "topup_closed_unpaid" if field("channel") == Some("perpay") => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders t JOIN market_perpay_decisions d ON d.order_id=t.id
             WHERE t.id=?1 AND t.user_id=?2 AND t.credited_journal_id IS NULL
             AND ?3=?4 || ':perpay:' || t.id AND d.amount_minor IS NULL
             AND ((?4='topup_refunded' AND t.status='expired' AND t.refunded_at IS NOT NULL
                   AND d.action='refund' AND d.evidence=?5)
               OR (?4='topup_closed_unpaid' AND t.status='cancelled' AND d.action='resolve')))",
            params![field("orderId"), item.recipient_user_id, field("notificationEventKey"),item.event_kind,field("reference")], |r|r.get(0))
            .map_err(db_error("recheck Alipay review notice")),
        "topup_refunded" if field("channel") == Some("dujiaopay") => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders WHERE id=?1 AND user_id=?2
             AND status='expired' AND refunded_at IS NOT NULL AND refund_reference=?3
             AND ?4='topup_refunded:dujiaopay:' || id)",
            params![field("orderId"), item.recipient_user_id, field("reference"), field("notificationEventKey")], |r|r.get(0))
            .map_err(db_error("recheck returned chain payment")),
        "topup_duplicate_payment" | "topup_refunded" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders o JOIN market_binance_pay_transfers t ON t.order_id=o.id
             WHERE o.id=?1 AND o.user_id=?2 AND ?3=?4 || ':' || t.account_id || ':' || t.binance_order_id
             AND ((?4='topup_refunded' AND t.outcome='refunded')
               OR (?4='topup_duplicate_payment' AND t.status='review' AND t.review_reason='binance_duplicate_payment')))",
            params![field("orderId"),item.recipient_user_id,field("notificationEventKey"),item.event_kind], |r|r.get(0))
            .map_err(db_error("recheck Binance Pay transfer notice")),
        "topup_credited" | "topup_credited_received" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders t JOIN market_completed_topup_evidence e ON e.id=t.id WHERE t.id=?1 AND t.user_id=?2 AND t.status='credited')",
            params![field("orderId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck top-up receipt")),
        "topup_payment_not_found" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders t WHERE t.id=?1 AND t.user_id=?2
             AND t.payment_report_result='not_found' AND t.payment_report_count=?3
             AND t.status!='credited' AND t.refunded_at IS NULL
             AND NOT EXISTS(SELECT 1 FROM market_topup_orders WHERE corrects_order_id=t.id))",
            params![field("orderId"),item.recipient_user_id,item.payload["reportCount"].as_i64()],|r|r.get(0))
            .map_err(db_error("recheck payment report decision")),
        "topup_review_required" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_topup_orders t
                JOIN market_finance_reconciliation_cases c ON c.object_kind='topup' AND c.object_id=t.id AND c.status='open'
                WHERE t.id=?1 AND t.user_id=?2 AND t.status='review_required'
                AND (?3 IS NULL OR c.id=?3)
                AND NOT(c.code='topup_verification_failed' AND COALESCE(c.detail_code,'') IN
                    ('gateway_lookup_failed','gateway_status_unknown','create_result_unknown','gateway_unavailable','paid_confirmations_low')))",
            params![field("orderId"),item.recipient_user_id,field("reviewCaseId")],|r|r.get(0)).map_err(db_error("recheck payment review notice")),
        "wallet_low_runway" | "renewal_upcoming_shortfall" => {
            let Some(id)=field("contractId") else{return Ok(false);};
            let at=DateTime::parse_from_rfc3339(time).map_err(|_|AppError::Internal("invalid reminder time".into()))?.with_timezone(&Utc);
            if let Some(lease) = field("leaseId") {
                if crate::online_client_market::price_changes::funding_version_tx(conn,id)?.as_deref()!=field("priceVersion")
                    || !conn.query_row("SELECT EXISTS(SELECT 1 FROM online_client_leases r
                        JOIN market_platform_contracts c ON c.product_kind='client_host' AND c.product_ref=r.id
                        WHERE r.id=?1 AND c.id=?2 AND r.buyer_id=?3 AND r.state='active' AND r.cutoff_at IS NULL
                          AND r.released_at IS NULL AND (c.status='trialing')=?4)",
                        params![lease,id,item.recipient_user_id,field("trialWindow").is_some()],|r|r.get::<_,bool>(0))? {
                    return Ok(false);
                }
                if field("trialWindow")==Some("72h") || field("notificationEventKey").is_some_and(|key|key.contains(":72h")) {
                    if field("renewsAt").and_then(|v| DateTime::parse_from_rfc3339(v).ok()).is_none_or(|end|end<=at+chrono::Duration::hours(24)){return Ok(false);}
                }
            }
            crate::market_platform_contracts::funding_notice_current_tx(conn,&item.recipient_user_id,id,&item.event_kind,field("renewsAt"),at)
        }
        "market_alert_matched" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_alerts WHERE id=?1 AND user_id=?2 AND status='notified')",
            params![field("alertId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck market alert notice")),
        "market_access_requested" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_access_requests WHERE id=?1 AND supplier_user_id=?2 AND status='requested')",
            params![field("requestId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck market access request notice")),
        "market_access_approved" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_access_requests WHERE id=?1 AND buyer_user_id=?2
              AND (status='approved' OR (status='cancelled' AND resolution_reason='access_policy_opened')))",
            params![field("requestId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck market access approval notice")),
        "market_access_rejected" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_access_requests WHERE id=?1 AND buyer_user_id=?2 AND status='rejected')",
            params![field("requestId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck market access rejection notice")),
        "client_price_increase" | "client_price_changed" => {
            let at=DateTime::parse_from_rfc3339(time).map_err(|_|AppError::Internal("invalid price notice time".into()))?;
            crate::online_client_market::price_changes::current_tx(conn,&item.recipient_user_id,&item.payload,at.timestamp())
        }
        "client_lease_changed" => {
            let at = DateTime::parse_from_rfc3339(time).map_err(|_| AppError::Internal("invalid Client notice time".into()))?;
            crate::online_client_market::changes::current_tx(conn, &item.recipient_user_id, &item.payload, at.timestamp())
        }
        "client_lease_down" | "client_lease_back" | "client_lease_exit_free" => {
            let at = DateTime::parse_from_rfc3339(time).map_err(|_| AppError::Internal("invalid Client notice time".into()))?;
            crate::online_client_market::outage::current_tx(conn, &item.recipient_user_id, &item.event_kind, &item.payload, at.timestamp())
        }
        "client_lease_expiring" => {
            let at = DateTime::parse_from_rfc3339(time).map_err(|_| AppError::Internal("invalid reminder time".into()))?;
            crate::online_client_market::expiry::current_tx(conn, at.timestamp(), &item.recipient_user_id, &item.payload)
        }
        "client_ai_unreachable" => {
            use crate::online_client_market::ai_reach;
            let (Some(lease), Some(services), Some(since)) = (
                field("notificationObjectId"), field("services"),
                field("notificationTime").and_then(|t| DateTime::parse_from_rfc3339(t).ok()),
            ) else { return Ok(false) };
            let now = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid Client notice time".into()))?.timestamp();
            let check = conn.query_row(
                "SELECT l.check_json FROM online_client_leases r JOIN online_client_listings l USING(installation_id)
                 WHERE r.id=?1 AND r.buyer_id=?2 AND r.state IN ('starting','active')
                   AND r.released_at IS NULL AND r.cutoff_at IS NULL AND r.grant_until>?3",
                params![lease, item.recipient_user_id, now], |r| r.get::<_,Option<String>>(0),
            ).optional().map_err(db_error("recheck Client AI notice"))?.flatten();
            Ok(!services.is_empty() && ai_reach::blocked_since(&ai_reach::stored(check), since.timestamp(), now) == services)
        }
        "market_maintenance" => {
            let at=DateTime::parse_from_rfc3339(time).map_err(|_|AppError::Internal("invalid maintenance time".into()))?;
            crate::share_daily::maintenance::current_tx(conn,&item.recipient_user_id,&item.payload,at.timestamp_millis())
        }
        "share_pool_reached" => {
            let now = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid pool notice time".into()))?;
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM share_daily_pools WHERE id=?1 AND status='reached' AND bind_by_ms>?2)",
                params![field("poolId"), now.timestamp_millis()], |r| r.get(0),
            )?)
        }
        "share_daily_ended" if item.payload["trial"] == true => Ok(conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM share_daily_subscriptions
             WHERE buyer_user_id=?1 AND share_id=?2 AND kind='paid' AND status!='ended')",
            params![item.recipient_user_id, field("shareId")], |r| r.get(0),
        )?),
        "share_daily_exit_available" => {
            let parts = item.payload["items"].as_array().map_or(std::slice::from_ref(&item.payload), Vec::as_slice);
            Ok(!current_exits_tx(conn, &item.recipient_user_id, parts)?.is_empty())
        }
        "share_daily_declined" => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions s JOIN share_daily_offers o ON o.id=s.offer_id
             WHERE s.id=?1 AND s.buyer_user_id=?2 AND s.status IN ('pending','active')
             AND (s.seller_declined=1 OR o.status='closed')=?3)",
            params![field("subscriptionId"), item.recipient_user_id, item.payload["declined"].as_bool()],
            |r| r.get(0),
        )?),
        "share_daily_self_use" => {
            let now = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid own use notice time".into()))?;
            Ok(item.payload["day"].as_i64() == Some(now.timestamp_millis().div_euclid(86_400_000)))
        }
        "share_daily_changed" => {
            let at = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid change notice time".into()))?;
            crate::share_daily::content_notices::current_tx(conn,&item.recipient_user_id,&item.payload,at.timestamp_millis())
        }
        "share_daily_listing_idle" | "share_daily_ending" | "share_listing_expiring" | "share_daily_order_failed" | "share_daily_order_waiting" => {
            let at = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid listing notice time".into()))?;
            Ok(current_listings_tx(conn, item, at.timestamp_millis(), None)?.is_some())
        }
        "share_daily_renewal" | "share_daily_renewal_short" | "share_daily_paused" => {
            let at = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid daily renewal notice time".into()))?;
            crate::share_daily::renewal_plan::current_tx(conn, &item.recipient_user_id,
                &item.event_kind, &item.payload, at.timestamp_millis())
        }
        "share_daily_down" | "share_daily_back" => crate::share_daily::outage_notices::current_tx(
            conn, &item.recipient_user_id, &item.event_kind, &item.payload,
        ),
        "share_daily_quota_low" | "share_daily_quota_used" => {
            let (Some(id), Some(day), Some(daily)) = (
                field("subscriptionId"),
                item.payload.get("day").and_then(Value::as_i64),
                item.payload.get("dailyUsd").and_then(Value::as_i64),
            ) else {
                return Ok(false);
            };
            let at = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AppError::Internal("invalid daily quota notice time".into()))?;
            if day != at.timestamp_millis().div_euclid(86_400_000) {
                return Ok(false);
            }
            let row: Option<(String, i64)> = conn.query_row(
                "SELECT u.used_picos,s.current_daily_usd FROM share_daily_subscriptions s
                 JOIN share_daily_usage u ON u.subscription_id=s.id AND u.day=?3
                 WHERE s.id=?1 AND s.buyer_user_id=?2 AND s.kind='paid' AND s.whole=0
                   AND s.status='active' AND s.current_daily_usd=?4",
                params![id, item.recipient_user_id, day, daily],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional().map_err(db_error("recheck daily quota notice"))?;
            let Some((used, quota)) = row else {
                return Ok(false);
            };
            let Ok(used) = crate::share_value_pricing::unsigned_decimal(&used) else {
                return Ok(false);
            };
            let limit = i128::from(quota) * crate::share_value_pricing::PICOS_PER_USD;
            let full = limit > 0 && used >= limit;
            Ok(if item.event_kind == "share_daily_quota_used" {
                full
            } else {
                !full && limit > 0 && used >= limit * 4 / 5
            })
        }
        _ if share_access::is_rental_quota(item) => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM share_market_subscriptions WHERE id=?1 AND renter_user_id=?2 AND status='active_prepaid')",
            params![field("subscriptionId"),item.recipient_user_id],|r|r.get(0)).map_err(db_error("recheck Share quota notice")),
        "client_termination_settled" if field("reason")==Some("client_unreachable") && field("role")==Some("buyer") => {
            conn.query_row("SELECT EXISTS(SELECT 1 FROM client_market_terminations WHERE id=?1 AND installation_id=?2
                AND buyer_user_id=?3 AND reason='client_unreachable' AND status=?4)",
                params![field("terminationId"),field("leaseId"),item.recipient_user_id,field("status")],|r|r.get(0))
                .map_err(db_error("recheck unreachable Client receipt"))
        }
        "contract_suspended" | "contract_resumed" | "contract_terminating_soon" | "contract_terminated" => {
            if item.payload["leaseId"].is_string() {
                let at=DateTime::parse_from_rfc3339(time).map_err(|_|AppError::Internal("invalid Client notice time".into()))?.to_utc();
                if !crate::market_platform_contracts::client_contract_notice_current_tx(conn,&item.recipient_user_id,&item.payload,at)? {
                    return Ok(false);
                }
            }
            let expected=match item.event_kind.as_str() {"contract_resumed"=>"active","contract_terminated"=>"ended",_=>"suspended"};
            conn.query_row("SELECT EXISTS(SELECT 1 FROM market_platform_contracts WHERE id=?1 AND buyer_user_id=?2 AND status=?3
                AND (?4 NOT IN ('contract_suspended','contract_terminating_soon') OR ?5=?4||':'||id||':'||suspended_at)
                AND (?4!='contract_suspended' OR ?6 IS NULL OR ?6=suspended_at))",
                params![field("contractId"),item.recipient_user_id,expected,item.event_kind,field("notificationEventKey"),field("suspensionStartedAt")],|r|r.get(0)).map_err(db_error("recheck service notice"))
        }
        _ => Ok(true),
    }
}

/// Do not leave queued channel tasks behind when the business instruction has
/// become obsolete. An in-flight sender still owns its live lease; an expired
/// attempt with unknown acceptance must not be relabelled as never sent. A
/// queued retry can also be uncertain after losing the provider response.
pub(super) fn suppress_obsolete_deliveries_tx(
    conn: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<Option<DateTime<Utc>>, AppError> {
    conn.execute(
        "UPDATE market_notification_deliveries
         SET status = CASE WHEN first_attempt_at IS NOT NULL
                           THEN 'uncertain' ELSE 'suppressed' END,
             claim_token=NULL, claim_expires_at=NULL, last_error='superseded_business_state'
         WHERE event_id=?1 AND (status IN ('queued','blocked_config')
               OR (status='claimed' AND claim_expires_at<=?2))",
        params![item.id, time],
    )
    .map_err(db_error("suppress obsolete notification channels"))?;
    let lease: Option<String> = conn
        .query_row(
            "SELECT MIN(claim_expires_at) FROM market_notification_deliveries
             WHERE event_id=?1 AND status='claimed' AND claim_expires_at>?2",
            params![item.id, time],
            |r| r.get(0),
        )
        .map_err(db_error("read obsolete notification's live lease"))?;
    // Wait for a live sender's receipt before finalizing the aggregate event.
    // Otherwise a late successful send could be hidden under 'suppressed'.
    lease
        .map(|at| {
            DateTime::parse_from_rfc3339(&at)
                .map(|at| at.with_timezone(&Utc))
                .map_err(|_| AppError::Internal("invalid notification lease time".into()))
        })
        .transpose()
}

pub(super) fn related_count_tx(
    conn: &Connection,
    item: &Claimed,
    purpose: &str,
    time: &str,
) -> Result<usize, AppError> {
    let created = item
        .payload
        .get("notificationTime")
        .and_then(Value::as_str)
        .unwrap_or("");
    let rows = {
        let mut statement=conn.prepare("SELECT id,event_kind,payload_json,object_id FROM market_notification_outbox
            WHERE recipient_user_id=?1 AND
            ((?2='funding_summary' AND event_kind IN ('wallet_low_runway','renewal_upcoming_shortfall')
                AND json_extract(payload_json,'$.leaseId') IS NULL AND substr(created_at,1,10)=substr(?3,1,10))
            OR (?2='service_recovery_summary' AND event_kind='contract_resumed'
                AND json_extract(payload_json,'$.leaseId') IS NULL
                AND CAST(strftime('%s',created_at) AS INTEGER)/300=CAST(strftime('%s',?3) AS INTEGER)/300))")
            .map_err(db_error("prepare grouped notification"))?;
        statement
            .query_map(params![item.recipient_user_id, purpose, created], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(db_error("query grouped notification"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error("read grouped notification"))?
    };
    let mut contracts = std::collections::HashSet::new();
    for (id, kind, payload, contract) in rows {
        let other = Claimed {
            id,
            recipient_user_id: item.recipient_user_id.clone(),
            event_kind: kind,
            payload: serde_json::from_str(&payload).unwrap_or_else(|_| json!({})),
            attempts: 0,
        };
        if notice_current_tx(conn, &other, time)? && !recipient_tx(conn, &other)?.opted_out {
            contracts.insert(contract);
        }
    }
    Ok(contracts.len())
}
