use super::*;

fn supports(guide: &Value, market: &str, app: &str) -> Option<bool> {
    Some(guide[market]["apps"].as_array()?.iter().any(|a| a == app))
}

pub(super) async fn alternative(
    state: &ServerState,
    app: &str,
) -> Option<(&'static str, (String, String))> {
    let guide = tokio::time::timeout(
        Duration::from_secs(1),
        Box::pin(crate::market_guide::cached_guide(state)),
    )
    .await
    .unwrap_or_default();
    let name = label(app);
    let (path, en, zh) = match (
        supports(&guide, "share", app),
        supports(&guide, "token", app),
    ) {
        (Some(true), _) => return None,
        (Some(false), Some(true)) => (
            "/token-market/",
            " and none are for sale. Use a Token Market key and pay as you go:",
            "，也没有在售的，可换用 Token 市场的 Key 按用量付费",
        ),
        (Some(false), Some(false)) => (
            MARKET,
            " and none are in stock. Get notified when one is:",
            "，现在也没有货，可设到货提醒",
        ),
        _ => ("/", ". See the home page.", "。查看首页"),
    };
    Some((
        path,
        (
            format!("You have no available {name} Share{en}"),
            format!("你没有可用的 {name} Share{zh}"),
        ),
    ))
}
