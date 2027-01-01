use super::*;

#[tokio::test]
async fn billing_month_skip_trial_and_pack_settlement_are_isolated_and_idempotent() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("owner-v2", "seller@example.com");
    let buyer = session("buyer-v2", "buyer@example.com");
    let share = "rental-v2";
    insert_share(
        &store,
        share,
        &owner.email,
        &[ShareTokenPeriod::BillingMonth],
    )
    .await;
    let mut terms = monthly_seat();
    terms.token_period = ShareTokenPeriod::BillingMonth;
    terms.plan = Some(rentals::Plan {
        name: "Small".into(),
        addon: Some(rentals::Addon {
            amount: "5000".into(),
            price_minor: 100,
            per_period: 1,
            share_capacity: 2,
        }),
    });
    let (_, seat) = create_listing(&store, &owner, share, terms).await;
    {
        let c = store.conn.lock().await;
        crate::market_wallet::credit_verified_topup_tx(
            &c,
            &buyer.user_id,
            "v2-topup",
            2000,
            "v2-receipt",
            &Utc::now().to_rfc3339(),
        )
        .unwrap();
    }
    let q = store
        .share_market_create_rent_quote(&buyer, &seat, Some("codex"))
        .await
        .unwrap();
    assert!(q.offer.rental_v2);
    assert!(q.trial_seconds_remaining > 0);
    assert_eq!(q.offer.plan.name, "Small");
    assert_eq!(q.effective_parallel_limit, Some(2));
    let id = store
        .share_market_commit_rent_quote_with_renewal_and_online_state(
            &buyer,
            &seat,
            &q.id,
            "skip-trial-v2",
            true,
            AfterTrial::Now,
            true,
        )
        .await
        .unwrap()
        .subscription_id;
    let now = Utc::now();
    activate_subscription(&store, &id, now).await;
    let c = store.conn.lock().await;
    let s = subscription_record(&c, &id).unwrap().unwrap();
    assert_eq!(s.status, SUB_ACTIVE_PREPAID);
    let mut states = BTreeMap::from([(
        s.entitlement_id.clone(),
        crate::models::ShareMarketEntitlement {
            rental_v2: true,
            addons: vec![],
            trial_scope_id: "scope".into(),
            trial_token_allowance: None,
            email: buyer.email.clone(),
            phase: crate::models::ShareMarketPhase::Paid,
            active: true,
            trial_token_limit: None,
            trial_tokens_used: 0,
            trial_value_allowance_usd_micros: None,
            trial_value_limit_usd_micros: None,
            trial_value_used_picos: "0".into(),
            usage_revision: 0,
            usage_uncertain: false,
            applied_at_ms: now.timestamp_millis(),
            paid_started_at_ms: Some(now.timestamp_millis()),
        },
    )]);
    c.execute(
        "UPDATE shares SET market_entitlements_json=?1 WHERE share_id=?2",
        params![serde_json::to_string(&states).unwrap(), share],
    )
    .unwrap();
    let info = rentals::summary(&c, &s, true, now).unwrap();
    assert_eq!(info["state"], "ready", "{info}");
    assert_eq!(info["slots"], 1, "{info}");
    assert_eq!(info["resetMs"], info["period"]["endMs"]);
    let mut grant = active_entitlement_grant(
        c.query_row(
            "SELECT user_grants_json FROM shares WHERE share_id=?1",
            params![share],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .as_deref(),
        &s.entitlement_id,
    )
    .unwrap();
    let anchor = grant.policy.token_period_anchor_at_ms.unwrap();
    grant.usage.anchored = Some(crate::models::ShareAnchoredUsageBucket {
        period: ShareTokenPeriod::BillingMonth,
        anchor_at_ms: anchor,
        started_at_ms: anchor,
        tokens_used: 10000,
        requests_count: 2,
    });
    c.execute(
        "UPDATE shares SET user_grants_json=?1 WHERE share_id=?2",
        params![
            serde_json::json!({(buyer.email.clone()):grant}).to_string(),
            share
        ],
    )
    .unwrap();
    for _ in 0..2 {
        rentals::notify(&c, &s, now).unwrap();
    }
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM share_rental_alerts", params![], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let unchanged: i64 = c
        .query_row(
            "SELECT count(*) FROM market_notification_outbox m JOIN share_rental_alerts a
         ON a.subscription_id=m.object_id AND a.kind=m.event_kind
         WHERE m.recipient_user_id=?1 AND m.object_kind='share_subscription' AND m.object_id=?2
           AND m.event_kind='share_quota_exhausted'
           AND m.dedupe_key=?2||':'||a.window_id||':'||a.kind
           AND m.payload_json->>'subscriptionId'=?2 AND m.payload_json->>'share'=?3",
            params![buyer.user_id, id, s.subdomain],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unchanged, 1);
    assert_eq!(
        rentals::summary(&c, &s, true, now).unwrap()["state"],
        "exhausted"
    );
    let purchase = |summary: &serde_json::Value| {
        serde_json::from_value(serde_json::json!({
            "periodId":info["period"]["id"],"requestKey":summary["purchaseKey"],
            "priceMinor":100,"amount":"5000"
        }))
        .unwrap()
    };
    let input = purchase(&info);
    let online = HashSet::from([s.subdomain.clone()]);
    assert!(rentals::buy_tx(&c, &owner, &id, &input, &online).is_err());
    assert!(rentals::buy_tx(&c, &buyer, &id, &input, &HashSet::new()).is_err());
    rentals::buy_tx(&c, &buyer, &id, &input, &online).unwrap();
    rentals::expire_undispatched(&c, now + Duration::days(32)).unwrap();
    assert_eq!(
        crate::market_wallet::wallet_snapshot_tx(&c, &buyer.user_id)
            .unwrap()
            .held_units,
        0
    );
    let next = rentals::summary(&c, &s, true, now).unwrap();
    assert_ne!(next["purchaseKey"], info["purchaseKey"]);
    let input = purchase(&next);
    let order = rentals::buy_tx(&c, &buyer, &id, &input, &online).unwrap();
    assert_eq!(
        rentals::buy_tx(&c, &buyer, &id, &input, &online).unwrap()["id"],
        order["id"]
    );
    let wallet = || crate::market_wallet::wallet_snapshot_tx(&c, &buyer.user_id).unwrap();
    assert_eq!(wallet().held_units, 100 * 86400);
    let op:String=c.query_row("SELECT operation_id FROM share_addon_orders WHERE subscription_id=?1 AND status='pending'",params![id],|r|r.get(0)).unwrap();
    let mut pack = rentals::operation(&c, &op).unwrap().unwrap();
    pack.applied_ms = now.timestamp_millis() + 1;
    states
        .get_mut(&s.entitlement_id)
        .unwrap()
        .addons
        .push(pack.clone());
    let applied = (now + Duration::seconds(2)).to_rfc3339();
    let mut tampered = states.clone();
    tampered.get_mut(&s.entitlement_id).unwrap().addons[0].amount = "6000".into();
    // Bad evidence costs this pack its confirmation, not the Share its sync.
    rentals::observe(&c, share, &tampered, &applied).unwrap();
    assert_eq!(wallet().held_units, 100 * 86400);
    let mut wrong_buyer = states.clone();
    wrong_buyer.get_mut(&s.entitlement_id).unwrap().email = owner.email.clone();
    rentals::observe(&c, share, &wrong_buyer, &applied).unwrap();
    assert_eq!(wallet().held_units, 100 * 86400);
    for _ in 0..2 {
        rentals::observe(&c, share, &states, &applied).unwrap();
    }
    assert_eq!(wallet().held_units, 0);
    assert_eq!(wallet().posted_units, 700 * 86400);
    pack.settled = true;
    pack.used = "2000".into();
    let end = DateTime::from_timestamp_millis(pack.end_ms)
        .unwrap()
        .to_rfc3339();
    states.get_mut(&s.entitlement_id).unwrap().addons[0] = pack;
    for _ in 0..2 {
        rentals::observe(&c, share, &states, &end).unwrap();
    }
    assert_eq!(wallet().posted_units, 760 * 86400);
    assert_eq!(
        c.query_row(
            "SELECT SUM(amount_units) FROM market_delivery_slices WHERE source_kind='share_addon'",
            params![],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        40 * 86400
    );
    crate::market_wallet::reconcile_wallet_tx(&c, &buyer.user_id).unwrap();
    let history = serde_json::to_value(rentals::orders(&c, &s.id).unwrap()).unwrap();
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["status"] == "settled" && o["refundedUnits"] == 60 * 86400)
    );
    let stats = rentals::seller_stats(&c, &s.listing_id).unwrap();
    assert_eq!(stats["packs"], 1);
    assert_eq!(stats["refundUnits"], (60 * 86400).to_string());
    let mismatches = || {
        c.query_row(
            "SELECT COUNT(*) FROM share_addon_finance_mismatches",
            params![],
            |r| r.get::<_, usize>(0),
        )
        .unwrap()
    };
    assert_eq!(mismatches(), 0);
    c.execute(
        "UPDATE share_addon_orders SET refunded_units=refunded_units+1",
        params![],
    )
    .unwrap();
    assert_eq!(mismatches(), 1);
}

