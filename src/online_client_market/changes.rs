//! Egress protection is relative to this lease's checkout, not the previous IP.
//! Only hourly measurements advance evidence. Reads can expire it, never extend it.
use super::*;

pub(crate) const CHANGED: &str = "client_lease_changed";
pub(crate) const RESTORED: &str = "client_lease_restored";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Country {
    pub from: String,
    pub to: String,
    pub pending: bool,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
pub(crate) struct Status {
    pub country: Option<Country>,
    pub services: Vec<String>,
}

impl Status {
    fn present(self) -> Option<Self> {
        (self.country.is_some() || !self.services.is_empty()).then_some(self)
    }

    pub(crate) fn confirmed(mut self) -> Option<Self> {
        self.country = self.country.filter(|c| !c.pending);
        self.present()
    }
}

// Keep the notice until a positive recovery, even across unknown observations.
#[derive(Default, Deserialize, Serialize)]
struct Block {
    since: Option<i64>,
    notified: Option<i64>,
}

#[derive(Default, Deserialize, Serialize)]
struct Checks {
    checked_at: i64,
    country: Option<Country>,
    country_notified: Option<i64>,
    ai: [Block; 2],
}

struct Lease {
    host: String,
    label: String,
    buyer: String,
    seller: String,
    ip: Option<String>,
    country: Option<String>,
    ai: Value,
    checks: Checks,
}

fn load(c: &Connection, lease: &str, now: i64) -> Result<Option<Lease>, AppError> {
    c.query_row(&format!(
        "SELECT r.installation_id,coalesce(r.host_label,r.alias),r.buyer_id,r.seller_id,
                r.original_egress_ip,r.original_country,r.original_ai_json,r.change_checks_json
         FROM online_client_leases r {LEASE_TERM_JOINS}
         WHERE r.id=?1 AND r.buyer_id!=r.seller_id AND r.state='active'
           AND r.activated_at<=?2 AND r.grant_until>?2 AND r.released_at IS NULL AND r.cutoff_at IS NULL
           AND (r.reclaim_cancelled_at IS NOT NULL OR r.reclaim_effective_at IS NULL OR r.reclaim_effective_at>?2)
           AND unixepoch(c.paid_started_at)<=?2 AND p.status='open' AND p.amount_units>0
           AND unixepoch(p.period_start)<=?2 AND unixepoch(p.period_end)>?2
           AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id)"
    ), params![lease,now], |r| Ok(Lease {
        host:r.get(0)?, label:r.get(1)?, buyer:r.get(2)?, seller:r.get(3)?,
        ip:r.get(4)?,country:r.get(5)?,
        ai:r.get::<_,Option<String>>(6)?.and_then(|s|serde_json::from_str(&s).ok()).unwrap_or_default(),
        checks:r.get::<_,Option<String>>(7)?.and_then(|s|serde_json::from_str(&s).ok()).unwrap_or_default(),
    })).optional().market()
}

impl Checks {
    fn status(&self, now: i64, notice: Option<i64>) -> Status {
        let country = self
            .country
            .clone()
            .filter(|_| notice.is_none() || self.country_notified == notice);
        let mut services = Vec::new();
        if ai_reach::recent(self.checked_at, now) {
            for ((_, name), block) in ai_reach::SERVICES.into_iter().zip(&self.ai) {
                if block
                    .since
                    .is_some_and(|start| self.checked_at - start >= outage::EXIT)
                    && (notice.is_none() || block.notified == notice)
                {
                    services.push(name.to_owned());
                }
            }
        }
        Status { country, services }
    }
}

pub(crate) fn status_tx(c: &Connection, lease: &str, now: i64) -> Result<Option<Status>, AppError> {
    Ok(load(c, lease, now)?.and_then(|l| l.checks.status(now, None).present()))
}

