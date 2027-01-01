use super::*;

fn fixture() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE online_client_leases(id TEXT PRIMARY KEY,buyer_id TEXT,installation_id TEXT,state TEXT,alias TEXT,host_label TEXT,cutoff_at INTEGER,released_at INTEGER,grant_until INTEGER,management_version INTEGER);
        CREATE TABLE online_client_listings(installation_id TEXT,exclusive_management INTEGER);
        CREATE TABLE public_hosts(subject_id TEXT,label TEXT,lifecycle TEXT);
        CREATE TABLE market_platform_contracts(product_kind TEXT,product_ref TEXT,status TEXT,id TEXT,renewal_policy TEXT,current_period_sequence INTEGER);
        CREATE TABLE market_platform_periods(contract_id TEXT,sequence INTEGER,period_end TEXT);
        CREATE TABLE online_client_share_bindings(share_id TEXT PRIMARY KEY,lease_id TEXT);
        CREATE TABLE shares(share_id TEXT PRIMARY KEY, installation_id TEXT,subdomain TEXT);
        INSERT INTO online_client_leases VALUES ('old','me','a','active','source',NULL,NULL,NULL,unixepoch()+500,2),
            ('new','me','b','active','target',NULL,NULL,NULL,unixepoch()+500,2),
            ('other','someone','c','active','third',NULL,NULL,NULL,unixepoch()+500,2);
        INSERT INTO online_client_listings SELECT installation_id,1 FROM online_client_leases;
        INSERT INTO public_hosts SELECT id,alias,'active' FROM online_client_leases;
        INSERT INTO online_client_share_bindings VALUES('one','old'),('two','old');
        CREATE TABLE user_model_routes(id TEXT PRIMARY KEY,user_id TEXT,agent_key TEXT,target_share_id TEXT,app_type TEXT DEFAULT 'codex',expiring_first INTEGER NOT NULL DEFAULT 0,
          requested_model TEXT DEFAULT '*',strategy TEXT DEFAULT 'priority',created_at TEXT DEFAULT '2026-01-01T00:00:00Z',updated_at TEXT DEFAULT '2026-01-01T00:00:00Z');
        CREATE TABLE user_model_route_candidates(id TEXT,route_id TEXT,target_share_id TEXT,priority INTEGER,created_at TEXT,updated_at TEXT, UNIQUE(route_id,target_share_id));
        CREATE TABLE user_api_tokens(id TEXT,user_id TEXT,share_ids_json TEXT,client_binding TEXT,revoked_at TEXT);
        CREATE TABLE user_model_routing_profiles(user_id TEXT PRIMARY KEY,revision INTEGER,created_at TEXT,updated_at TEXT);
        CREATE TABLE user_model_route_events(id TEXT,user_id TEXT,revision INTEGER,action TEXT,routes_json TEXT,created_at TEXT);").unwrap();
    c.execute_batch(include_str!("../../../schema/0224_online_client_moves.sql"))
        .unwrap();
    c
}
fn start_job(c: &Connection) -> Job {
    c.execute("INSERT INTO online_client_moves(id,buyer_id,old_lease_id,new_lease_id,from_backup,state,created_at) VALUES('job','me','old','new',0,'importing',1)",[]).unwrap();
    read(c)
}
fn read(c: &Connection) -> Job {
    Job::get(c, "job").unwrap().unwrap()
}

