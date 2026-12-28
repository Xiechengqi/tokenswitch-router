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
        // The alert template prints its fields as they are.
        let mut signal = facts.clone();
        for key in ["reported", "counted"] {
            signal[key] = json!(grouped(facts[key].as_u64().unwrap_or(0)));
        }
        notices::owner_signal_tx(
            c,
            "share_usage_high",
            "usage_comparison",
            episode,
            signal,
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

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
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
    let reported = grouped(p["reported"].as_u64().unwrap_or(0));
    let counted = grouped(p["counted"].as_u64().unwrap_or(0));
    let (action_zh, action_en) = if p["role"] == "buyer" {
        (
            "打开「花在哪了」可以逐笔对照。",
            "Open Where it went to compare each request.",
        )
    } else if p["input"] == true {
        (
            "上游自带的系统提示，或缓存被重复统计，都会造成差异。请核对上游账单和缓存读写。",
            "System prompts added upstream or cache counted twice can explain a gap. Check the upstream bill and cache counts.",
        )
    } else {
        (
            "隐藏思考会造成差异。请核对上游账单和思考设置。",
            "Hidden reasoning can explain a gap. Check the upstream bill and reasoning settings.",
        )
    };
    LocalizedCopy {
        title_zh: format!("近七天上报的{zh}偏高"),
        title_en: format!("Reported {en} was high over the past seven days"),
        zh: format!(
            "{source_zh} · {model} 上报{zh} {reported} 个 Token，Router 估算约 {counted} 个。{action_zh}估算不影响扣费。"
        ),
        en: format!(
            "{source_en} · {model} reported {reported} {en} tokens. Router estimated about {counted}. {action_en} Estimates do not affect billing."
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_are_grouped_by_thousands() {
        for (n, text) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (1_753_000, "1,753,000"),
        ] {
            assert_eq!(super::grouped(n), text);
        }
    }
}
