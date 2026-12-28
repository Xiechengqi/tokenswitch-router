use super::*;
use crate::market_notifications::{self as notices, LocalizedCopy};
use rolling::Key;

pub(super) fn notify(
    c: &Connection,
    k: &Key,
    order: &str,
    episode: &str,
    mut facts: Value,
    ts: i64,
) -> Result<()> {
    let at = time(ts)?;
    let token = k.market == "token";
    facts["tokenMarket"] = json!(token);
    facts["episode"] = json!(episode);
    let mut subscribers = Vec::new();
    if token {
        facts["source"] = json!(k.source);
        let reason = match (facts["input"] == true, facts["output"] == true) {
            (true, true) => "usage_high",
            (true, _) => "usage_input_high",
            _ => "usage_output_high",
        };
        evidence::comparison(c, order, reason, &facts, ts)?;
    } else {
        let name: Option<String> = c
            .query_row(
                "SELECT subdomain FROM shares WHERE share_id=?1",
                params![k.source],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        facts["source"] = json!(name.unwrap_or_default());
        facts["shareId"] = json!(k.source);
        notices::owner_signal_tx(
            c,
            "share_usage_high",
            "usage_comparison",
            episode,
            facts.clone(),
            &at,
            false,
        )?;
        subscribers=c.prepare("SELECT buyer_user_id,id FROM share_daily_subscriptions
            WHERE share_id=?1 AND provider_user_id=?2 AND kind='paid' AND status='active' AND buyer_user_id<>?2")?
            .query_map(params![k.source,k.seller],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?
            .collect::<crate::db::Result<_>>()?;
    }
    let send = |role: &str, user: &str, mut p: Value| {
        p["role"] = json!(role);
        notices::enqueue_user_notification_tx(
            c,
            role,
            user,
            "usage_high",
            "usage_comparison",
            episode,
            &format!("usage:{episode}:{user}"),
            p,
            &at,
        )
    };
    send("provider", &k.seller, facts.clone())?;
    for (buyer, id) in subscribers {
        facts["subscriptionId"] = json!(id);
        send("buyer", &buyer, facts.clone())?;
    }
    Ok(())
}

pub(super) fn resolve(c: &Connection, k: &Key, id: &str, ts: i64) -> Result<()> {
    c.execute(
        "UPDATE market_notification_outbox SET delivered_channels='superseded',status='suppressed'
        WHERE object_kind='usage_comparison' AND object_id=?1",
        params![id],
    )?;
    if k.market == "share" {
        notices::owner_signal_tx(
            c,
            "share_usage_high",
            "usage_comparison",
            id,
            json!({"model":k.model}),
            &time(ts)?,
            true,
        )?;
    }
    // An operator closes a Token review. Never release someone else's hold.
    Ok(())
}

pub(crate) fn copy(p: &Value) -> LocalizedCopy {
    let source = p["source"].as_str().unwrap_or_default();
    let (source_zh, source_en) = if p["tokenMarket"] == true {
        crate::secret_protection::supplier_name(source)
    } else {
        (source.to_owned(), source.to_owned())
    };
    let model = p["model"].as_str().unwrap_or_default();
    let (zh, en) = if p["input"] == true {
        ("输入", "input")
    } else {
        ("输出", "output")
    };
    let reported = p["reported"].as_u64().unwrap_or(0);
    let counted = p["counted"].as_u64().unwrap_or(0);
    let (action_zh, action_en) = if p["role"] == "buyer" {
        (
            "请在今日额度中逐笔对照。",
            "Compare requests in today's quota.",
        )
    } else {
        (
            "系统提示、缓存重复统计或隐藏思考都可能造成差异。请核对上游账单、缓存读写和思考设置。",
            "System prompts, double-counted cache or hidden reasoning can explain a gap. Check the upstream bill, cache counts and reasoning settings.",
        )
    };
    LocalizedCopy {
        title_zh: format!("近七天上报的{zh}偏高"),
        title_en: format!("Reported {en} was high over the past seven days"),
        zh: format!(
            "{source_zh} · {model} 上报{zh} {reported}，Router 估算约 {counted}。{action_zh}估算不用于计费。"
        ),
        en: format!(
            "{source_en} · {model} reported {reported} {en} tokens. Router estimated {counted}. {action_en} Estimates do not affect billing."
        ),
    }
}