#[test]
fn only_live_owned_distinct_leases_one_move_in_either_role() {
    let c = fixture();
    assert!(eligible(&c, "me", "old", "new", false).is_ok());
    for (a, b) in [("old", "other"), ("other", "new"), ("new", "new")] {
        assert!(eligible(&c, "me", a, b, false).is_err());
    }
    assert!(eligible(&c, "me", "old", "new", true).is_err());
    let contract = "INSERT INTO market_platform_contracts(product_kind,product_ref,status) VALUES('client_host','new',?1)";
    c.execute(contract, params!["active"]).unwrap();
    assert!(eligible(&c, "me", "old", "new", false).is_ok());
    c.execute(contract, params!["suspended"]).unwrap();
    assert!(eligible(&c, "me", "old", "new", false).is_err());
    c.execute("DELETE FROM market_platform_contracts", [])
        .unwrap();
    start_job(&c);
    assert!(eligible(&c, "me", "new", "old", false).is_err());
    assert!(c.execute("INSERT INTO online_client_moves SELECT 'dup',buyer_id,old_lease_id,new_lease_id,from_backup,state,receipt_json,error_code,created_at,held_at,imported_at,activated_at,restored_at,finished_at,next_attempt FROM online_client_moves",[]).is_err());
    assert_eq!(cancel_tx(&c, "job", "someone").unwrap(), 0);
    let yes = Capability {
        workspace_move_v1: true,
        ..Default::default()
    };
    let old = Capability {
        workspace_move_v1: true,
        move_accounts: 1,
        ..Default::default()
    };
    let no: Capability = serde_json::from_value(json!({})).unwrap();
    assert!(check_capabilities(Some(&no), &yes).is_err());
    assert!(check_capabilities(Some(&old), &no).is_err());
    assert!(check_capabilities(Some(&old), &yes).is_ok());
    assert!(check_capabilities(None, &old).is_err());
}

