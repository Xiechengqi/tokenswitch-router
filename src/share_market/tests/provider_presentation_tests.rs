use super::*;

#[tokio::test]
async fn identity_backfill_and_display_updates_preserve_live_rental_contracts() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("identity-owner", "identity-owner@example.test");
    let buyer = session("identity-buyer", "identity-buyer@example.test");
    let share_id = "identity-rental";
    insert_share(&store, share_id, &owner.email, &[ShareTokenPeriod::Day]).await;
    let fixtures: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../assets/provider-identity-fixtures.json"
    ))
    .unwrap();
    let f = fixtures
        .iter()
        .find(|f| f["name"] == "family.minimax_cn")
        .unwrap();
    let mut provider: crate::models::ShareAppProvider =
        serde_json::from_value(f["appProviders"]["codex"][0].clone()).unwrap();
    provider.id = "provider-test".into();
    provider.kind = Some("codex".into());
    provider.provider_type = Some("codex".into());
    provider.enabled = true;
    provider.model_policy = Some(crate::models::ShareProviderModelPolicy::Passthrough {
        request_filter: None,
    });
    let identity = provider.provider_identity.take().unwrap();
    let mut apps = crate::models::ShareAppProviders {
        codex: vec![provider],
        ..Default::default()
    };
    let write_apps = |conn: &Connection, apps: &crate::models::ShareAppProviders| {
        conn.execute(
            "UPDATE shares SET app_providers_json=?2 WHERE share_id=?1",
            params![share_id, serde_json::to_string(apps).unwrap()],
        )
        .unwrap();
    };
    {
        let conn = store.conn.lock().await;
        write_apps(&conn, &apps);
    }
    let (_, seat) = create_listing(&store, &owner, share_id, free_seat()).await;
    let subscription = store
        .rent_fixture_share(&buyer, &seat, RentSeatRequest { offer_revision: 1 })
        .await
        .unwrap();
    let now = Utc::now() + Duration::seconds(1);
    record_share_health(&store, share_id, now).await;
    activate_subscription(&store, &subscription, now).await;
    let conn = store.conn.lock().await;
    let read = |conn: &Connection| -> (String, String, String, i64) {
        conn.query_row(
            "SELECT status, integrity_state, service_snapshot_json,
            (SELECT COUNT(*) FROM share_market_events WHERE subscription_id=?1)
            FROM share_market_subscriptions WHERE id=?1",
            params![subscription],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    };
    let before = read(&conn);
    assert_eq!(before.1, "compatible");
    apps.codex[0].provider_identity = Some(identity);
    for display_name in ["MiniMax", "Renamed MiniMax"] {
        let identity = apps.codex[0].provider_identity.as_mut().unwrap();
        identity.display_name = display_name.into();
        identity.icon = Some("openai".into());
        identity.icon_color = Some("#123456".into());
        write_apps(&conn, &apps);
        reconcile_share_contract_integrity_tx(&conn, share_id, now).unwrap();
        assert_eq!(
            read(&conn),
            before,
            "identity updates must not change snapshots/status/events"
        );
        let public = crate::provider_presentation::identity_from_json(
            r#"{"codex":"provider-test"}"#,
            Some(&serde_json::to_string(&apps).unwrap()),
        );
        assert_eq!(public.category, "minimax");
    }
}

fn invalid_runtime_quota(now: DateTime<Utc>) -> String {
    let mut r = crate::account_credits::sample(now.timestamp_millis());
    r.provider_type = Some("claude".into());
    r.quota.as_mut().unwrap().subscription_period_end =
        Some((now - Duration::hours(1)).to_rfc3339());
    serde_json::json!({"codex":r}).to_string()
}

#[tokio::test]
async fn owner_sees_only_valid_bindings_without_losing_the_share() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("sample-owner", "owner@example.com");
    insert_share(
        &store,
        "sample-owned",
        &owner.email,
        &[ShareTokenPeriod::Day],
    )
    .await;
    store.conn.lock().await.execute(
        r#"UPDATE shares SET enabled_claude=1, bindings_json='{"codex":"provider-test","claude":" other"}' WHERE share_id='sample-owned'"#,
        []).unwrap();
    let owned = store.share_market_owned_shares(&owner).await.unwrap();
    assert_eq!(owned[0].share_status, "active");
    assert_eq!(owned[0].supported_apps, ["codex"]);
    assert_eq!(owned[0].app_capabilities.len(), 1);
}

