use super::*;
use rand::{Rng, SeedableRng};

fn buyer_key(c: &Connection) -> String {
    keys::create_tx(c, &KeyVault::for_test(), "b", rules(None, "total"), T)
        .unwrap()
        .0
}

fn assert_rebuilt(c: &Connection) {
    let totals = "SELECT buyer,session,key_id,model,first_ms,last_ms,requests,failed,tokens,paid_units,active
        FROM token_market_conversations";
    let rebuilt = "SELECT buyer,session,key_id,model,min(started_ms),max(started_ms),count(*),
        sum(status='failed'),sum(coalesce((SELECT sum(value) FROM json_each(usage_json)),0)),
        sum(iif(payout='refunded',0,paid_units)),sum(settlement_seq IS NULL)
        FROM token_market_orders GROUP BY buyer,session,key_id,model";
    for (left, right) in [(totals, rebuilt), (rebuilt, totals)] {
        assert!(
            c.query_row(
                &format!("SELECT NOT EXISTS({left} EXCEPT {right})"),
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
    }
}

#[test]
fn one_private_tag_spans_models_and_keys_but_never_buyers() {
    let c = memory(500);
    catalog(&c);
    let first = buyer_key(&c);
    let other = buyer_key(&c);
    wallet::credit_verified_topup_tx(&c, "other", "second", 100, "proof2", &time(T).unwrap())
        .unwrap();
    let t = terms(&c);
    let tag = |buyer: &str| inference::conversation_tag("salt", buyer, "raw-conversation");
    assert_eq!(tag("b").len(), 24);
    assert_ne!(tag("b"), tag("other"));
    let begin = |buyer: &str, key: &str, model: &str, ts| {
        atomic(&c, |c| {
            begin_with_ceiling_tx(
                c,
                &Purchase {
                    api: Api::Responses,
                    buyer,
                    key,
                    idem: key,
                    hash: "hash",
                    model,
                    terms: &t,
                    deadline: ts + 600000,
                    bounds: BOUNDS,
                },
                ts,
                None,
                &trial::Funding::Wallet(spend::admission_level_tx(c, buyer)?.1),
                Some(&tag(buyer)),
                Some(crate::agent_detect::AgentKey::Codex),
            )
        })
        .unwrap()
    };
    let id = begin("b", &first, MODEL, T);
    let second = begin("b", &other, "other-model", T + 5);
    begin("other", "web", MODEL, T + 10);
    atomic(&c, |c| {
        let a = allocate_tx(c, &id, &[offer("p", "s")], None, T, &any)?;
        c.execute(
            "UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",
            params![a.id, T],
        )?;
        settle_tx(c, &id, complete(5000), T + 10)?;
        settle_tx(c, &second, Outcome::Failed("transport_unknown"), T + 11)
    })
    .unwrap();
    assert_rebuilt(&c);
    let all = conversations::list_tx(&c, "b", None, None, None).unwrap();
    let row = &all["items"][0];
    assert_eq!(row["id"], tag("b"));
    assert_eq!(row["tool"], "Codex");
    assert_eq!(row["requests"], 2);
    assert_eq!(row["failed"], 1);
    assert_eq!(row["tokens"], 5000);
    assert_eq!(row["paidUnits"], billed(&c, &id).1.to_string());
    assert_eq!(row["firstMs"], T);
    assert_eq!(row["lastMs"], T + 5);
    for (field, values) in [
        ("keyIds", [first.as_str(), other.as_str()]),
        ("models", [MODEL, "other-model"]),
    ] {
        let actual = row[field].as_array().unwrap();
        assert_eq!(actual.len(), 2);
        assert!(values.iter().all(|v| actual.contains(&json!(v))));
    }
    for (model, key) in [
        (Some(MODEL), None),
        (Some("other-model"), Some(other.as_str())),
        (None, Some(first.as_str())),
    ] {
        assert_eq!(
            conversations::list_tx(&c, "b", model, key, None).unwrap(),
            all
        );
    }
    assert_eq!(
        conversations::list_tx(&c, "b", Some(MODEL), Some(&other), None).unwrap()["items"],
        json!([])
    );
    let orders = |buyer, session: String| {
        control::inspect_ledger(&c, buyer, "buyer", json!({"session":session}), T + 20).unwrap()
    };
    assert_eq!(orders("b", tag("b"))["items"].as_array().unwrap().len(), 2);
    for (buyer, other) in [("b", "other"), ("other", "b")] {
        let hidden = orders(buyer, tag(other));
        assert_eq!(hidden["items"], json!([]));
        assert!(hidden["conversation"].is_null());
    }
    assert_eq!(orders("other", tag("other"))["conversation"]["active"], 1);
}

#[test]
fn untagged_calls_split_on_utc_midnight_and_key_even_for_late_settlements() {
    let c = memory(500);
    catalog(&c);
    let key = buyer_key(&c);
    let t = terms(&c);
    let day = T / 86400000 + 1;
    let midnight = day * 86400000;
    let a = start(&c, &t, &[offer("p", "s")], midnight - 1).unwrap();
    let b = start(&c, &t, &[offer("p", "s")], midnight).unwrap();
    start_as(&c, &key, &t, &[offer("p", "s")], midnight + 1).unwrap();
    atomic(&c, |c| {
        c.execute(
            "UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2 WHERE id=?1",
            params![a.order, midnight],
        )?;
        worker::complete_tx(
            c,
            &a.order,
            ValueTokens {
                output: 10,
                ..Default::default()
            },
            midnight + 2,
        )?;
        evidence::create(c, &b.order)?;
        c.execute(
            "UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1",
            params![b.id, midnight],
        )?;
        assert!(cancel_tx(c, "b", None, &b.order, midnight + 3)?);
        Ok(())
    })
    .unwrap();
    assert_rebuilt(&c);
    let page = conversations::list_tx(&c, "b", None, None, None).unwrap();
    let rows = page["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["id"], format!("d{day}:{key}"));
    assert_eq!(rows[1]["id"], format!("d{day}:web"));
    assert_eq!(rows[1]["failed"], 0);
    assert_eq!(reason(&c, &b.order).0, "buyer_cancelled");
    assert_eq!(rows[2]["id"], format!("d{}:web", day - 1));
    assert_eq!(rows[2]["tokens"], 10);
}

#[test]
fn random_settlements_replays_disputes_and_refunds_match_independent_totals() {
    let c = memory(5000);
    catalog(&c);
    let keys = ["web".to_owned(), buyer_key(&c), buyer_key(&c)];
    let t = terms(&c);
    let mut rng = rand::rngs::StdRng::seed_from_u64(115);
    for i in 0..48 {
        let ts = T + i * 1000;
        let key = &keys[rng.gen_range(0..3)];
        let a = start_as(&c, key, &t, &[offer("p", "s")], ts).unwrap();
        assert_rebuilt(&c);
        let outcome = match rng.gen_range(0..6) {
            0 => Outcome::Failed("upstream_error"),
            1 => Outcome::Interrupted("downstream_closed"),
            _ => complete(rng.gen_range(100..10000)),
        };
        atomic(&c, |c| settle_tx(c, &a.order, outcome, ts + 1)).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, outcome, ts + 2)).unwrap();
        assert_rebuilt(&c);
        if billed(&c, &a.order).1 > 0 {
            let actions: &[&str] = match rng.gen_range(0..4) {
                0 => &["disputed", "pending", "disputed", "refunded"],
                1 => &["refunded", "refunded"],
                2 => &["disputed", "pending"],
                _ => &[],
            };
            for action in actions {
                atomic(&c, |c| {
                    payout_tx(c, &a.order, "owner", action, "review", ts + 3)
                })
                .unwrap();
                assert_rebuilt(&c);
            }
        }
    }
}

#[test]
fn a_broken_conversation_counter_cannot_block_calls_settlement_or_refunds() {
    let c = memory(500);
    let t = terms(&c);
    c.execute_batch(
        "CREATE TRIGGER broken_start AFTER INSERT ON token_market_conversations
        BEGIN SELECT RAISE(FAIL,'counter failed after write'); END;",
    )
    .unwrap();
    let a = start(&c, &t, &[offer("p", "s")], T).unwrap();
    assert!(
        c.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM token_market_conversations)",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    c.execute_batch("DROP TRIGGER broken_start; CREATE TRIGGER broken_update AFTER UPDATE ON token_market_conversations
        BEGIN SELECT RAISE(FAIL,'counter failed after write'); END;").unwrap();
    let b = start(&c, &t, &[offer("p", "s")], T + 1).unwrap();
    for order in [&a.order, &b.order] {
        atomic(&c, |c| settle_tx(c, order, complete(5000), T + 2)).unwrap();
        assert!(billed(&c, order).1 > 0);
        atomic(&c, |c| {
            payout_tx(c, order, "owner", "refunded", "review", T + 3)
        })
        .unwrap();
        assert!(verified_tx(&c, order).unwrap());
    }
    assert!(
        c.query_row(
            "SELECT active=1 AND tokens=0 AND paid_units=0 FROM token_market_conversations",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    assert_eq!(
        control::summary_tx(&c, "buyer", "b", 0, 0).unwrap()[0]["todayUnits"],
        "0"
    );
}

#[test]
fn cursor_skips_older_parts_of_a_session_and_keeps_equal_timestamps() {
    let c = memory(500);
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<102)
        INSERT INTO token_market_conversations
        SELECT 'b','d10:key-'||i,'key-'||i,'first',5,5,1,0,0,1,0,NULL FROM n;
        INSERT INTO token_market_conversations
        SELECT buyer,session,key_id,'second',3,3,1,0,0,1,0,NULL FROM token_market_conversations;
        INSERT INTO token_market_conversations VALUES('b','last','k','first',1,1,1,0,0,0,0,NULL);",
    )
    .unwrap();
    let mut ids = BTreeSet::new();
    let mut cursor = None;
    for size in [50, 50, 4] {
        let page = conversations::list_tx(&c, "b", Some("first"), None, cursor.as_deref()).unwrap();
        let rows = page["items"].as_array().unwrap();
        assert_eq!(rows.len(), size);
        assert_eq!(page["hasMore"], size == 50);
        for row in rows {
            let id = row["id"].as_str().unwrap();
            assert!(ids.insert(id.to_owned()));
            if id != "last" {
                assert_eq!(row["requests"], 2);
                assert_eq!(row["paidUnits"], "2");
            }
        }
        let last = rows.last().unwrap();
        cursor = Some(format!(
            "{}-{}",
            last["lastMs"],
            last["id"].as_str().unwrap()
        ));
    }
    assert!(ids.contains("last"));
    assert!(conversations::list_tx(&c, "b", None, None, Some("bad")).is_err());
}

#[test]
fn buyer_pages_seek_the_conversation_and_order_indexes() {
    let c = memory(100);
    let check = |sql: String, values, index: &str, table: &str| {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(values, |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        // Check only the first access because an admin-only subquery can add a later SCAN o.
        let first = plan
            .iter()
            .find(|step| step.split_whitespace().nth(1) == Some(table));
        assert!(
            first.is_some_and(|step| {
                let mut words = step.split_whitespace();
                words.next() == Some("SEARCH") && words.any(|word| word == index)
            }),
            "{plan:?}"
        );
    };
    check(
        conversations::list_sql(),
        params!["b", T, "tag", MODEL, "key"],
        "token_market_conversations_recent",
        "c",
    );
    check(
        control::order_sql("buyer", None, true),
        params![
            "b", "", "", "", "", "", false, false, 0, false, "", false, 0, "", "all", T, "", "[]",
            "tag"
        ],
        "token_market_orders_session",
        "o",
    );
}
