//! Remaining account quota that would be lost first on a new session.
use super::{ShareUpstreamQuota, matches_model};
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaExpiry {
    pub near_full: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
}

impl QuotaExpiry {
    /// Equal hours retain saved order. An unknown time sorts last within each group.
    pub fn key(self) -> (bool, i64) {
        (
            self.near_full,
            self.at_ms.map_or(i64::MAX, |ms| ms.div_euclid(3_600_000)),
        )
    }
}

pub(crate) fn quota_expiry(
    quota: &ShareUpstreamQuota,
    model: &str,
    now: DateTime<Utc>,
) -> QuotaExpiry {
    let now = now.timestamp_millis();
    if quota.status != "ok"
        || !quota
            .queried_at
            .is_some_and(|at| (now - 86_400_000..=now).contains(&at))
    {
        return QuotaExpiry::default();
    }
    let timestamp = |value: Option<&str>| {
        Some(
            DateTime::parse_from_rfc3339(value?)
                .ok()?
                .timestamp_millis(),
        )
    };
    let mut window = QuotaExpiry::default();
    let mut pack = QuotaExpiry::default();
    for tier in &quota.tiers {
        if tier.scope.as_deref() != Some("") && !matches_model(tier, Some(model)) {
            continue;
        }
        let reset = timestamp(tier.resets_at.as_deref());
        if tier
            .unit
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case("credits") || u.eq_ignore_ascii_case("credit"))
            || tier.buddy_credit_boundary.is_some()
        {
            let (Some(limit), Some(used)) = (tier.limit, tier.used) else {
                continue;
            };
            let left = limit - used;
            if limit <= 0.0 || used < 0.0 || left <= 0.5 || left <= limit * 0.005 {
                continue;
            }
            // A package can expire before its nominal reset (and vice versa).
            let at = reset
                .into_iter()
                .chain(timestamp(tier.expires_at.as_deref()))
                .min();
            if let Some(at) = at.filter(|at| *at > now && pack.at_ms.is_none_or(|old| *at < old)) {
                pack.at_ms = Some(at);
                pack.credits = Some(left);
            }
        } else if reset.is_none_or(|at| at > now) {
            window.near_full |= tier.utilization >= 95.0;
            // A rolling five-hour limit can interrupt the session but says
            // nothing about when the longer allowance will be lost.
            if matches!(
                tier.label.trim().to_ascii_lowercase().as_str(),
                "5h" | "five_hour" | "5_hour" | "5 hours" | "5小时"
            ) {
                continue;
            }
            if reset > window.at_ms {
                window.at_ms = reset;
                window.percent = Some((100.0 - tier.utilization).clamp(0.0, 100.0));
            }
        }
    }
    if window.at_ms.is_some() {
        window
    } else {
        QuotaExpiry {
            near_full: window.near_full,
            ..pack
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const NOW: i64 = 1_800_000_000_000;
    fn date(hours: i64) -> String {
        DateTime::from_timestamp_millis(NOW + hours * 3_600_000)
            .unwrap()
            .to_rfc3339()
    }
    fn quota(tiers: Value) -> ShareUpstreamQuota {
        serde_json::from_value(json!({"status":"ok","queriedAt":NOW,"tiers":tiers})).unwrap()
    }
    fn expiry(q: &ShareUpstreamQuota) -> QuotaExpiry {
        quota_expiry(
            q,
            "Claude-Fable-5:latest",
            DateTime::from_timestamp_millis(NOW).unwrap(),
        )
    }
    #[test]
    fn nested_windows_use_the_longest_but_even_a_short_one_can_be_near_full() {
        for label in ["5h", "daily"] {
            let q = quota(json!([
                {"label":label,"utilization":95,"resetsAt":date(2)},
                {"label":"1w","scope":"","utilization":60,"resetsAt":date(20)},
                {"label":"pack","unit":"credits","limit":10,"used":1,"utilization":10,"expiresAt":date(1)}
            ]));
            let e = expiry(&q);
            assert_eq!(e.at_ms, Some(NOW + 20 * 3_600_000));
            assert_eq!(e.percent, Some(40.0));
            assert!(e.near_full);
        }
        for label in ["5h", "five_hour"] {
            assert_eq!(
                expiry(&quota(
                    json!([{"label":label,"utilization":94.99,"resetsAt":date(2)}])
                )),
                QuotaExpiry::default()
            );
        }
    }

    #[test]
    fn only_matching_families_count_and_stale_or_elapsed_data_is_unknown() {
        let mut q = quota(json!([
            {"label":"weekly","scope":"model_family","modelFamily":"claude-fable-5","utilization":50,"resetsAt":date(6)},
            {"label":"weekly","scope":"model_family","modelFamily":"claude-fable-50","utilization":100,"resetsAt":date(7)},
            {"label":"1w","scope":"other","utilization":100,"resetsAt":date(8)},
            {"label":"1w","utilization":99,"resetsAt":date(-1)}
        ]));
        assert_eq!(expiry(&q).percent, Some(50.0));
        assert!(!expiry(&q).near_full);
        q.queried_at = Some(NOW - 25 * 3_600_000);
        assert_eq!(expiry(&q), QuotaExpiry::default());
        q.queried_at = Some(NOW);
        q.status = "error".into();
        assert_eq!(expiry(&q), QuotaExpiry::default());
        q.status = "ok".into();
        q.tiers.remove(0);
        assert_eq!(expiry(&q), QuotaExpiry::default());
    }

    #[test]
    fn independent_packs_skip_dust_and_take_the_earlier_boundary() {
        let mut q = quota(json!([
            {"label":"late","unit":"credits","utilization":0,"limit":100,"used":0,"expiresAt":date(8)},
            {"label":"empty","unit":"credits","utilization":100,"limit":100,"used":100,"expiresAt":date(1)},
            {"label":"dust","unit":"credits","utilization":99.5,"limit":200,"used":199,"resetsAt":date(1)},
            {"label":"dust","unit":"credits","utilization":95,"limit":10,"used":9.5,"resetsAt":date(2)},
            {"label":"elapsed","unit":"credits","utilization":0,"limit":100,"used":0,"resetsAt":date(-1),"expiresAt":date(2)},
            {"label":"unknown","unit":"credits","utilization":0,"limit":100,"used":0},
            {"label":"first","unit":"credits","utilization":17,"limit":100,"used":17,"resetsAt":date(6),"expiresAt":date(4)}
        ]));
        assert_eq!(
            expiry(&q),
            QuotaExpiry {
                at_ms: Some(NOW + 4 * 3_600_000),
                credits: Some(83.0),
                ..Default::default()
            }
        );
        q.tiers.last_mut().unwrap().resets_at = Some(date(3));
        assert_eq!(expiry(&q).at_ms, Some(NOW + 3 * 3_600_000));
    }
}
