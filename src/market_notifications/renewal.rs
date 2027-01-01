//! The bell, email and Telegram describe the same funding snapshot.
use super::*;

fn cents(p: &Value) -> i64 {
    let units = p["shortfallUnits"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    crate::market_common::ceil_minor_units(units)
}

fn suggestion(fit: &Value, weekly: bool) -> Option<(String, String)> {
    let days = fit["days"].as_i64()?;
    if fit["unused"] == true {
        return Some((
            format!("最近 {days} 天没用过，不想续可以关掉续订。"),
            format!(
                "You haven’t used this subscription in the last {days} days. You can turn off renewal if you no longer need it."
            ),
        ));
    }
    let peak = email::picos_usd(fit["peakPicos"].as_str()?)?.replacen("USD ", "$", 1);
    let daily = fit["dailyUsd"].as_i64()?;
    let saving = dollars(&json!({"amountUnits":fit["savingUnits"]}))?;
    if weekly {
        return Some((
            format!("最近 {days} 天每天最多用 {peak}，改成每天 ${daily}，每 30 天省 {saving}。"),
            format!(
                "Your daily peak over {days} days was {peak}. At ${daily}/day, you’d save {saving} per 30 days."
            ),
        ));
    }
    Some((
        format!("最近 {days} 天每天最多用 {peak}，改成每天 ${daily} 下期省 {saving}。"),
        format!(
            "Your highest daily usage in the last {days} days was {peak}. At ${daily}/day, you’d save {saving} next period."
        ),
    ))
}

pub(super) fn changed(p: &Value) -> LocalizedCopy {
    let seller = p["role"] == "provider";
    let share = daily_share(p);
    let mut answered = false;
    let mut zh = String::new();
    let mut en = String::new();
    for d in p["changes"].as_array().into_iter().flatten() {
        let a = d["before"].as_str().unwrap_or_default();
        let b = d["after"].as_str().unwrap_or_default();
        let (cn, english) = match d["kind"].as_str() {
            Some("provider") if b == "relay" => (
                "官方账号换成了第三方中转。".into(),
                "A third-party relay replaced the official account.".into(),
            ),
            Some("provider") => (
                format!("供应商从 {a} 换成了 {b}。"),
                format!("The provider changed from {a} to {b}."),
            ),
            Some("plan") => (
                format!("账号从 {a} 降到了 {b}。"),
                format!("The plan dropped from {a} to {b}."),
            ),
            Some("model") if a.is_empty() => (
                format!("原来可以自选模型，现在只能用 {b}。"),
                format!("Model choice is now limited to {b}."),
            ),
            Some("model") => (
                format!("模型从 {a} 换成了 {b}。"),
                format!("The model changed from {a} to {b}."),
            ),
            Some("answered") => {
                answered = true;
                let n = d["count"].as_i64().unwrap_or_default();
                if seller {
                    (
                        format!("上游报告实际回答的是 {b}，你卖的是 {a}，近 7 天 {n} 次。"),
                        format!(
                            "The upstream reported {b} for {n} requests in the last 7 days. You listed {a}."
                        ),
                    )
                } else {
                    (
                        format!("上游报告：近 7 天有 {n} 次请求由 {b} 回答，不是你买的 {a}。"),
                        format!(
                            "The upstream says {b} answered {n} of your requests in the last 7 days. You bought {a}."
                        ),
                    )
                }
            }
            Some("removed") => (
                format!("本期用过的 {a} 已不能选用。"),
                format!("Previously used models are now blocked ({a})."),
            ),
            _ => continue,
        };
        zh += &cn;
        en += &english;
        en.push(' ');
    }
    if answered {
        zh += "没有这条提示不代表本站验证过模型。";
        en += "Absence of a notice does not mean the site verified the model. ";
    }
    if seller {
        let left = p["exitAtMs"].as_i64().unwrap_or(0) - p["atMs"].as_i64().unwrap_or(0);
        if answered {
            zh += "变化累计满 30 分钟，买家可退掉剩余天数。请求统计按最近 7 天滚动更新。";
            en += "Buyers can leave after 30 minutes of changes. Request counts use a rolling 7-day window.";
        } else if left > 0 {
            let minutes = (left + 59_999) / 60_000;
            zh += &format!("{minutes} 分钟内改回，买家不会收到通知，也不能因此退出。");
            en += &format!(
                "Restore the original service within {minutes} minutes and buyers won’t be notified or able to leave over this change."
            );
        } else {
            zh += "买家现在可以退掉剩余天数，改回后将不能因此退出。";
            en += "Buyers can leave with a refund for the remaining days until you restore the original service.";
        }
    } else {
        zh += "你可以退掉剩余天数，或换一个。";
        en += "You can get a refund for the remaining days or switch Shares.";
        if p["confirm"] == true {
            if p["higher"] == true {
                zh += "下期还会涨价。";
                en += " The price will also increase.";
            }
            zh += "请确认是否按新内容续订，未确认将到期结束，不扣款。";
            en += " Confirm the new terms to renew. Otherwise the subscription ends without a charge.";
        }
    }
    LocalizedCopy {
        title_zh: format!("{share} 的服务有变化"),
        title_en: format!("Service changed on {share}"),
        zh,
        en,
    }
}

pub(super) fn copy(event: &str, p: &Value) -> Option<LocalizedCopy> {
    if !matches!(
        event,
        "share_daily_renewal" | "share_daily_renewal_short" | "share_daily_paused"
    ) {
        return None;
    }
    let entry = kind(event)?;
    let when = |key: &str| {
        p[key]
            .as_i64()
            .and_then(DateTime::from_timestamp_millis)
            .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_default()
    };
    let mut title_zh = entry.subject_zh;
    let mut title_en = entry.subject_en;
    let at = when("atMs");
    let gap = cents(p);
    let amount = format!("${}.{:02}", gap / 100, gap % 100);
    let (mut zh, mut en) = if event == "share_daily_paused" {
        let until = when("deadlineMs");
        match p["reason"].as_str() {
            Some("finance_hold") => (
                "平台正在核对资金，续订会在恢复后自动继续，不用充值。核对期间不计入保留期限。".into(),
                "The platform is checking funds. Renewal will resume automatically. No top-up is needed and the grace period is on hold.".into()),
            Some("balance") if gap > 0 => {
                // Other unpaid renewals come first, so the gap can exceed this price.
                let price = p["amountUnits"].as_str().and_then(|n| n.parse::<i64>().ok()).unwrap_or(i64::MAX);
                let more = p["shortfallUnits"].as_str().and_then(|n| n.parse::<i64>().ok()).is_some_and(|n| n > price);
                let (zh, en) = if more { ("连同先扣款的订阅，", " (including renewals charged first)") } else { ("", "") };
                (format!("服务已暂停，{zh}续订还差 {amount}。请在 {until} 前补足，补足后自动恢复。"),
                 format!("Service is paused. Top up the remaining {amount}{en} by {until} to resume automatically."))
            }
            Some("balance") => ("余额不够续订，服务已暂停，补足后自动恢复。".into(),
                "Service is paused because the balance does not cover the renewal. It resumes after a top-up.".into()),
            _ => ("服务暂不可用，恢复后自动尝试续订，暂停期间不扣款。".into(),
                "Service is unavailable. Renewal will retry automatically after recovery. There is no charge during the pause.".into()),
        }
    } else if event == "share_daily_renewal_short" {
        let n = p["count"].as_u64().unwrap_or(1);
        let noun = if n == 1 { "renewal" } else { "renewals" };
        (
            format!(
                "24 小时内有 {n} 份订阅余额不足，合计还差 {amount}。请在 {at} 前补足，逾期将停服。"
            ),
            format!(
                "Your balance falls short on {n} {noun} in the next 24 hours. Top up {amount} in total before {at} to avoid interruption."
            ),
        )
    } else if p["confirm"] == true && p["changes"].as_array().is_some_and(|v| !v.is_empty()) {
        title_zh = "请确认是否续订";
        title_en = "Confirm your renewal";
        let copy = changed(p);
        let mut zh = format!("{}到期时间为 {at}。", copy.zh);
        let mut en = format!("{} Your period ends at {at}.", copy.en);
        if gap > 0 {
            zh += &format!("确认后还差 {amount}。");
            en += &format!(" If you accept, top up {amount} before then.");
        }
        (zh, en)
    } else if p["confirm"] == true {
        title_zh = "请先确认续订新价格";
        title_en = "Confirm the new renewal price";
        let (mut zh, mut en) = if p["termChanged"] == true {
            title_zh = "请确认续订天数";
            title_en = "Confirm your renewal term";
            (
                format!("请在 {at} 前确认，未确认将到期结束。"),
                format!("Confirm before {at} or your subscription will end."),
            )
        } else {
            (
                format!("请在 {at} 前确认涨价，未确认将到期结束。"),
                format!("Accept the higher price before {at} or your subscription will end."),
            )
        };
        if gap > 0 {
            zh += &format!("确认后还差 {amount}，到期前未补足将停服。");
            en += &format!(" If you accept, top up {amount} before then to avoid interruption.");
        }
        (zh, en)
    } else if p["financeHold"] == true {
        ("平台正在核对资金，恢复后会自动尝试续订，不用充值。".into(),
         "The platform is checking funds. Renewal will retry automatically. No top-up is needed.".into())
    } else if gap > 0 {
        title_zh = "余额不够续订";
        title_en = "Insufficient balance for renewal";
        (
            format!("续订还差 {amount}，未补足将于 {at} 停服。"),
            format!("Top up {amount} to avoid a service interruption at {at}."),
        )
    } else if p["shortfallUnits"].is_null() {
        // Written before the balance check existed. Never claim it is covered.
        (
            format!("到期自动续订（{at}），请留足余额。"),
            format!("It renews automatically at {at}. Keep enough balance."),
        )
    } else {
        (
            format!("余额足够，到期自动扣款（{at}）。"),
            format!("Your balance covers the renewal. It will be charged automatically at {at}."),
        )
    };
    if let (Some(days), Some(total)) = (p["days"].as_i64(), dollars(p)) {
        if p["termChanged"] == true {
            zh = format!("卖家已关闭 7 天选项。下期 {days} 天，共 {total}。{zh}");
            en = format!(
                "The seller no longer offers 7 days. The next {days} days cost {total}. {en}"
            );
        } else {
            zh = format!("下期 {days} 天，共 {total}。{zh}");
            en = format!("The next {days} days cost {total}. {en}");
        }
    }
    if event == "share_daily_renewal"
        && let Some((extra_zh, extra_en)) = suggestion(&p["fit"], p["days"] == 7)
    {
        zh.push_str(&extra_zh);
        en.push(' ');
        en.push_str(&extra_en);
    }
    Some(LocalizedCopy {
        title_zh: title_zh.into(),
        title_en: title_en.into(),
        zh,
        en,
    })
}

/// Same bounds and return path as walletTopupHref. Keep the subscription
/// link as well, especially when the buyer must accept a price increase.
pub(super) fn topup(item: &Claimed, destination: &str) -> Option<String> {
    let gap = cents(&item.payload);
    if gap == 0 || delivery::purpose(item) != Some("share_daily_renewal_notice") {
        return None;
    }
    let mut url = reqwest::Url::parse(destination)
        .ok()?
        .join("/account/wallet/")
        .ok()?;
    let n = gap.clamp(100, 100_000);
    url.query_pairs_mut()
        .append_pair("amount", &format!("{}.{:02}", n / 100, n % 100))
        .append_pair("returnTo", "/share-market/?view=mine");
    Some(url.to_string())
}
