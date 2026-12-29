use super::*;
use std::time::Duration;
use tokio::time::{Instant, advance};

#[tokio::test(start_paused = true)]
async fn no_hold_until_supply_is_back_then_one_dispatch_and_settlement() {
    use crate::proxy::{
        ProxyRegistry,
        tests::{proxy_test_config, proxy_test_state},
    };
    let mut state = proxy_test_state(
        &proxy_test_config("token-restart"),
        std::sync::Arc::default(),
    );
    state.recovery = std::sync::Arc::new(crate::share_daily::Recovery::fixture("a", "sample"));
    state.start_instant = Instant::now().into_std();
    let c = memory(100);
    let terms = terms(&c);
    let before = wallet::wallet_snapshot_tx(&c, "b").unwrap();
    let mut projection = supply::Projection::default();
    projection.reconnecting.push(offer("p", "a"));
    projection.offers.push(offer("online", "b"));
    assert!(projection.waiting(&state, false).is_empty());
    projection.offers.clear();
    advance(Duration::from_secs(5)).await;
    let mut wait = state.wait_for_shares(projection.waiting(&state, false));
    assert!(futures_util::poll!(&mut wait).is_pending());
    assert_eq!(
        wallet::wallet_snapshot_tx(&c, "b").unwrap().available_units,
        before.available_units
    );
    advance(Duration::from_secs(5)).await;
    let proxy: &ProxyRegistry = &state.proxy;
    proxy
        .set_route(
            "sample".into(),
            "127.0.0.1:9".into(),
            None,
            Some("a".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    assert!(wait.await);
    let attempt = start(&c, &terms, &[offer("p", "a")], T).unwrap();
    atomic(&c, |c| settle_tx(c, &attempt.order, complete(100), T)).unwrap();
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM token_market_attempts WHERE dispatched_ms IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let paid = billed(&c, &attempt.order).1;
    assert!(paid > 0);
    assert_eq!(
        before.posted_units - wallet::wallet_snapshot_tx(&c, "b").unwrap().posted_units,
        paid
    );
}
