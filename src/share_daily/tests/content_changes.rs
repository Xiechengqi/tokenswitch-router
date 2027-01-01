use super::*;
use content_notices::{current_tx, scan};

mod answered_model;

const NOTICE: &str = "share_daily_changed";
const WAIT: i64 = 30 * MINUTE_MS;
const OLD: &str = "claude-opus-5-6";
const NEW: &str = "claude-haiku-4-5-20251001";

fn report(c: &Connection, level: &str, policy: Value) {
    let providers = json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true,
        "providerType":"codex_oauth","subscriptionLevel":level,"modelPolicy":policy,
        "providerIdentity":{"schemaVersion":1,"familyId":"family.openai_oauth","category":"openai",
          "displayName":"OpenAI","catalogVersion":"1","revision":1}}]});
    c.execute(
        "UPDATE shares SET app_providers_json=?1 WHERE share_id=?2",
        params![providers.to_string(), SHARE],
    )
    .unwrap();
}

fn fixed(c: &Connection, model: &str) {
    report(c, "Pro", json!({"mode":"single","upstreamModel":model}));
}

fn check(c: &Connection, ts: i64) {
    alive(c, ts);
    atomic(c, |c| scan(c, SHARE, ts)).unwrap();
}

fn exit(c: &Connection, id: &str, ts: i64) -> Exit {
    settle::exit_view(c, &sub(c, id).unwrap(), ts)
        .unwrap()
        .unwrap()
}