#[test]
fn allowance_and_parallel_guards() {
    assert_eq!(rentals::parallel(None, true, None), Some(4));
    assert_eq!(rentals::parallel(Some(8), true, Some(3)), Some(3));
    assert_eq!(rentals::parallel(None, false, None), None);
    assert!(rentals::non_resetting(ShareTokenPeriod::Lifetime, true));
    assert!(!rentals::non_resetting(
        ShareTokenPeriod::BillingMonth,
        true
    ));
    assert!(
        normalize_seat(SeatInput {
            token_period: ShareTokenPeriod::BillingMonth,
            ..free_seat()
        })
        .is_err()
    );
}

#[tokio::test]
async fn scheduled_plan_preserves_identity_and_debits_only_at_renewal() {
    check_scheduled_renewal(false).await;
}

#[tokio::test]
async fn scheduled_plan_waits_for_suspension_receipt_and_resumes_at_target_price() {
    check_scheduled_renewal(true).await;
}

async fn check_scheduled_renewal(funding_gap: bool) {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("scheduled-owner", "owner@example.com");
    let buyer = session("scheduled-buyer", "buyer@example.com");
    let share = "switch-v2";
    insert_share(
        &store,
        share,
        &owner.email,
        &[ShareTokenPeriod::BillingMonth],
    )
    .await;
    let mut terms = monthly_seat();
    terms.token_period = ShareTokenPeriod::BillingMonth;
    let (listing, seat) = create_listing(&store, &owner, share, terms.clone()).await;
    terms.token_limit = Some(20_000);
    terms.cycle_price_minor = Some(2100);
    let target = store
        .share_market_add_seat(&owner, &listing, terms)
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        c.execute(
            "UPDATE shares SET termination_archive_since_ms=1",
            params![],
        )
        .unwrap();
        crate::market_wallet::credit_verified_topup_tx(
            &c,
            &buyer.user_id,
            "switch-topup",
            if funding_gap { 2000 } else { 4000 },
            "switch-receipt",
            &Utc::now().to_rfc3339(),
        )
        .unwrap();
    }
    let q = store
        .share_market_create_rent_quote(&buyer, &seat, Some("codex"))
        .await
        .unwrap();
    let id = store
        .share_market_commit_rent_quote_with_renewal_and_online_state(
            &buyer,
            &seat,
            &q.id,
            "switch-v2",
            true,
            AfterTrial::Now,
            true,
        )
        .await
        .unwrap()
        .subscription_id;
    let now = Utc::now();
    activate_subscription(&store, &id, now).await;
    let c = store.conn.lock().await;
    let s = subscription_record(&c, &id).unwrap().unwrap();
    let info = rentals::summary(&c, &s, true, now).unwrap();
    let options = &info["change"]["options"];
    assert_eq!(options[0]["id"], target, "{info}");
    let request = |target: Option<&str>| {
        serde_json::from_value(serde_json::json!({"periodId":info["period"]["id"],"seatId":target,"revision":options[0]["revision"]})).unwrap()
    };
    let status = |seat: &str| {
        c.query_row(
            "SELECT status FROM share_market_seats WHERE id=?1",
            params![seat],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let balance = || {
        crate::market_wallet::wallet_snapshot_tx(&c, &buyer.user_id)
            .unwrap()
            .posted_units
    };
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    assert!(rentals::change_tx(&c, &owner, &id, &request(Some(&target))).is_err());
    rentals::change_tx(&c, &buyer, &id, &request(Some(&target))).unwrap();
    assert_eq!(status(&target), "reserved");
    rentals::change_tx(&c, &buyer, &id, &request(None)).unwrap();
    assert_eq!(status(&target), "available");
    rentals::change_tx(&c, &buyer, &id, &request(Some(&target))).unwrap();
    assert_eq!(balance(), (if funding_gap { 800 } else { 2800 }) * 86400);
    let (contract,start,end):(String,String,String)=c.query_row("SELECT contract_id,period_start,period_end FROM market_platform_periods WHERE sequence=1",params![],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    crate::market_platform_contracts::settle_monthly_segment_tx(
        &c,
        &contract,
        "switch-segment",
        &start,
        &end,
        true,
        &end,
    )
    .unwrap();
    c.execute(
        "UPDATE shares SET runtime_refreshed_at=?1,updated_at=?1",
        params![end],
    )
    .unwrap();
    let renewal = |at| {
        crate::market_platform_contracts::renew_monthly_contract_tx(&c, &contract, at).unwrap()
    };
    let resume_time = (parse_time(&end).unwrap() + Duration::seconds(30)).to_rfc3339();
    if funding_gap {
        assert!(!renewal(&end));
        assert_eq!(balance(), 800 * 86400);
        assert_eq!(status(&target), "reserved");
        let set_subscription = |status: &str| {
            c.execute(
                "UPDATE share_market_subscriptions SET status=?1 WHERE id=?2",
                params![status, id],
            )
            .unwrap();
        };
        set_subscription(SUB_BILLING_SUSPEND_PENDING);
        crate::market_wallet::credit_verified_topup_tx(
            &c,
            &buyer.user_id,
            "switch-recover",
            2000,
            "recovery-receipt",
            &resume_time,
        )
        .unwrap();
        assert!(!renewal(&resume_time));
        assert_eq!(status(&target), "reserved");
        assert_eq!(balance(), 2800 * 86400);
        set_subscription(SUB_BILLING_SUSPENDED);
        assert!(renewal(&resume_time));
    } else {
        // An outage at the boundary postpones the charge and the switch.
        let exhausted = |on: bool| {
            let (limit, used) = if on { (1, 1) } else { (-1, 0) };
            c.execute(
                "UPDATE shares SET token_limit=?1,tokens_used=?2",
                params![limit, used],
            )
            .unwrap();
        };
        let contract_status = || {
            c.query_row(
                "SELECT status FROM market_platform_contracts WHERE id=?1",
                params![contract],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        };
        exhausted(true);
        assert!(!renewal(&end));
        assert_eq!(contract_status(), "active");
        assert_eq!(status(&target), "reserved");
        assert_eq!(balance(), 2800 * 86400);
        // It does not wait forever.
        c.execute_batch("SAVEPOINT too_late").unwrap();
        let late = (parse_time(&end).unwrap() + Duration::hours(25)).to_rfc3339();
        assert!(!renewal(&late));
        assert_eq!(contract_status(), "ending");
        assert_eq!(balance(), 2800 * 86400);
        c.execute_batch("ROLLBACK TO SAVEPOINT too_late; RELEASE SAVEPOINT too_late")
            .unwrap();
        exhausted(false);
        assert!(renewal(&end));
    }
    assert_eq!(status(&target), "occupied");
    assert_eq!(status(&seat), "available");
    assert_eq!(balance(), 700 * 86400);
    let current = subscription_record(&c, &id).unwrap().unwrap();
    assert_eq!(current.entitlement_id, s.entitlement_id);
    assert_eq!(current.token_limit, Some(20_000));
    if funding_gap {
        assert_eq!(
            current.paid_quota_started_at.as_deref(),
            Some(resume_time.as_str())
        );
        // The normal billing worker restores the grant after the debit.
        assert_eq!(current.status, SUB_BILLING_SUSPENDED);
    } else {
        assert_eq!(current.status, SUB_BILLING_RESUME_PENDING);
    }
}

#[tokio::test]
async fn trial_only_buyer_can_convert_once_and_catalog_scopes_stay_private() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let owner = session("seller-manual", "seller-manual@example.com");
    let buyer = session("buyer-manual", "buyer-manual@example.com");
    let share = "manual-v2";
    insert_share(
        &store,
        share,
        &owner.email,
        &[ShareTokenPeriod::BillingMonth],
    )
    .await;
    let mut terms = monthly_seat();
    terms.token_period = ShareTokenPeriod::BillingMonth;
    let (_, seat) = create_listing(&store, &owner, share, terms).await;
    let online = vec![format!("{share}-route")];
    let search = || {
        serde_json::from_value(
            serde_json::json!({"page":3,"limit":1,"q":"MANUAL","owners":owner.email}),
        )
        .unwrap()
    };
    let mut public = store
        .share_market_catalog_with_scope(None, &online, ShareMarketCatalogScope::Public)
        .await
        .unwrap();
    directory::page(&mut public, search(), false).unwrap();
    assert_eq!(public.listings.len(), 1);
    assert_eq!(public.directory.unwrap()["page"], 1);
    assert!(public.listings[0].seller_stats.is_none());
    let q = store
        .share_market_create_rent_quote(&buyer, &seat, Some("codex"))
        .await
        .unwrap();
    let id = store
        .share_market_commit_rent_quote_with_renewal_and_online_state(
            &buyer,
            &seat,
            &q.id,
            "manual-v2",
            false,
            AfterTrial::End,
            true,
        )
        .await
        .unwrap()
        .subscription_id;
    activate_subscription(&store, &id, Utc::now()).await;
    let mut own = store
        .share_market_catalog(Some(&buyer), &online)
        .await
        .unwrap();
    directory::page(&mut own, search(), true).unwrap();
    assert!(own.listings.is_empty());
    let mut public = store
        .share_market_catalog_with_scope(None, &online, ShareMarketCatalogScope::Public)
        .await
        .unwrap();
    retain_public_catalog(&mut public);
    let body = serde_json::to_string(&public).unwrap();
    assert!(!body.contains(&buyer.email) && !body.contains(&id) && !body.contains("sellerStats"));
    let online = online.into_iter().collect();
    let c = store.conn.lock().await;
    assert!(rentals::activate_tx(&c, &owner, &id, &online).is_err());
    assert!(rentals::activate_tx(&c, &buyer, &id, &online).is_err());
    crate::market_wallet::credit_verified_topup_tx(
        &c,
        &buyer.user_id,
        "manual-funds",
        2000,
        "manual-receipt",
        &Utc::now().to_rfc3339(),
    )
    .unwrap();
    for _ in 0..2 {
        rentals::activate_tx(&c, &buyer, &id, &online).unwrap();
    }
    let wallet = crate::market_wallet::wallet_snapshot_tx(&c, &buyer.user_id).unwrap();
    assert_eq!(wallet.held_units, 1200 * 86400);
    assert_eq!(wallet.posted_units, 2000 * 86400);
}

/// A paid month with one reserved pack whose control operation is pending.
struct PackRental {
    buyer: AuthSession,
    share: &'static str,
    subscription: SubscriptionRecord,
    states: BTreeMap<String, crate::models::ShareMarketEntitlement>,
    operation: String,
    pack: crate::models::ShareAllowance,
    now: DateTime<Utc>,
}

async fn rental_with_reserved_pack(store: &AppStore) -> PackRental {
    let owner = session("pack-owner", "pack-owner@example.com");
    let buyer = session("pack-buyer", "pack-buyer@example.com");
    let share = "pack-rental";
    insert_share(
        store,
        share,
        &owner.email,
        &[ShareTokenPeriod::BillingMonth],
    )
    .await;
    let mut terms = monthly_seat();
    terms.token_period = ShareTokenPeriod::BillingMonth;
    terms.plan = Some(rentals::Plan {
        name: "Pack".into(),
        addon: Some(rentals::Addon {
            amount: "5000".into(),
            price_minor: 100,
            per_period: 2,
            share_capacity: 2,
        }),
    });
    let (_, seat) = create_listing(store, &owner, share, terms).await;
    crate::market_wallet::credit_verified_topup_tx(
        &*store.conn.lock().await,
        &buyer.user_id,
        "pack-topup",
        2000,
        "pack-receipt",
        &Utc::now().to_rfc3339(),
    )
    .unwrap();
    let quote = store
        .share_market_create_rent_quote(&buyer, &seat, Some("codex"))
        .await
        .unwrap();
    let id = store
        .share_market_commit_rent_quote_with_renewal_and_online_state(
            &buyer,
            &seat,
            &quote.id,
            "pack-rental",
            true,
            AfterTrial::Now,
            true,
        )
        .await
        .unwrap()
        .subscription_id;
    let now = Utc::now();
    activate_subscription(store, &id, now).await;
    let c = store.conn.lock().await;
    let subscription = subscription_record(&c, &id).unwrap().unwrap();
    let states = BTreeMap::from([(
        subscription.entitlement_id.clone(),
        crate::models::ShareMarketEntitlement {
            rental_v2: true,
            addons: vec![],
            trial_scope_id: "scope".into(),
            trial_token_allowance: None,
            email: buyer.email.clone(),
            phase: crate::models::ShareMarketPhase::Paid,
            active: true,
            trial_token_limit: None,
            trial_tokens_used: 0,
            trial_value_allowance_usd_micros: None,
            trial_value_limit_usd_micros: None,
            trial_value_used_picos: "0".into(),
            usage_revision: 0,
            usage_uncertain: false,
            applied_at_ms: now.timestamp_millis(),
            paid_started_at_ms: Some(now.timestamp_millis()),
        },
    )]);
    c.execute(
        "UPDATE shares SET market_entitlements_json=?1 WHERE share_id=?2",
        params![serde_json::to_string(&states).unwrap(), share],
    )
    .unwrap();
    let info = rentals::summary(&c, &subscription, true, now).unwrap();
    let input = serde_json::from_value(serde_json::json!({
        "periodId":info["period"]["id"],"requestKey":info["purchaseKey"],
        "priceMinor":100,"amount":"5000"
    }))
    .unwrap();
    let online = HashSet::from([subscription.subdomain.clone()]);
    rentals::buy_tx(&c, &buyer, &id, &input, &online).unwrap();
    let operation: String = c
        .query_row(
            "SELECT operation_id FROM share_addon_orders",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    let mut pack = rentals::operation(&c, &operation).unwrap().unwrap();
    pack.applied_ms = now.timestamp_millis() + 1;
    drop(c);
    PackRental {
        buyer,
        share,
        subscription,
        states,
        operation,
        pack,
        now,
    }
}

impl PackRental {
    fn order(&self, c: &Connection) -> (String, i64, i64) {
        let status = c
            .query_row(
                "SELECT status FROM share_addon_orders WHERE id=?1",
                params![self.pack.id],
                |r| r.get(0),
            )
            .unwrap();
        let wallet = crate::market_wallet::wallet_snapshot_tx(c, &self.buyer.user_id).unwrap();
        crate::market_wallet::reconcile_wallet_tx(c, &self.buyer.user_id).unwrap();
        let mismatches: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM share_addon_finance_mismatches",
                params![],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mismatches, 0);
        (
            status,
            wallet.held_units / 86400,
            wallet.posted_units / 86400,
        )
    }

    fn with_pack(
        &self,
        pack: &crate::models::ShareAllowance,
    ) -> BTreeMap<String, crate::models::ShareMarketEntitlement> {
        let mut states = self.states.clone();
        states
            .get_mut(&self.subscription.entitlement_id)
            .unwrap()
            .addons
            .push(pack.clone());
        states
    }

    /// The Share row goes away and the base rental has finished releasing.
    fn retire(&self, c: &Connection) {
        c.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        c.execute("DELETE FROM shares WHERE share_id=?1", params![self.share])
            .unwrap();
        c.execute(
            "UPDATE share_market_subscriptions SET status='released' WHERE id=?1",
            params![self.subscription.id],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn unconfirmed_pack_is_released_by_signed_absence_never_by_time_alone() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let r = rental_with_reserved_pack(&store).await;
    let c = store.conn.lock().await;
    c.execute(
        "UPDATE share_control_operations SET status='rejected',attempts=8,updated_at=?2,
            last_error_code='control_ack_timeout' WHERE id=?1",
        params![r.operation, r.now.to_rfc3339()],
    )
    .unwrap();
    let observe = |states: &BTreeMap<_, _>, minutes| {
        let at = (r.now + Duration::minutes(minutes)).to_rfc3339();
        rentals::observe(&c, r.share, states, &at).unwrap();
        r.order(&c)
    };
    let held = ("pending".to_string(), 100, 800);
    rentals::expire_undispatched(&c, r.now + Duration::days(40)).unwrap();
    assert_eq!(r.order(&c), held);
    // A delivery from before the timeout could still be in progress.
    assert_eq!(observe(&r.states, 1), held);
    // Neither a missing entitlement nor somebody else's proves anything yet.
    assert_eq!(observe(&BTreeMap::new(), 6), held);
    let mut other = r.states.clone();
    other.get_mut(&r.subscription.entitlement_id).unwrap().email = "other@example.com".into();
    assert_eq!(observe(&other, 6), held);
    // The pack arrived after all: charge for it.
    c.execute_batch("SAVEPOINT late_pack").unwrap();
    assert_eq!(
        observe(&r.with_pack(&r.pack), 6),
        ("active".to_string(), 0, 700)
    );
    c.execute_batch("ROLLBACK TO SAVEPOINT late_pack; RELEASE SAVEPOINT late_pack")
        .unwrap();
    for _ in 0..2 {
        assert_eq!(observe(&r.states, 6), ("failed".to_string(), 0, 800));
    }
}

#[tokio::test]
async fn finance_hold_delays_one_settlement_without_failing_the_share_sync() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let r = rental_with_reserved_pack(&store).await;
    let c = store.conn.lock().await;
    let applied = (r.now + Duration::seconds(2)).to_rfc3339();
    rentals::observe(&c, r.share, &r.with_pack(&r.pack), &applied).unwrap();
    let mut pack = r.pack.clone();
    pack.settled = true;
    pack.used = "2000".into();
    let states = r.with_pack(&pack);
    let end = DateTime::from_timestamp_millis(pack.end_ms)
        .unwrap()
        .to_rfc3339();
    crate::market_reconcile::case_tx(
        &c,
        "wallet_projection_mismatch",
        "wallet",
        &r.buyer.user_id,
        &end,
    )
    .unwrap();
    rentals::observe(&c, r.share, &states, &end).unwrap();
    assert_eq!(r.order(&c), ("active".to_string(), 0, 700));
    let used: String = c
        .query_row("SELECT used FROM share_addon_orders", params![], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(used, "2000");
    c.execute("DELETE FROM market_finance_reconciliation_cases", params![])
        .unwrap();
    rentals::observe(&c, r.share, &states, &end).unwrap();
    assert_eq!(r.order(&c), ("settled".to_string(), 0, 760));
}

#[tokio::test]
async fn deleted_share_returns_unconfirmed_packs_and_settles_active_ones_on_signed_usage() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let r = rental_with_reserved_pack(&store).await;
    let c = store.conn.lock().await;
    rentals::settle_retired(&c, r.now).unwrap();
    assert_eq!(r.order(&c), ("pending".to_string(), 100, 800));

    c.execute_batch("SAVEPOINT unconfirmed").unwrap();
    r.retire(&c);
    for _ in 0..2 {
        rentals::settle_retired(&c, r.now).unwrap();
        assert_eq!(r.order(&c), ("failed".to_string(), 0, 800));
    }
    c.execute_batch("ROLLBACK TO SAVEPOINT unconfirmed; RELEASE SAVEPOINT unconfirmed")
        .unwrap();

    let mut pack = r.pack.clone();
    pack.used = "2000".into();
    let applied = (r.now + Duration::seconds(2)).to_rfc3339();
    rentals::observe(&c, r.share, &r.with_pack(&pack), &applied).unwrap();
    r.retire(&c);
    for _ in 0..2 {
        rentals::settle_retired(&c, r.now + Duration::days(1)).unwrap();
        assert_eq!(r.order(&c), ("settled".to_string(), 0, 760));
    }
}

#[tokio::test]
async fn policy_update_never_reuses_an_open_pack_operation() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let r = rental_with_reserved_pack(&store).await;
    let c = store.conn.lock().await;
    let s = &r.subscription;
    let update = || {
        enqueue_control_operation_tx(
            &c,
            &s.share_id,
            &s.id,
            &s.entitlement_id,
            "upsert",
            &s.renter_email,
            Some(&contract_policy(s).unwrap()),
            &r.now.to_rfc3339(),
        )
        .unwrap()
    };
    let first = update();
    assert_ne!(first, r.operation);
    assert!(rentals::operation(&c, &first).unwrap().is_none());
    assert_eq!(update(), first);
}
