//! Read the complete set before taking a main-database connection. The
//! dashboard's active page is capped and includes handled incidents.
use super::*;
use crate::notification_kinds::{NoticeLevel, alert_level};
use serde_json::{Value, json};

pub(crate) const WAITING_FOR_MONEY: &[&str] = &[
    "market_share_daily_claim",
    "market_token_dispute",
    "market_token_review_due",
    "market_voucher_dispute",
    "market_client_compensation_dispute",
    "market_client_compensation_dispute_overdue",
    "market_topup_payment_reported",
    "market_topup_review_stale",
    "market_gateway_orphan_paid_order",
    "market_share_termination_finance_pending",
];

pub(crate) struct OwnerAlert {
    pub id: String,
    pub entry: Value,
    action: bool,
}

impl AlertStore {
    pub(crate) async fn owner_alerts(
        &self,
        now: i64,
        policy: AlertDeliveryPolicy,
        only_ids: Option<String>,
    ) -> Result<Vec<OwnerAlert>, AppError> {
        if !policy.enabled {
            return Ok(Vec::new());
        }
        let store = self.clone();
        spawn_blocking(move || {
            let conn = store.open()?;
            let err = |e| AppError::Internal(format!("read undelivered alerts: {e}"));
            let mut query = conn.prepare(&format!(
                "SELECT {INCIDENT_COLUMNS} FROM alert_incidents i
                 WHERE status='firing' AND resolved_at IS NULL
                   AND started_at<=CASE WHEN kind=?3 THEN ?4 ELSE ?1 END
                   AND kind!='platform_email_failing'
                   AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2)))
                   AND NOT EXISTS (
                     SELECT 1 FROM alert_transitions t JOIN alert_deliveries d ON d.transition_id=t.id
                     WHERE t.incident_id=i.id AND d.channel IN ('telegram','bark') AND d.status='sent'
                   )
                 ORDER BY started_at, id"
            )).map_err(err)?;
            // Peer outages already had three minutes of confirmation. Include
            // them in the next fallback pass if neither IM channel delivered.
            let rows = query.query_map(params![now - 600, only_ids, PEER_KIND, now], map_incident_row).map_err(err)?;
            let mut alerts = Vec::new();
            for row in rows {
                let i = row.map_err(err)?;
                let level = alert_level(&i.kind, &i.severity);
                let action = level == NoticeLevel::Action;
                if !action && !WAITING_FOR_MONEY.contains(&i.kind.as_str()) {
                    continue;
                }
                if !policy.channels.is_empty() && !policy.channels.iter()
                    .any(|c| level.meets(NoticeLevel::parse(&c.min_severity))) {
                    continue;
                }
                alerts.push(OwnerAlert { entry: entry(&i, now), id: i.id, action });
            }
            alerts.sort_by_key(|a| !a.action);
            Ok(alerts)
        }).await.map_err(|e| AppError::Internal(format!("read owner alerts task: {e}")))?
    }
}

fn entry(i: &StoredIncident, now: i64) -> Value {
    let path = alert_path(
        &i.id,
        &i.kind,
        "firing",
        &i.entity_kind,
        i.entity_id.as_deref(),
        &i.details,
    );
    // Never persist the raw signal, producer summary, or user-supplied evidence
    // in a digest. Use the registry's fallback when a safe fact is unavailable.
    let mut facts = i.details.clone();
    if let Some(fields) = facts.as_object_mut() {
        fields.remove("summary");
        for key in ["orderId", "shareId"] {
            if fields
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|v| crate::metrics::alert_label(v).is_none())
            {
                fields.remove(key);
            }
        }
    }
    let mut copy = crate::notification_compose::alert_copy(&i.kind, &i.title, "firing", &facts);
    crate::notification_compose::reminder_summary(&mut copy, (now - i.started_at) as u64, None);
    json!({"id":i.id, "title":format!("{} / {}", copy.title_zh, copy.title_en),
        "zh":copy.summary_zh, "en":copy.summary_en, "path":path})
}