fn payload(c: &Connection, user: &str, kind: &str) -> Value {
    let raw:String=c.query_row("SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind=?2 ORDER BY rowid DESC LIMIT 1", params![user,kind],|r|r.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn changing_the_derived_price_channel_does_not_change_the_subscription() {
    let (c, offer) = market();
    fixed(&c, "glm-5.3-flash");
    c.execute(
        "INSERT OR REPLACE INTO model_price_aliases VALUES
        ('glm-5.3-flash','exact','cysuo/glm-5.3-flash',50,'derived',1)",
        [],
    )
    .unwrap();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    subscribed(&c, &buyer("bob"), &offer, 30, T);
    c.execute("UPDATE share_daily_subscriptions SET sold_json=json_set(sold_json,'$.model','cysuo/glm-5.3-flash')
        WHERE id=?1", params![id]).unwrap();
    c.execute("UPDATE model_price_aliases SET price_key='zai/glm-5.3-flash' WHERE pattern='glm-5.3-flash'", []).unwrap();
    check(&c, T);
    check(&c, T + WAIT);
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    assert!(!exit(&c, &id, T + WAIT).allowed());
    fixed(&c, NEW);
    check(&c, T + WAIT + 1);
    check(&c, T + 2 * WAIT + 1);
    assert_eq!(exit(&c, &id, T + 2 * WAIT + 1).breach, Some("model"));
}

#[test]
fn quotes_compare_aliases_and_keep_the_order_even_if_activation_is_later() {
    let (c, offer) = market();
    fixed(&c, OLD);
    let ann = buyer("ann");
    let q = orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    assert_eq!(q.service["fixedModel"], OLD);
    fixed(&c, NEW);
    assert_eq!(
        code(orders::purchase(&c, &ann, &q.id, "key-stale-001", T)),
        "DAILY_QUOTE_STALE"
    );
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    c.execute(
        "INSERT OR REPLACE INTO model_price_aliases VALUES('opus-alias','exact',?1,0,'admin',1)",
        params![OLD],
    )
    .unwrap();
    fixed(&c, "OPUS-ALIAS-20261001");
    let id = orders::purchase(&c, &ann, &q.id, "key-fresh-001", T).unwrap();
    fixed(&c, NEW);
    client(&c, true, T + 1);
    check(&c, T + 1);
    check(&c, T + 1 + WAIT);
    assert_eq!(exit(&c, &id, T + 1 + WAIT).breach, Some("model"));
    assert_eq!(payload(&c, "ann", NOTICE)["changes"][0]["before"], OLD);
    report(&c, "Pro", json!({"mode":"passthrough"}));
    assert!(!exit(&c, &id, T + 1 + WAIT).allowed());
}

#[test]
fn rollout_offline_pause_and_a_short_change_do_not_alert_buyers() {
    let (c, offer) = market();
    fixed(&c, OLD);
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    c.execute("UPDATE share_daily_subscriptions SET sold_json=NULL", [])
        .unwrap();
    fixed(&c, NEW);
    check(&c, T);
    assert!(sub(&c, &id).unwrap().sold.is_some());
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    fixed(&c, OLD);
    scan(&c, SHARE, T + HOUR_MS).unwrap(); // stale route and runtime
    c.execute("UPDATE shares SET share_status='paused'", [])
        .unwrap();
    check(&c, T + HOUR_MS);
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    c.execute("UPDATE shares SET share_status='active'", [])
        .unwrap();
    check(&c, T + HOUR_MS);
    let warning = payload(&c, "seller", NOTICE);
    fixed(&c, NEW);
    let at = T + HOUR_MS + WAIT - 1;
    check(&c, at);
    assert!(!current_tx(&c, "seller", &warning, at).unwrap());
    assert!(!exit(&c, &id, at).allowed());
    assert_eq!(note_count(&c, "ann", NOTICE), 0);
}

#[test]
fn exhausted_share_skips_service_change_notices_until_resumed() {
    let (c, offer) = market();
    fixed(&c, OLD);
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    fixed(&c, NEW);
    c.execute(
        "UPDATE shares SET share_status='exhausted',token_limit=100,tokens_used=100",
        [],
    )
    .unwrap();
    check(&c, T);
    check(&c, T + WAIT);
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    assert_eq!(note_count(&c, "ann", NOTICE), 0);
    c.execute("UPDATE shares SET share_status='active',token_limit=-1", [])
        .unwrap();
    check(&c, T + WAIT + 1);
    assert_eq!(note_count(&c, "seller", NOTICE), 1);
}

#[test]
fn only_successful_requested_ids_this_period_count_and_simultaneous_changes_merge() {
    let (c, offer) = market();
    report(&c, "Pro", json!({"mode":"passthrough"}));
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    subscribed(&c, &buyer("bob"), &offer, 30, T);
    day_usage::log(&c, "old", T - 1, "other", 1);
    day_usage::log(&c, "failed", T + 1, "other", 1);
    c.execute(
        "UPDATE share_request_logs SET status_code=500 WHERE request_id='failed'",
        [],
    )
    .unwrap();
    let filter =
        json!({"mode":"passthrough","requestFilter":{"mode":"denylist","models":["asked"]}});
    report(&c, "Pro", filter.clone());
    check(&c, T + 2);
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    day_usage::log(&c, "ok", T + 3, "other", 1);
    report(&c, "Plus", filter);
    check(&c, T + 4);
    let due = T + 4 + WAIT;
    down(&c, T + 5, Some(T + MINUTE_MS));
    check(&c, due - 1);
    assert!(!exit(&c, &id, due - 1).allowed());
    let before = exit(&c, &id, due - 1);
    c.execute(
        "UPDATE share_daily_outages SET reason='router_restart' WHERE started_ms=?1",
        params![T + 5],
    )
    .unwrap();
    assert_eq!(exit(&c, &id, due - 1), before);
    let impact=views::selling_detail(&c,&super::offer(&c,&offer).unwrap(),due-1).unwrap()["contentImpact"].clone();
    assert_eq!(impact["buyers"], 2);
    assert_eq!(impact["exitAtMs"], due);
    check(&c, due);
    check(&c, due + 1);
    for user in ["seller", "ann", "bob"] {
        assert_eq!(note_count(&c, user, NOTICE), 1);
    }
    let p = payload(&c, "ann", NOTICE);
    assert_eq!(p["changes"][0]["kind"], "plan");
    assert_eq!(p["changes"][1]["kind"], "removed");
    assert_eq!(p["changes"][1]["before"], "asked");
    assert_eq!(
        payload(&c, "bob", NOTICE)["changes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(current_tx(&c, "ann", &p, due + 1).unwrap());
    assert!(exit(&c, &id, due + HOUR_MS).allowed()); // offline retains the finding
    report(&c, "Pro", json!({"mode":"passthrough"}));
    check(&c, due + HOUR_MS);
    assert!(!current_tx(&c, "ann", &p, due + HOUR_MS).unwrap());
    assert!(!exit(&c, &id, due + HOUR_MS).allowed());
}

#[test]
fn switching_after_a_change_refunds_exactly_as_downtime_does() {
    let ann = buyer("ann");
    let mut refunds = vec![];
    let at = (day_of(T) + 5) * DAY_MS;
    for outage in [true, false] {
        let (c, offer) = market();
        fixed(&c, OLD);
        let id = subscribed(&c, &ann, &offer, 30, T);
        let better = another(&c, at);
        if outage {
            down(&c, at - EXIT_MS, None);
        } else {
            fixed(&c, NEW);
            check(&c, at - WAIT);
            check(&c, at);
            let impact =
                content_notices::impact(&c, &super::offer(&c, &offer).unwrap(), at).unwrap();
            let l = &lots(&c, &id)[0];
            assert_eq!(
                impact["refundUnits"],
                units(25 * (l.fee() - commission(l.fee(), l.commission_bps)))
            );
        }
        let q = switch::quote(&c, &ann, &id, &better, 30, None, at).unwrap();
        refunds.push(q.refund_units);
        assert_eq!(
            total(
                &c,
                "SELECT COUNT(*) FROM share_daily_events WHERE kind='exit'"
            ),
            0
        );
        let new = atomic(&c, |c| {
            switch::order(c, &ann, &id, &q.quote.id, "switch-change", at)
        })
        .unwrap();
        assert_eq!(status(&c, &new), "pending");
        let detail = selling::exit_event(&c, &id);
        if outage {
            assert_eq!(
                detail,
                json!({"at":at,"cause":"outage","window":"continuous","downMs":EXIT_MS})
            );
        } else {
            assert_eq!(detail, json!({"at":at,"cause":"model"}));
        }
        assert_eq!(
            payload(&c, "seller", "share_daily_ended")["cause"],
            detail["cause"]
        );
        assert_eq!(
            wallet_of(&c, "ann").0,
            1000 * USD - 5 * MONTH / 30 - 36 * USD
        );
        if !outage {
            assert!(!current_tx(&c, "ann", &payload(&c, "ann", NOTICE), at).unwrap());
        }
    }
    assert_eq!(refunds[0], refunds[1]);
}

#[test]
fn renewal_needs_consent_to_the_actual_service_and_price_and_starts_fresh() {
    for (accept, rate) in [(false, 50), (true, 60)] {
        let (c, offer) = market();
        let ann = buyer("ann");
        fixed(&c, OLD);
        let id = subscribed(&c, &ann, &offer, 30, T);
        let end = (day_of(T) + 30) * DAY_MS;
        let lock = end - renewal::LOCK_MS;
        if rate != 50 {
            offers::update(
                &c,
                "seller",
                &offer,
                &offers::Terms {
                    rate_milli: rate,
                    ..TERMS
                },
                1,
                T,
            )
            .unwrap();
        }
        fixed(&c, NEW);
        check(&c, lock - WAIT);
        check(&c, lock);
        renewal::lock_price(&c, &id, lock).unwrap();
        let p = payload(&c, "ann", "share_daily_renewal");
        assert_eq!(p["confirm"], true);
        let todo = || crate::market_todos::find(&c, "ann", false, lock, "daily_confirm");
        assert_eq!(todo()["objectId"], id);
        assert_eq!(p["higher"], rate > 50);
        assert_eq!(p["changes"][0]["kind"], "model");
        assert_eq!(note_count(&c, "ann", NOTICE), 0);
        assert!(
            renewal_plan::next_month(&c, "ann", lock)
                .unwrap()
                .get(&id)
                .is_none()
        );
        if accept {
            let changes: Vec<content::Change> =
                serde_json::from_value(p["changes"].clone()).unwrap();
            fixed(&c, "another-model");
            assert_eq!(
                code(orders::confirm_renewal(
                    &c, &ann, &id, rate, &changes, None, lock
                )),
                "DAILY_REVISION_CHANGED"
            );
            fixed(&c, NEW);
            orders::confirm_renewal(&c, &ann, &id, rate, &changes, None, lock).unwrap();
            assert!(todo().is_null());
            assert!(
                renewal_plan::next_month(&c, "ann", lock)
                    .unwrap()
                    .get(&id)
                    .is_some()
            );
        }
        alive(&c, end);
        renewal::turn(&c, &id, end).unwrap();
        let s = sub(&c, &id).unwrap();
        if accept {
            assert_eq!(s.seq, 2);
            assert!(s.sold.as_deref().unwrap().contains("claude-haiku-4-5"));
            assert!(!exit(&c, &id, end).allowed());
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH - 54 * USD);
        } else {
            assert_eq!(s.end_reason.as_deref(), Some("content_not_confirmed"));
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);
            assert!(!renewal_plan::current_tx(&c, "ann", "share_daily_renewal", &p, end).unwrap());
        }
    }
}

#[test]
fn a_change_at_price_lock_defers_the_reminder_and_never_charges_during_grace() {
    let lock = (day_of(T) + 30) * DAY_MS - renewal::LOCK_MS;
    for restored in [false, true] {
        let (c, offer) = market();
        fixed(&c, OLD);
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &offer, 30, T);
        let trial = orders::trial(&c, &buyer("bob"), &offer, T).unwrap();
        client(&c, true, T);
        assert!(sub(&c, &trial).unwrap().sold.is_none());
        fixed(&c, NEW);
        check(&c, lock);
        renewal::lock_price(&c, &id, lock).unwrap();
        assert_eq!(note_count(&c, "ann", "share_daily_renewal"), 0);
        if restored {
            fixed(&c, OLD);
        }
        check(&c, lock + WAIT);
        assert_eq!(note_count(&c, "ann", "share_daily_renewal"), 1);
        assert_eq!(
            payload(&c, "ann", "share_daily_renewal")["confirm"],
            !restored
        );
        assert_eq!(note_count(&c, "bob", NOTICE), 0);
        let end = lock + renewal::LOCK_MS;
        if restored {
            fixed(&c, NEW);
        }
        alive(&c, end);
        renewal::turn(&c, &id, end).unwrap();
        assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);
    }
}

#[test]
fn a_change_in_its_grace_period_follows_the_renewal() {
    let (c, offer) = market();
    fixed(&c, OLD);
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let end = (day_of(T) + 30) * DAY_MS;
    check(&c, end - renewal::LOCK_MS);
    renewal::lock_price(&c, &id, end - renewal::LOCK_MS).unwrap();
    let seen = end - 10 * MINUTE_MS;
    fixed(&c, NEW);
    check(&c, seen);
    alive(&c, end);
    renewal::turn(&c, &id, end).unwrap();
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.seq, s.status.as_str()), (2, "active"));
    assert!(s.sold.as_deref().unwrap().contains("opus"));
    check(&c, seen + WAIT - 1);
    assert_eq!(note_count(&c, "ann", NOTICE), 0);
    check(&c, seen + WAIT);
    assert_eq!(note_count(&c, "ann", NOTICE), 1);
    assert_eq!(note_count(&c, "seller", NOTICE), 1);
    assert!(exit(&c, &id, seen + WAIT).allowed());
}
