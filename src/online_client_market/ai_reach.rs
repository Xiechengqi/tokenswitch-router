//! Anonymous provider checks belong to one measured egress IP. Only the
//! Router assigns timestamps and confirms changes across successive probes.
use super::*;

pub(super) const SERVICES: [(&str, &str); 2] = [("claude", "Claude"), ("openai", "OpenAI")];
const MAX_AGE: i64 = 86_400;

pub(crate) fn stored(check: Option<String>) -> Value {
    check
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| v["aiReach"].clone())
        .unwrap_or_default()
}

pub(super) fn recent(at: i64, now: i64) -> bool {
    (now - MAX_AGE..=now).contains(&at)
}

fn fresh(result: &Value, now: i64) -> bool {
    matches!(result["state"].as_str(), Some("ok" | "blocked"))
        && result["checkedAt"]
            .as_i64()
            .is_some_and(|at| recent(at, now))
}

/// Whitelist the public fields even on seller and tenant endpoints.
pub(crate) fn public(reach: &Value, now: i64) -> Value {
    let mut out = json!({});
    for (key, _) in SERVICES {
        let result = &reach[key];
        out[key] = if fresh(result, now) {
            json!({"state":result["state"], "checkedAt":result["checkedAt"]})
        } else {
            json!({"state":"unknown", "checkedAt":null})
        };
    }
    out
}

pub(super) fn update(previous: &Value, report: &Value, now: i64) -> Value {
    let mut reach = public(previous, now);
    for (key, _) in SERVICES {
        let result = &mut reach[key];
        let old = &previous[key];
        let mut count = 0;
        if result["state"] == "blocked" {
            result["blockedSince"] = old["blockedSince"].clone();
        }
        match report[key].as_str() {
            Some("ok") => *result = json!({"state":"ok", "checkedAt":now}),
            Some("blocked") => {
                count = old["blockedCount"].as_u64().unwrap_or(0).saturating_add(1);
                // A first refusal after success does not refresh the success.
                if result["state"] != "ok" || count >= 2 {
                    if result["state"] == "ok" {
                        result["blockedSince"] = json!(now);
                    }
                    result["state"] = json!("blocked");
                    result["checkedAt"] = json!(now);
                }
            }
            // Missing, invalid and unknown all interrupt the streak.
            _ => {}
        }
        result["blockedCount"] = json!(count);
    }
    reach
}

/// Group simultaneous changes into one notice. A retry must still refer to
/// the same outage, even if later checks have refreshed checkedAt.
pub(crate) fn blocked_since(reach: &Value, since: i64, now: i64) -> String {
    SERVICES
        .into_iter()
        .filter_map(|(key, name)| {
            let result = &reach[key];
            (fresh(result, now)
                && result["state"] == "blocked"
                && result["blockedSince"].as_i64() == Some(since))
            .then_some(name)
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_malformed_replies_do_not_fail_the_workspace_check() {
        let mut reply = json!({
            "capability":"marketLeaseV1","ownerEmail":"owner@example.org","sequence":1,
            "switching":false,"fenced":false,"cleanupSafe":true,"events":[],"version":"test"
        });
        let read = |v: &Value| {
            let st: ClientStatus = serde_json::from_value(v.clone()).unwrap();
            public(&update(&Value::Null, &st.ai_reach, 100), 100)
        };
        let unknown = json!({"state":"unknown","checkedAt":null});
        assert_eq!(read(&reply), json!({"claude":unknown,"openai":unknown}));
        reply["aiReach"] =
            json!({"openai":"OK","claude":{"state":"ok","checkedAt":100},"other":"ok"});
        assert_eq!(read(&reply), json!({"claude":unknown,"openai":unknown}));
        reply["aiReach"] = json!({"openai":403,"claude":"blocked"});
        assert_eq!(
            read(&reply),
            json!({"claude":{"state":"blocked","checkedAt":100},"openai":unknown})
        );
    }

    #[test]
    fn unknown_interrupts_refusals_without_renewing_the_last_answer() {
        let ok = update(
            &Value::Null,
            &json!({"claude":"ok","openai":"blocked"}),
            100,
        );
        let refusal = json!({"claude":"blocked"});
        let first = update(&ok, &refusal, 200);
        let unknown = update(&first, &json!({"claude":"unknown"}), 300);
        let next = update(&unknown, &refusal, 400);
        assert_eq!(
            public(&next, 400),
            json!({
                "claude":{"state":"ok","checkedAt":100}, "openai":{"state":"blocked","checkedAt":100}
            })
        );
        let confirmed = update(&next, &refusal, 500);
        assert_eq!(blocked_since(&confirmed, 500, 500), "Claude");
        assert_eq!(
            public(&confirmed, 500 + MAX_AGE)["claude"],
            json!({"state":"blocked","checkedAt":500})
        );
        assert_eq!(
            public(&confirmed, 501 + MAX_AGE),
            public(&Value::Null, 501 + MAX_AGE)
        );
    }
}
