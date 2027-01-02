use super::*;

#[test]
fn migration_244_remembers_only_live_sources_including_parked_accounts() {
    let c = memory_connection();
    install_schema_through(&c, 243);
    c.execute_batch("
        INSERT INTO users(id,email_normalized,status,created_at,last_login_at)
        VALUES('u','u@example.test','active','2026-01-01','2026-01-01');
        INSERT INTO auth_devices VALUES('b','key','browser','test','1','active','2026-01-01','2026-01-01');
        INSERT INTO user_sessions(id,user_id,auth_source_kind,auth_source_id,access_token_hash,
            refresh_token_hash,access_expires_at,refresh_expires_at,created_at,last_used_at,auth_method)
        SELECT value,'u','auth_device',CASE WHEN value='also' THEN 'b' ELSE value END,
            'a-'||value,'r-'||value,'2026-01-01','2099-01-01','2026-01-01','2026-01-01','email'
        FROM json_each('[\"b\",\"also\",\"revoked\",\"expired\",\"old\"]');
        UPDATE user_sessions SET revoked_at='2026-01-02' WHERE id='revoked';
        UPDATE user_sessions SET refresh_expires_at='2026-01-02' WHERE id='expired';
        UPDATE user_sessions SET auth_version=1 WHERE id='old';
        UPDATE user_sessions SET authenticated_at='2026-02-01',auth_method='password' WHERE id='b';
        INSERT INTO router_browser_accounts VALUES('hash','b','u','b',0,'rev',1);
    ").unwrap();
    apply(&c).unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM user_login_devices", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(
        c.query_row(
            "SELECT source_id='b' AND source_kind='auth_device' AND method='password'
         AND first_login_at='2026-01-01' AND last_login_at='2026-02-01'
         AND label IS NULL AND country IS NULL FROM user_login_devices",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}