#[tokio::test]
async fn an_unreadable_share_is_not_a_withdrawn_grant_or_a_contract_change() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("sample-owner", "owner@example.com");
    let renter = session("sample-renter", "renter@example.com");
    let (sub, _, now) =
        create_active_paid_fixed_subscription(&store, &owner, &renter, "sample-rental").await;
    let state = async || {
        store.conn.lock().await.query_row(
            "SELECT status,integrity_state,(SELECT count(*) FROM share_market_events WHERE subscription_id=?1),
                (SELECT count(*) FROM market_notification_outbox), (SELECT count(*) FROM share_market_listings WHERE status='active')
                FROM share_market_subscriptions WHERE id=?1",params![sub],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?))).unwrap()
    };
    let before = state().await;
    let bad_quota = invalid_runtime_quota(now);
    for (field, bad) in [
        ("app_runtimes_json", bad_quota.as_str()),
        ("app_providers_json", "{"),
        ("bindings_json", "{"),
        ("user_grants_json", "{"),
        ("user_grants_json", r#"{"renter@example.com":"#),
        ("user_grants_json", " "),
    ] {
        let original = {
            let c = store.conn.lock().await;
            let old = c
                .query_row(
                    &format!("SELECT {field} FROM shares WHERE share_id='sample-rental'"),
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .unwrap();
            c.execute(
                &format!("UPDATE shares SET {field}=?1 WHERE share_id='sample-rental'"),
                params![bad],
            )
            .unwrap();
            reconcile_share_contract_integrity_tx(&c, "sample-rental", now).unwrap();
            old
        };
        assert!(
            store
                .share_market_reconcile_and_dispatch(now)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(before, state().await);
        if field == "user_grants_json" {
            // Even an overdue rental must wait for readable access data.
            assert!(
                store
                    .share_market_reconcile_and_dispatch(now + Duration::days(11))
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(before, state().await);
        }
        let owned = store.share_market_owned_shares(&owner).await.unwrap();
        assert_eq!(
            owned[0].share_status,
            if field.starts_with("app_") || bad == " " {
                "active"
            } else {
                "unavailable"
            }
        );
        store
            .conn
            .lock()
            .await
            .execute(
                &format!("UPDATE shares SET {field}=?1 WHERE share_id='sample-rental'"),
                params![original],
            )
            .unwrap();
    }
}

#[tokio::test]
async fn cleaned_snapshots_allow_expiry_notice_revoke_and_seat_release() {
    let owner = session("sample-owner", "owner@example.com");
    let renter = session("sample-renter", "renter@example.com");
    for (field, bad) in [
        ("app_runtimes_json", invalid_runtime_quota(Utc::now())),
        ("app_providers_json", "{".into()),
        ("bindings_json", "{".into()),
    ] {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let (sub, seat, _) =
            create_active_paid_fixed_subscription(&store, &owner, &renter, "sample-term").await;
        let end = {
            let c = store.conn.lock().await;
            c.execute(
                &format!("UPDATE shares SET {field}=?1 WHERE share_id='sample-term'"),
                params![bad],
            )
            .unwrap();
            let record = subscription_record(&c, &sub).unwrap().unwrap();
            parse_time(record.expires_at.as_deref().unwrap()).unwrap()
        };
        store
            .share_market_reconcile_and_dispatch(end - Duration::hours(1))
            .await
            .unwrap();
        assert_eq!(subscription_status(&store, &sub).await, SUB_ACTIVE_POSTPAID);
        assert_eq!(
            store
                .share_market_reconcile_and_dispatch(end)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(subscription_status(&store, &sub).await, SUB_REVOKE_PENDING);
        clear_entitlements(&store, "sample-term").await;
        store
            .share_market_reconcile_and_dispatch(end + Duration::seconds(1))
            .await
            .unwrap();

        let c = store.conn.lock().await;
        let record = subscription_record(&c, &sub).unwrap().unwrap();
        assert_eq!(record.status, SUB_RELEASED);
        assert_eq!(
            record.release_reason.as_deref(),
            Some("service_term_expired")
        );
        assert_eq!(record.integrity_state, "compatible");
        for event in [
            "service_term_expiring",
            "service_term_expired",
            "seat_available",
        ] {
            let count: i64 = c
                .query_row(
                    "SELECT count(*) FROM share_market_events
                 WHERE subscription_id=?1 AND seat_id=?2 AND event_type=?3",
                    params![sub, seat, event],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "{field}: {event}");
        }
        let released: bool = c
            .query_row(
                "SELECT status='available' AND current_subscription_id IS NULL
             FROM share_market_seats WHERE id=?1",
                params![seat],
                |r| r.get(0),
            )
            .unwrap();
        assert!(released);
    }
}

#[tokio::test]
async fn cleaned_snapshots_allow_billing_changes_but_defer_integrity_repairs() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("sample-owner", "owner@example.com");
    let renter = session("sample-renter", "renter@example.com");
    let (sub, _, now) =
        create_active_paid_fixed_subscription(&store, &owner, &renter, "sample-repair").await;
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET app_providers_json='{' WHERE share_id='sample-repair'",
            [],
        )
        .unwrap();
    let reconcile = async |status: &str, integrity: &str, at: DateTime<Utc>| {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE share_market_subscriptions SET status=?2, integrity_state=?3,
             integrity_violated_at=CASE WHEN ?3!='compatible' THEN ?4 END WHERE id=?1",
                params![sub, status, integrity, now.to_rfc3339()],
            )
            .unwrap();
        assert!(
            store
                .share_market_reconcile_and_dispatch(at)
                .await
                .unwrap()
                .is_empty()
        );
        let c = store.conn.lock().await;
        let record = subscription_record(&c, &sub).unwrap().unwrap();
        assert_eq!(record.integrity_state, integrity);
        record.status
    };
    clear_entitlements(&store, "sample-repair").await;
    assert_eq!(
        reconcile(SUB_BILLING_SUSPEND_PENDING, "compatible", now).await,
        SUB_BILLING_SUSPENDED
    );
    let deadline = now + Duration::hours(CONTRACT_REPAIR_WINDOW_HOURS);
    for at in [now, deadline] {
        assert_eq!(
            reconcile(SUB_BILLING_SUSPENDED, "violated", at).await,
            SUB_BILLING_SUSPENDED
        );
    }
    set_entitlement_from_stored_policy(&store, &sub, deadline).await;
    assert_eq!(
        reconcile(SUB_BILLING_RESUME_PENDING, "remediating", deadline).await,
        SUB_BILLING_RESUME_PENDING
    );
    assert_eq!(
        reconcile(SUB_BILLING_RESUME_PENDING, "compatible", deadline).await,
        SUB_ACTIVE_POSTPAID
    );
}