impl Lease {
    fn observe(
        &mut self,
        ip: &str,
        country: Option<&str>,
        report: &Value,
        now: i64,
    ) -> (Status, Status) {
        let s = &mut self.checks;
        let mut back = Status::default();
        if let (Some(original), Some(from), Some(to)) =
            (self.ip.as_deref(), self.country.as_deref(), country)
            && !from.is_empty()
            && !to.is_empty()
            && from != to
            && original != ip
        {
            let pending = s.country.as_ref().is_none_or(|last| {
                last.pending && now - s.checked_at < reconcile::EGRESS_RECHECK_SECS
            });
            s.country = Some(Country {
                from: from.into(),
                to: to.into(),
                pending,
            });
            if !pending {
                s.country_notified.get_or_insert(now);
            }
        } else {
            s.country = None;
            if let Some(from) = country
                && self.country.as_deref() == Some(from)
                && s.country_notified.take().is_some()
            {
                back.country = Some(Country {
                    from: from.into(),
                    to: from.into(),
                    pending: false,
                });
            }
        }
        for ((key, name), block) in ai_reach::SERVICES.into_iter().zip(&mut s.ai) {
            if self.ai[key] != "ok" {
                continue;
            }
            if !ai_reach::recent(s.checked_at, now) {
                block.since = None;
            }
            match report[key].as_str() {
                Some("blocked") => {
                    if now - *block.since.get_or_insert(now) >= outage::EXIT {
                        block.notified.get_or_insert(now);
                    }
                }
                Some("ok") => {
                    block.since = None;
                    if block.notified.take().is_some() {
                        back.services.push(name.into());
                    }
                }
                _ => block.since = None,
            }
        }
        s.checked_at = now;
        (s.status(now, Some(now)), back)
    }
}

pub(super) fn interrupt_tx(c: &Connection, lease: &str, now: i64) -> Result<(), AppError> {
    let Some(mut l) = load(c, lease, now)? else {
        return Ok(());
    };
    l.checks.country = l.checks.country.filter(|v| !v.pending);
    for block in &mut l.checks.ai {
        block.since = None;
    }
    save_tx(c, lease, &l.checks)
}

fn save_tx(c: &Connection, lease: &str, checks: &Checks) -> Result<(), AppError> {
    c.execute(
        "UPDATE online_client_leases SET change_checks_json=?2 WHERE id=?1",
        params![lease, json!(checks).to_string()],
    )
    .market()?;
    Ok(())
}

pub(super) fn observe_tx(
    c: &Connection,
    lease: &str,
    ip: &str,
    country: Option<&str>,
    report: &Value,
    now: i64,
) -> Result<(), AppError> {
    let Some(mut l) = load(c, lease, now)? else {
        return Ok(());
    };
    let (changed, back) = l.observe(ip, country, report, now);
    save_tx(c, lease, &l.checks)?;
    for (event, status) in [(CHANGED, changed), (RESTORED, back)] {
        let Some(status) = status.present() else {
            continue;
        };
        for (role, user) in [("buyer", &l.buyer), ("provider", &l.seller)] {
            let key = format!("{event}:{lease}:{now}:{role}");
            let mut payload = json!({"leaseId":lease,"clientLabel":l.label,"role":role,
                "change":status,"observedAt":now});
            if role == "provider" {
                payload["listingId"] = json!(l.host);
            }
            if event == CHANGED {
                crate::market_notifications::enqueue_user_notification_tx(
                    c,
                    role,
                    user,
                    event,
                    "client_lease",
                    lease,
                    &key,
                    payload,
                    &reconcile::iso(now)?,
                )?;
            } else {
                c.execute("INSERT OR IGNORE INTO user_notification_events
                    (id,scope,recipient_email,category,event_kind,object_kind,object_id,payload_json,created_at_ms)
                    SELECT ?1,'user',email_normalized,'client',?2,'client_lease',?3,?4,?5 FROM users WHERE id=?6",
                    params![key,event,lease,payload.to_string(),now*1000,user]).market()?;
            }
        }
    }
    Ok(())
}

pub(crate) fn current_tx(
    c: &Connection,
    user: &str,
    p: &Value,
    now: i64,
) -> Result<bool, AppError> {
    let (Some(id), Some(at)) = (p["leaseId"].as_str(), p["observedAt"].as_i64()) else {
        return Ok(false);
    };
    let Some(l) = load(c, id, now)? else {
        return Ok(false);
    };
    let recipient = if p["role"] == "provider" {
        &l.seller
    } else {
        &l.buyer
    };
    Ok(recipient == user
        && l.checks
            .status(now, Some(at))
            .confirmed()
            .is_some_and(|s| json!(s) == p["change"]))
}