#[test]
fn refusal_restores_but_lost_ack_requires_retry_or_cancel() {
    let c = fixture();
    let job = start_job(&c);
    let ambiguous = classify(StatusCode::BAD_GATEWAY, Bytes::from_static(b"private-key"));
    assert!(!import_result(&c, &job, ambiguous).unwrap());
    assert_eq!(read(&c).state, "retrying");
    assert_eq!(cancel_tx(&c, "job", "me").unwrap(), 1);
    assert_eq!(read(&c).state, "restoring");
    assert!(!job.advance(&c, "activating", None, None).unwrap());
    read(&c)
        .advance(&c, "cleanup", Some("move_cancelled"), None)
        .unwrap();
    assert_eq!(read(&c).state, "cleanup");
    assert!(eligible(&c, "me", "old", "new", false).is_err());
    let c = fixture();
    let job = start_job(&c);
    let reply = classify(
        StatusCode::CONFLICT,
        Bytes::from_static(br#"{"code":"move_not_empty","detail":"private-key"}"#),
    );
    assert!(import_result(&c, &job, reply).unwrap());
    assert_eq!(read(&c).state, "restoring");
    assert_eq!(read(&c).error.as_deref(), Some("move_not_empty"));
    assert!(read(&c).receipt.is_none());
}

#[test]
fn reload_receipt_wait_for_binding_then_finish_once_with_scoped_routes_and_keys() {
    let c = fixture();
    let initial = start_job(&c);
    import_result(&c, &initial, Outcome::Unknown).unwrap();
    let reply = json!({"shares":[{"oldId":"one","newId":"share-aaaaaaaaaaaaaaaa","oldSlug":"prefix","newSlug":"prefix","reauthorize":true}],
        "relogin":[1],"bound":["private-key"]});
    assert!(import_result(&c, &read(&c), Outcome::Ok(Bytes::from(reply.to_string()))).unwrap());
    assert_eq!(read(&c).state, "activating");
    assert_eq!(cancel_tx(&c, "job", "me").unwrap(), 0);
    read(&c).advance(&c, "syncing", None, None).unwrap();
    assert!(finish(&c, &read(&c)).unwrap().is_none());
    c.execute_batch(r#"INSERT INTO online_client_share_bindings VALUES('share-aaaaaaaaaaaaaaaa','new');
        INSERT INTO shares VALUES('share-aaaaaaaaaaaaaaaa','b','prefix--target');
        INSERT INTO user_model_routes(id,user_id,agent_key,target_share_id) VALUES('r','me','','one'),('a','me','codex','two'),('o','other','','one');
        INSERT INTO user_model_route_candidates VALUES('1','r','share-aaaaaaaaaaaaaaaa',1,'',''),('2','a','one',1,'',''),('3','a','three',2,'','');
        INSERT INTO user_model_routing_profiles VALUES('me',4,'','');
        INSERT INTO user_api_tokens VALUES('key','me','["one","two"]',NULL,NULL),('bound','me','["one"]','host',NULL),('other','other','["one"]',NULL,NULL);"#).unwrap();
    let job = read(&c);
    // The address is still reserved for another Share, so nothing can reach it.
    c.execute_batch("INSERT INTO public_hosts VALUES('gone','prefix--target','tombstoned')")
        .unwrap();
    assert!(finish(&c, &job).unwrap().is_none());
    c.execute_batch("UPDATE public_hosts SET subject_id='share-aaaaaaaaaaaaaaaa',lifecycle='active' WHERE subject_id='gone'")
        .unwrap();
    let updated = finish(&c, &job).unwrap().unwrap();
    assert_eq!((updated.routes, updated.keys), (2, 1));
    assert_eq!(updated.bound, ["bound"]);
    let read_string = |sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(
        read_string("SELECT target_share_id FROM user_model_routes WHERE id='r'"),
        "share-aaaaaaaaaaaaaaaa"
    );
    assert_eq!(
        read_string("SELECT target_share_id FROM user_model_routes WHERE id='o'"),
        "one"
    );
    assert_eq!(
        read_string(
            "SELECT group_concat(target_share_id) FROM (SELECT * FROM user_model_route_candidates ORDER BY priority)"
        ),
        "share-aaaaaaaaaaaaaaaa,three"
    );
    assert_eq!(
        read_string("SELECT share_ids_json FROM user_api_tokens WHERE id='key'"),
        r#"["share-aaaaaaaaaaaaaaaa","two"]"#
    );
    assert_eq!(
        read_string("SELECT group_concat(share_ids_json) FROM user_api_tokens WHERE id!='key'"),
        r#"["one"],["one"]"#
    );
    assert_eq!(
        read_string("SELECT CAST(revision AS TEXT) FROM user_model_routing_profiles"),
        "5"
    );
    assert_eq!(
        read_string("SELECT state FROM online_client_moves"),
        "completed"
    );
    assert!(!read_string("SELECT receipt_json FROM online_client_moves").contains("private-key"));
    assert!(Job::get(&c, "job").unwrap().is_none());
}

#[test]
fn old_client_returns_only_after_an_ended_destination_is_gone() {
    let step = |c: &Connection| {
        c.query_row("SELECT state FROM online_client_moves", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    // Nothing was confirmed yet, so the new workspace never used the logins.
    let c = fixture();
    start_job(&c).destination_ended(&c).unwrap();
    assert_eq!(step(&c), "restoring");
    for state in ["activating", "syncing"] {
        for proof in [
            "UPDATE online_client_leases SET state='released',released_at=unixepoch() WHERE id='new'",
            "UPDATE online_client_leases SET grant_until=unixepoch()-3700 WHERE id='new'",
        ] {
            let c = fixture();
            start_job(&c).advance(&c, state, None, None).unwrap();
            c.execute(
                "UPDATE online_client_leases SET cutoff_at=unixepoch(),state='ending' WHERE id='new'",
                [],
            )
            .unwrap();
            assert!(!read(&c).destination_ended(&c).unwrap());
            assert_eq!(step(&c), state);
            c.execute(proof, []).unwrap();
            assert!(read(&c).destination_ended(&c).unwrap());
            assert_eq!(step(&c), "restoring");
            assert_eq!(read(&c).error.as_deref(), Some("move_ended"));
        }
    }
}

#[test]
fn shares_that_never_arrive_do_not_keep_the_move_open() {
    let c = fixture();
    let first = start_job(&c);
    let link = |old: &str, new: &str| json!({"oldId":old,"newId":format!("share-{new}"),"oldSlug":"prefix","newSlug":"prefix","reauthorize":false,"pending":true});
    let reply = json!({"relogin":[],"shares":[link("one","aaaaaaaaaaaaaaaa"),link("two","bbbbbbbbbbbbbbbb"),link("never-synced","cccccccccccccccc")]});
    assert!(import_result(&c, &first, Outcome::Ok(Bytes::from(reply.to_string()))).unwrap());
    read(&c).advance(&c, "syncing", None, None).unwrap();
    // One was renamed by the tenant, one was deleted, one was unknown before.
    c.execute_batch(r#"INSERT INTO online_client_share_bindings VALUES('share-aaaaaaaaaaaaaaaa','new'),('share-cccccccccccccccc','new');
        INSERT INTO shares VALUES('share-aaaaaaaaaaaaaaaa','b','renamed--target'),('share-cccccccccccccccc','b','prefix--target');
        INSERT INTO user_api_tokens VALUES('key','me','["never-synced","one","two"]',NULL,NULL);"#).unwrap();
    assert!(finish(&c, &read(&c)).unwrap().is_none());
    c.execute(
        "UPDATE online_client_moves SET activated_at=unixepoch()-601",
        [],
    )
    .unwrap();
    assert_eq!(finish(&c, &read(&c)).unwrap().unwrap().keys, 1);
    let (receipt, keys) = c
        .query_row(
            "SELECT receipt_json,(SELECT share_ids_json FROM user_api_tokens) FROM online_client_moves",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .unwrap();
    assert_eq!(keys, r#"["never-synced","share-aaaaaaaaaaaaaaaa","two"]"#);
    let receipt: Receipt = serde_json::from_str(&receipt).unwrap();
    assert_eq!(receipt.shares[0].new_slug, "renamed");
    assert_eq!(
        receipt.shares.iter().map(|s| s.pending).collect::<Vec<_>>(),
        [false, true, false]
    );
}

#[test]
fn a_finished_import_blocks_the_same_backup_while_its_client_is_rented() {
    let c = fixture();
    c.execute_batch("UPDATE online_client_leases SET state='released',released_at=unixepoch() WHERE id='old';
        INSERT INTO online_client_leases VALUES('third','me','d','active','third',NULL,NULL,NULL,unixepoch()+500,2);
        INSERT INTO online_client_listings VALUES('d',1);
        INSERT INTO public_hosts VALUES('third','third','active');
        INSERT INTO online_client_moves(id,buyer_id,old_lease_id,new_lease_id,from_backup,state,created_at,finished_at) VALUES('job','me','old','new',1,'completed',1,2);").unwrap();
    assert!(eligible(&c, "me", "old", "third", true).is_err());
    c.execute(
        "UPDATE online_client_leases SET released_at=unixepoch() WHERE id='new'",
        [],
    )
    .unwrap();
    assert!(eligible(&c, "me", "old", "third", true).is_ok());
}

#[test]
fn uploaded_share_ids_are_short_plain_names() {
    let check = |shares: Value| {
        let lease = Uuid::new_v4().to_string();
        let body = json!({"version":1,"leaseId":lease,"shares":shares}).to_string();
        source(body.as_bytes()).and_then(|v| check_source(&lease, &v))
    };
    assert!(check(json!([{"oldId":"share-1","slug":"my-share"}])).is_ok());
    for id in ["", "sk live", &"x".repeat(129), "a/b"] {
        assert!(check(json!([{"oldId":id,"slug":"my-share"}])).is_err());
    }
    assert!(check(json!([{"oldId":"share-1","slug":"not ok"}])).is_err());
}

#[test]
fn expired_grant_is_not_proof_of_workspace_cleanup() {
    let c = fixture();
    c.execute(
        "UPDATE online_client_leases SET grant_until=0 WHERE id='old'",
        [],
    )
    .unwrap();
    assert!(live(&c, "old", "me").unwrap().is_none());
    assert!(!ended(&c, "old", "me").unwrap());
    c.execute(
        "UPDATE online_client_leases SET cutoff_at=unixepoch(),state='ending' WHERE id='old'",
        [],
    )
    .unwrap();
    assert!(ended(&c, "old", "me").unwrap());
    c.execute(
        "UPDATE online_client_leases SET released_at=unixepoch(),state='released' WHERE id='old'",
        [],
    )
    .unwrap();
    assert!(eligible(&c, "me", "old", "new", true).is_ok());
}
