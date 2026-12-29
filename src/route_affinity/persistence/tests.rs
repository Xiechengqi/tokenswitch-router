use super::*;
use crate::test_support::TestDirectory;
use serde_json::{Value, json};

const MS: i64 = 1_800_000_000_000;

fn configured() -> crate::db::Result<Targets> {
    Ok(["a", "b"]
        .map(|id| ("r".into(), "u".into(), id.into()))
        .into())
}

#[test]
fn round_trip_preserves_recency_counts_and_includes_downtime() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join(FILE);
    let affinity = RouteAffinity::default();
    let key = SessionKey::from_request(
        "u",
        &HeaderMap::new(),
        br#"{"prompt_cache_key":"private-session-owner@example.org"}"#,
    )
    .unwrap();
    let now = Instant::now();
    let expected = {
        let mut inner = affinity.lock();
        for (session, share) in [
            (key, "a"),
            (SessionKey([1; 16]), "b"),
            (SessionKey([2; 16]), "a"),
            (key, "b"),
        ] {
            RouteAffinity::assign_at(&mut inner, "r", "u", session, share, now);
        }
        inner.order.values().cloned().collect::<Vec<_>>()
    };
    affinity.save(&path, now, MS).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("private-session") && !text.contains("owner@example.org"));
    assert!(text.contains(&hex::encode(key.0)));
    let later = |minutes: u64| {
        read(
            &path,
            now + Duration::from_secs(minutes * 60),
            MS + minutes as i64 * 60_000,
            configured,
        )
        .unwrap()
    };
    let mut restored = later(59);
    assert_eq!(
        restored.order.values().cloned().collect::<Vec<_>>(),
        expected
    );
    let route = &restored.routes["r"];
    assert_eq!(route.sessions[&key.0].target, "b");
    assert_eq!(route.counts, affinity.session_counts("r"));
    assert!(!restored.dirty);
    restored.expire(now + IDLE_TTL);
    assert_eq!(restored.len(), 0);
    assert_eq!(later(61).len(), 0);
}

#[test]
fn only_valid_current_pins_return_and_future_use_is_clamped() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join(FILE);
    let now = Instant::now() + IDLE_TTL;
    let pin = |n: u8, route, user, share| {
        json!({
            "route_id":route, "user_id":user, "share_id":share,
            "session":hex::encode([n; 16]), "last_used_ms":MS + 86_400_000
        })
    };
    let mut bad = pin(1, "r", "u", "a");
    bad["session"] = json!("not a digest");
    let mut past = pin(6, "r", "u", "b");
    past["last_used_ms"] = json!(MS - 30_000);
    let bytes = json!({"version":VERSION,"sessions":[
        pin(0,"r","u","a"), bad, null, {"session":7},
        pin(2,"removed","u","a"),pin(3,"r","u","removed"),pin(4,"r","other","a"),past
    ]});
    fs::write(&path, bytes.to_string()).unwrap();
    let mut restored = read(&path, now, MS, configured).unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored.order.first_key_value().unwrap().1.1, [6; 16]);
    assert!(restored.dirty);
    restored.expire(now + IDLE_TTL - Duration::from_millis(1));
    assert_eq!(restored.len(), 1);
    assert!(restored.routes["r"].sessions.contains_key(&[0; 16]));
    restored.expire(now + IDLE_TTL);
    assert_eq!(restored.len(), 0);
}

#[test]
fn restore_evicts_oldest_per_user_and_globally_even_if_file_is_reversed() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join(FILE);
    let mut valid = Targets::new();
    let first = MAX_SESSIONS - MAX_SESSIONS_PER_USER + 1;
    let sessions = (0..MAX_SESSIONS + 2)
        .rev()
        .map(|i| {
            let user = if i >= first { 8 } else { i % 8 };
            let target = (format!("r{user}"), format!("u{user}"), "s".to_string());
            valid.insert(target.clone());
            Saved {
                route_id: target.0,
                user_id: target.1,
                share_id: target.2,
                session: format!("{i:032x}"),
                last_used_ms: MS + i as i64,
            }
        })
        .collect();
    fs::write(
        &path,
        serde_json::to_vec(&Snapshot {
            version: VERSION,
            sessions,
        })
        .unwrap(),
    )
    .unwrap();
    let restored = read(&path, Instant::now() + IDLE_TTL, MS + 20_000, || Ok(valid)).unwrap();
    assert_eq!(restored.len(), MAX_SESSIONS);
    assert_eq!(restored.user_order["u8"].len(), MAX_SESSIONS_PER_USER);
    assert!(!restored.routes["r0"].sessions.contains_key(&[0; 16]));
    assert!(
        !restored.routes["r8"]
            .sessions
            .contains_key(&(first as u128).to_be_bytes())
    );
}

#[test]
fn missing_file_starts_empty_and_bad_files_are_rejected_before_installing_pins() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join(FILE);
    let load = || read(&path, Instant::now(), MS, configured);
    assert_eq!(load().unwrap().len(), 0);
    fs::create_dir(&path).unwrap();
    assert!(load().is_err());
    fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        let other = dir.path().join("other");
        fs::write(&other, r#"{"version":1,"sessions":[]}"#).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(load().is_err());
        fs::remove_file(&path).unwrap();
    }
    for contents in [b"\xff".as_slice(), b"{", br#"{"version":2,"sessions":[]}"#] {
        fs::write(&path, contents).unwrap();
        assert!(load().is_err());
    }
    fs::File::create(&path).unwrap().set_len(LIMIT + 1).unwrap();
    assert!(load().is_err());
}

#[test]
fn a_failed_write_retries_and_only_pin_changes_write_again() {
    let dir = TestDirectory::new().unwrap();
    let path = dir.path().join(FILE);
    let affinity = RouteAffinity::default();
    let save = || affinity.save(&path, Instant::now(), MS);
    affinity.assign("r", "u", SessionKey([1; 16]), "a");
    fs::create_dir(&path).unwrap();
    assert!(save().is_err());
    fs::remove_dir(&path).unwrap();
    save().unwrap();
    let before = fs::read(&path).unwrap();
    affinity.next_round_robin("r");
    affinity.save(&path, Instant::now(), MS + 5000).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    affinity.retain_configuration(&HashSet::from(["r".into()]), &HashSet::new());
    save().unwrap();
    let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["sessions"], json!([]));
}
