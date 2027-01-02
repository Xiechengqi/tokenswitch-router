//! Share and Token updates use the same event snapshot in all three channels.
use super::*;

pub(crate) fn action(event: &str, p: &Value) -> Option<&'static str> {
    Some(match event {
        "share_pool_reached" if p["role"] == "provider" => "上线 Share / Bring Share online",
        "share_pool_reached" | "share_pool_bound" | "share_pool_failed" => {
            "查看拼团 / View group buy"
        }
        "share_daily_self_use" | "share_daily_private_use" => "查看挂售 / View listings",
        "share_daily_ended" if p["trial"] == true => {
            if p["rentalsPaused"] == true {
                "打开 Share 市场 / Open Share market"
            } else if trial_offer(p).is_some() {
                "查看并购买 / View and buy"
            } else {
                "看看其他 Share / Browse Shares"
            }
        }
        "share_daily_ended" if p["role"] == "provider" => "查看挂售 / View listings",
        "share_daily_ended" | "share_daily_exit_available" if p["items"].is_array() => {
            "查看订阅 / View subscriptions"
        }
        "token_restricted" if p["items"].is_array() => "查看订单 / View orders",
        "share_daily_failed"
        | "share_daily_ended"
        | "share_daily_declined"
        | "share_daily_exit_available" => "查看订阅 / View subscription",
        "share_termination_updated" => "查看退租进度 / View rental termination",
        "token_unlist_failed" | "token_offer_changed" | "token_source_expiring" => {
            "查看挂售 / View listings"
        }
        "token_restricted" | "token_released" | "token_dismissed" | "token_refunded"
        | "token_matured" => "查看订单 / View order",
        _ => return None,
    })
}

pub(super) fn trial_offer(p: &Value) -> Option<(&str, i64)> {
    if p["rentalsPaused"] == true {
        return None;
    }
    let daily = p["minDailyUsd"].as_i64().filter(|n| *n > 0)?;
    Some((email::field(p, "offerId")?, daily))
}

fn utc(ms: &Value, external: bool, compact: bool) -> Option<(String, String)> {
    let at = DateTime::from_timestamp_millis(ms.as_i64()?)?;
    if external {
        let time = at.format("%Y-%m-%d %H:%M UTC").to_string();
        return Some((time.clone(), time));
    }
    Some((
        at.format(if compact {
            "%-m月%-d日 %H:%M（UTC）"
        } else {
            "%-m 月 %-d 日 %H:%M（UTC）"
        })
        .to_string(),
        at.format("%b %-d at %H:%M UTC").to_string(),
    ))
}

// Before a Chinese word, separate the bare UTC suffix from the word.
// The bell already ends the timestamp with a closing parenthesis.
fn utc_before_han(ms: &Value, external: bool, compact: bool) -> Option<(String, String)> {
    let (mut zh, en) = utc(ms, external, compact)?;
    if external {
        zh.push(' ');
    }
    Some((zh, en))
}

pub(super) fn listing_expiring(p: &Value, external: bool) -> Option<LocalizedCopy> {
    let items = p["items"].as_array()?;
    let first = items.first()?;
    let single = items.len() == 1;
    let total = |key: &str| {
        items
            .iter()
            .try_fold(0_u64, |sum, v| sum.checked_add(v[key].as_u64()?))
    };
    let n = total("listings")?;
    let m = total("subscriptions")?;
    let listings = |count| if count == 1 { "listing" } else { "listings" };
    let name = |v: &Value| {
        v["client"]
            .as_str()
            .map(crate::client_clock::client_name)
            .filter(|s| *s != "Client")
            .map(|s| format!("Client {s}"))
    };
    let label = name(first);
    let zh_name = label.as_deref().unwrap_or("你的 Client");
    let en_name = label.as_deref().unwrap_or("Your Client");
    let (title_zh, title_en) = match p["stage"].as_i64()? {
        24 => (
            format!("不到 24 小时，{n} 份挂售会下架"),
            format!("{n} {} will be removed within 24 hours", listings(n)),
        ),
        72 => {
            let zh = if single { zh_name } else { "这些 Client" };
            let en = if single {
                label.as_deref().unwrap_or("your Client")
            } else {
                "your Clients"
            };
            (
                format!("{zh} 再不上线，{n} 份挂售会下架"),
                format!("Bring {en} back to keep {n} {}", listings(n)),
            )
        }
        _ => return None,
    };
    // Keep complete UTC dates in the stored-language copy. The bell converts
    // these to the viewer's clock, including across a year boundary.
    let date = |ms: &Value| utc(ms, true, false).map(|(time, _)| time);
    let (mut zh, mut en) = if single {
        let since = date(&first["lastSeenMs"])?;
        let deadline = date(&first["deadlineMs"])?;
        (
            format!("{zh_name} 从 {since} 起离线。{deadline} 前没恢复，"),
            format!("{en_name} has been offline since {since}. If it is not back by {deadline}, "),
        )
    } else {
        (
            "如果这些 Client 没在各自的期限前恢复，".into(),
            "If these Clients are not back by their deadlines, ".into(),
        )
    };
    zh += &format!("{n} 份挂售会下架");
    en += &format!("{n} {} will be removed", listings(n));
    if m > 0 {
        zh += &format!("，{m} 份订阅会结束，没用完的费用退给买家");
        let unit = if m == 1 {
            "subscription"
        } else {
            "subscriptions"
        };
        en += &format!(", {m} {unit} will end and buyers will be refunded for unused time");
    }
    if items.iter().any(|v| v["resumes"] == true) {
        zh += if n == 1 {
            "。启动 Client 并联网后，挂售会自动恢复。"
        } else {
            "。启动 Client 并联网后，原先在售的挂售会自动恢复。"
        };
        en += if single {
            ". Start the Client and connect it to the internet."
        } else {
            ". Start the Clients and connect them to the internet."
        };
        en += if n == 1 {
            " Your listing will resume automatically."
        } else {
            " Previously active listings will resume automatically."
        };
    } else if single {
        zh += "。启动 Client 并联网，就能保留挂售。";
        en += if n == 1 {
            ". Start the Client and connect it to the internet to keep your listing."
        } else {
            ". Start the Client and connect it to the internet to keep your listings."
        };
    } else {
        zh += "。启动这些 Client 并联网，就能保留挂售。";
        en += ". Start the Clients and connect them to the internet to keep your listings.";
    }
    if !single {
        let line = if external { "\n\n" } else { "\n" };
        for v in items.iter().take(5) {
            let label = name(v);
            let deadline = date(&v["deadlineMs"])?;
            let count = v["listings"].as_u64()?;
            zh += &format!(
                "{line}{}，{deadline} 前，{count} 份挂售",
                label.as_deref().unwrap_or("你的 Client")
            );
            en += &format!(
                "{line}{} · by {deadline} · {count} {}",
                label.as_deref().unwrap_or("Your Client"),
                listings(count)
            );
        }
        if items.len() > 5 {
            zh += &format!("{line}等 {} 台", items.len());
            en += &format!("{line}and {} more", items.len() - 5);
        }
    }
    Some(LocalizedCopy {
        title_zh,
        title_en,
        zh,
        en,
    })
}

fn source_expiry(p: &Value, external: bool) -> (String, String) {
    let name = p["share"]
        .as_str()
        .filter(|s| !s.contains('@') && !s.contains(char::is_control))
        .unwrap_or("Share");
    let Some((zh, en)) = utc(&p["expiresMs"], external, true) else {
        return (
            "来源核验快到期了。请在挂售页查看到期日。".into(),
            "Source verification expires soon. Check the date in your listings.".into(),
        );
    };
    if p["lastDay"] == true && p["pending"] == true {
        let (when_zh, when_en) = if p["today"] == true {
            (format!(" {zh} "), format!("on {en}"))
        } else {
            ("明天".into(), "tomorrow".into())
        };
        (
            format!(
                "{name} 的来源核验{when_zh}到期，续期申请站长还没处理。到期会先停止接单，通过后自动恢复。"
            ),
            format!(
                "Source verification for {name} expires {when_en}. The site admin hasn’t reviewed your renewal request yet. Orders will stop at expiry and resume automatically after approval."
            ),
        )
    } else {
        (
            format!("{name} 的来源核验 {zh} 到期，到期就停止接单。现在申请续期，通过后不中断。"),
            format!(
                "Source verification for {name} expires on {en}. Orders will stop then. Request renewal now to keep taking orders if approved in time."
            ),
        )
    }
}

/// The result of a renewal asked for while the earlier check still held.
fn source_renewal(event: &str, p: &Value, external: bool) -> Option<[(String, String); 2]> {
    Some(if event == "token_source_verified" {
        let (zh, en) = utc(&p["validUntilMs"], external, true)?;
        [
            (
                "自定义来源核验已续期".into(),
                "Custom source verification renewed".into(),
            ),
            (
                format!("来源核验已续到 {zh}。正在挂售的模型继续接单，不用重新挂售。"),
                format!(
                    "The source is now verified until {en}. Current listings keep taking orders. You do not need to list again."
                ),
            ),
        ]
    } else {
        let (zh, en) = utc_before_han(&p["validUntilMs"], external, true)?;
        [
            (
                "自定义来源续期未通过".into(),
                "Custom source renewal declined".into(),
            ),
            (
                format!("续期申请未通过。{zh}前照常接单，到期就停止接单。"),
                format!(
                    "Your renewal request was declined. Orders continue until {en} and stop then."
                ),
            ),
        ]
    })
}

fn ended(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "balance" => ("余额不够续订。", "There was not enough balance to renew."),
        "cancelled" => ("买家取消了续订。", "The buyer turned off renewal."),
        "seller_declined" => ("卖家不再续订。", "The seller declined renewal."),
        "price_not_confirmed" => (
            "买家没有确认新价格。",
            "The buyer did not confirm the new price.",
        ),
        "content_not_confirmed" => (
            "买家没有确认服务变更。",
            "The buyer did not accept the service changes.",
        ),
        "offer_closed" | "share_deleted" => {
            ("Share 已下架。", "The Share was taken off the market.")
        }
        "client_gone" => (
            "卖家的 Client 连续 7 天没有上线。",
            "The seller’s Client was offline for 7 consecutive days.",
        ),
        "unavailable" => (
            "续订时 Share 一直不可用。",
            "The Share stayed unavailable during renewal.",
        ),
        "client_retired" | "client_subdomain_takeover" => (
            "原设备已停止提供这个 Share。",
            "The original device stopped serving this Share.",
        ),
        "owner_changed" => ("Share 已更换卖家。", "The Share changed sellers."),
        "exit" => ("买家已提前退出。", "The buyer left early."),
        _ => ("订阅已结束。", "The subscription ended."),
    }
}

fn seller_exit(p: &Value) -> Option<(String, String)> {
    let (zh, en) = match p["cause"].as_str()? {
        "outage" => {
            let minutes = p["downMs"].as_i64()?.checked_add(30_000)? / 60_000;
            let zh = outage_duration(minutes, true);
            let en = outage_duration(minutes, false);
            let (mut zh, mut en) = match (p["window"].as_str()?, p["platform"] == true) {
                ("continuous" | "week", true) => (
                    format!("平台停机 {zh}"),
                    format!("the platform was down for {en}"),
                ),
                ("continuous", false) => (
                    format!("你的 Share 连续中断 {zh}"),
                    format!("your Share was down for {en} in a row"),
                ),
                ("week", false) => (
                    format!("你的 Share 7 天内共中断 {zh}"),
                    format!("your Share was down for a total of {en} in 7 days"),
                ),
                _ => return None,
            };
            if let Some(ms) = p["platformMs"].as_i64() {
                let part = ms.checked_add(30_000)? / 60_000;
                zh.push_str(&format!("，其中平台停机 {}", outage_duration(part, true)));
                en.push_str(&format!(
                    ", including {} of platform downtime",
                    outage_duration(part, false)
                ));
            }
            return Some((
                format!("买家已提前退出：{zh}。"),
                format!("The buyer left early because {en}."),
            ));
        }
        "private_use" => (
            "租期内你自己也在用",
            "you also used the Share during the rental",
        ),
        "downgraded" | "plan" => ("套餐变了", "the plan changed"),
        "provider" => ("供应商变了", "the provider changed"),
        "model" => ("固定模型变了", "the fixed model changed"),
        "removed" => (
            "用过的模型不能选了",
            "a previously used model was no longer available",
        ),
        "answered" => (
            "上游报告的回答模型与挂售不符",
            "the upstream reported a different model from the one listed",
        ),
        _ => return None,
    };
    Some((
        format!("买家已提前退出：{zh}。"),
        format!("The buyer left early because {en}."),
    ))
}

fn paid_end_reason(reason: &str, buyer: bool) -> (&'static str, &'static str) {
    match reason {
        "exit" if buyer => ("你已提前退出。", "You left early."),
        "cancelled" if buyer => ("你关闭了续订。", "You turned off renewal."),
        "balance" if buyer => ("余额不够，没有续订。", "Your balance was too low to renew."),
        "price_not_confirmed" if buyer => (
            "你没有确认新价格，没有续订。",
            "You did not confirm the new price, so it was not renewed.",
        ),
        "content_not_confirmed" if buyer => (
            "你没有确认服务变更，没有续订。",
            "You did not accept the service changes, so it was not renewed.",
        ),
        _ => ended(reason),
    }
}

fn paid_end_body(reason: &str, p: &Value) -> (String, String) {
    let buyer = p["role"] == "buyer";
    if reason == "client_gone" {
        return if buyer {
            let (zh, en) = ended(reason);
            (
                format!("{zh}订阅已结束，剩余的钱已退回。"),
                format!("{en} Your subscription ended and the remaining balance was refunded."),
            )
        } else if p["share"].is_string() {
            let share = daily_share(p);
            (
                format!("Client 连续 7 天没有上线，{share} 的挂售已下架。"),
                format!(
                    "Your Client was offline for 7 consecutive days. The listing for {share} was removed."
                ),
            )
        } else {
            (
                "Client 连续 7 天没有上线，挂售已下架。".into(),
                "Your Client was offline for 7 consecutive days. The listing was removed.".into(),
            )
        };
    }
    let (zh, en) = paid_end_reason(reason, buyer);
    let cause = (reason == "exit" && p["role"] == "provider")
        .then(|| seller_exit(p))
        .flatten();
    let (zh, en) = cause
        .as_ref()
        .map_or((zh, en), |(zh, en)| (zh.as_str(), en.as_str()));
    match client::positive_units(p, "refundUnits") {
        Some(amount) if buyer => (
            format!("{zh}服务已停止，剩余时间的费用 {amount} 已退回钱包，不会再扣续订费。"),
            format!(
                "{en} The service has stopped. {amount} for the remaining time is back in your wallet. There will be no further renewal charges."
            ),
        ),
        Some(amount) => (
            format!("{zh}剩余时间的费用 {amount} 已退给买家。"),
            format!("{en} {amount} for the remaining time was refunded to the buyer."),
        ),
        None => (
            format!("{zh}这份订阅不会再扣续订费。"),
            format!("{en} There will be no further renewal charges."),
        ),
    }
}

fn trial_body(reason: &str, p: &Value) -> (String, String) {
    let (mut zh, mut en) = match (reason, p["trialUsdMicros"].as_i64()) {
        // The policy may have changed since this trial started, so no length here.
        ("trial_over", _) => ("试用时间已到。".into(), "Your trial time is up.".into()),
        // Only a quota equal to the current policy can end as spent.
        ("trial_spent", Some(micros)) => {
            let usd = format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000);
            let usd = usd.trim_end_matches('0').trim_end_matches('.');
            (
                format!("{usd} 试用额度已用完。"),
                format!("You used all {usd} of your trial quota."),
            )
        }
        ("trial_failed", _) if p["canRetry"] == true && p["rentalsPaused"] != true => (
            "这次不算，可以再试。".into(),
            "This attempt does not count. You can try again.".into(),
        ),
        ("trial_failed", _) => (
            "卖家的设备没有完成开通。".into(),
            "The seller’s device did not set it up.".into(),
        ),
        _ => {
            let (zh, en) = ended(reason);
            (
                format!("{zh}试用提前结束。"),
                format!("{en} Your trial ended early."),
            )
        }
    };
    zh.push_str("没有扣款。");
    en.push_str(" You were not charged.");
    if reason != "trial_failed" {
        zh.push_str("新请求会被拒绝。");
        en.push_str(" New requests will be rejected.");
    }
    if p["rentalsPaused"] == true {
        zh += "现在暂停了新的租用。";
        en += " New rentals are paused right now.";
    } else if let Some((_, daily)) = trial_offer(p)
        && let Some(cents) = p["startingPriceCents"].as_i64()
    {
        let price = format!("${}.{:02}", cents / 100, cents % 100);
        zh.push_str(&format!("每天 ${daily} 额度，30 天 {price} 起。"));
        en.push_str(&format!(
            " A ${daily} daily quota starts at {price} for 30 days."
        ));
    }
    (zh, en)
}

fn exit_body(reason: &str) -> (String, String) {
    let (zh, en) = match reason {
        "private_use" => (
            "卖家超出了整租账号的自查额度。",
            "The seller exceeded the account's self-check allowance.",
        ),
        "downgraded" => ("整租账号的套餐降级了。", "The account was downgraded."),
        _ => (
            "Share 长时间不可用。",
            "The Share was unavailable for an extended period.",
        ),
    };
    (
        format!("{zh}你可以继续使用，也可以提前退出，退回剩余天数的费用。"),
        format!("{en} You can stay or leave now for a refund of the remaining days."),
    )
}

fn money(units: i128) -> String {
    email::unit_amount(units).replacen("USD ", "$", 1)
}

fn share_batch(event: &str, items: &[Value], reason: &str, seller: bool) -> LocalizedCopy {
    // Keep first appearance order. Several buyers can lose the same listing.
    let mut positions = std::collections::HashMap::new();
    let mut shares: Vec<(&str, i128)> = Vec::new();
    let mut total = 0;
    for item in items {
        let key = item["shareId"]
            .as_str()
            .or_else(|| item["subscriptionId"].as_str());
        let index = *positions.entry(key).or_insert_with(|| {
            shares.push((daily_share(item), 0));
            shares.len() - 1
        });
        let refund = item["refundUnits"]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
            .max(0);
        shares[index].1 += i128::from(refund);
        total += i128::from(refund);
    }
    let n = if seller { items.len() } else { shares.len() };
    let (title_zh, title_en, mut zh, mut en) = if event == "share_daily_exit_available" {
        let (zh, en) = exit_body(reason);
        (
            format!("{n} 份订阅可以提前退出并退款"),
            if n == 1 {
                "You can leave 1 subscription with a refund".into()
            } else {
                format!("You can leave {n} subscriptions with a refund")
            },
            zh,
            en,
        )
    } else if seller && reason == "client_gone" {
        let count = shares.len();
        let subscriptions = items
            .iter()
            .filter(|item| item["subscriptionId"].is_string())
            .count();
        let (mut zh, mut en) = if count == 1 {
            (
                "Client 连续 7 天没有上线，挂售已下架。".to_owned(),
                "Your Client was offline for 7 consecutive days. The listing was removed."
                    .to_owned(),
            )
        } else {
            (
                "Client 连续 7 天没有上线，这些挂售已下架。".to_owned(),
                "Your Client was offline for 7 consecutive days. These listings were removed."
                    .to_owned(),
            )
        };
        if subscriptions > 0 {
            zh += &format!("{subscriptions} 份订阅已结束");
            en += &format!(
                " {subscriptions} {} ended.",
                if subscriptions == 1 {
                    "subscription"
                } else {
                    "subscriptions"
                }
            );
            if total > 0 {
                let amount = money(total);
                zh += &format!("，没用完的费用共 {amount} 已退给买家");
                en += &format!(" Buyers received a total of {amount} for unused time.");
            }
            zh.push('。');
        }
        (
            format!("{count} 份挂售已下架"),
            format!(
                "{count} {} removed",
                if count == 1 { "listing" } else { "listings" }
            ),
            zh,
            en,
        )
    } else {
        let (zh, en) = paid_end_reason(reason, !seller);
        let (mut zh, mut en) = (zh.to_owned(), en.to_owned());
        if total > 0 {
            let amount = money(total);
            if seller {
                zh += &format!("剩余时间的费用共 {amount} 已退给买家。");
                en +=
                    &format!(" A total of {amount} for the remaining time was refunded to buyers.");
            } else {
                zh += &format!("剩余时间的费用共 {amount} 已退回钱包，");
                en +=
                    &format!(" A total of {amount} for the remaining time is back in your wallet.");
            }
        }
        if seller {
            (
                format!("{n} 份订阅已结束"),
                format!("{n} subscriptions have ended"),
                zh,
                en,
            )
        } else {
            zh += "不会再扣续订费。";
            en += " There will be no further renewal charges.";
            (
                format!("{n} 份 Share 订阅已结束"),
                if n == 1 {
                    "1 Share subscription has ended".into()
                } else {
                    format!("{n} Share subscriptions have ended")
                },
                zh,
                en,
            )
        }
    };
    let list = |zh| {
        daily_list(&shares, zh, "个 Share", |&(name, refund)| {
            if !seller && refund > 0 {
                format!("{name} {}", money(refund))
            } else {
                name.into()
            }
        })
    };
    zh += &format!("\n{}", list(true));
    en += &format!("\n{}", list(false));
    LocalizedCopy {
        title_zh,
        title_en,
        zh,
        en,
    }
}

fn hold_batch(items: &[Value], seller: bool) -> LocalizedCopy {
    let n = items.len();
    let mut models = std::collections::BTreeMap::new();
    for item in items {
        *models.entry(model(item)).or_insert(0) += 1;
    }
    let mut models: Vec<_> = models.into_iter().collect();
    models.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
    let list = |zh| {
        daily_list(&models, zh, "个模型", |(name, count)| {
            format!("{name} ×{count}")
        })
    };
    let sum = items.iter().try_fold(0_i128, |sum, item| {
        let units = item
            .get("earningUnits")
            .filter(|_| seller)
            .unwrap_or(&item["amountUnits"]);
        let amount = units.as_str()?.parse::<i64>().ok().filter(|v| *v >= 0)?;
        Some(sum + i128::from(amount))
    });
    let (title_zh, title_en, mut zh, mut en) = if seller {
        (
            format!("{n} 笔 Token 订单收益已冻结"),
            format!("Earnings on {n} Token orders are on hold"),
            sum.map_or_else(
                || "暂不结算。".into(),
                |v| format!("共 {}，暂不结算。", money(v)),
            ),
            sum.map_or_else(
                || "Settlement is on hold.".into(),
                |v| format!("A total of {} is on hold.", money(v)),
            ),
        )
    } else {
        (
            format!("{n} 笔 Token 订单的卖家收益已冻结"),
            format!("Seller earnings on {n} Token orders are on hold"),
            sum.map_or_else(String::new, |v| format!("订单共 {}。", money(v))),
            sum.map_or_else(String::new, |v| format!("The orders total {}.", money(v))),
        )
    };
    if items.iter().all(|i| i["restrictionKind"] == "evidence") {
        zh += "平台在核对这些订单。";
        en += " We are reviewing these orders.";
    } else {
        zh += "请查看订单。";
        en += " Check the orders for details.";
    }
    LocalizedCopy {
        title_zh,
        title_en,
        zh: format!("{zh}\n{}", list(true)),
        en: format!("{}\n{}", en.trim(), list(false)),
    }
}

pub(super) fn copy(event: &str, p: &Value, external: bool) -> Option<LocalizedCopy> {
    let entry = kind(event)?;
    let mut title = (entry.subject_zh, entry.subject_en);
    let seller = p["role"] == "provider";
    let reason = p["reason"].as_str().unwrap_or_default();
    if let Some(items) = p["items"].as_array().filter(|v| v.len() >= 2) {
        match event {
            "share_daily_ended" | "share_daily_exit_available" => {
                return Some(share_batch(event, items, reason, seller));
            }
            "token_restricted" => return Some(hold_batch(items, seller)),
            _ => {}
        }
    }
    let (zh, en) = match event {
        "share_pool_reached" => {
            let (zh, en) = utc_before_han(&p["bindByMs"], external, false).unwrap_or_else(|| ("截止时间".into(), "the deadline".into()));
            if seller {
                title = if p["reminder"] == true {
                    ("拼团上线还剩不到 6 小时", "Less than 6 hours to bring your Share online")
                } else {
                    ("拼团已成团，请上线 Share", "Group buy ready, bring your Share online")
                };
                (format!("拼团已成团，请在 {zh}前上线 Share。没按时上线，买家全额退款，你 7 天内不能再发起拼团。"),
                 format!("Bring your Share online by {en}. If you miss the deadline, buyers get a full refund and you cannot start another group buy for 7 days."))
            } else {
                (format!("人数够了，卖家要在 {zh}前上线 Share。没按时上线就全额退回，不收费。"),
                 format!("Enough buyers joined. The seller must bring the Share online by {en}. Otherwise all reserved funds are released without charge."))
            }
        }
        "share_pool_bound" => {
            let (zh, en) = utc_before_han(&p["startsMs"], external, false).unwrap_or_else(|| ("下次每日重置时".into(), "the next daily reset".into()));
            (format!("Share 已上线，额度从 {zh}开始使用，到时才扣款。"),
             format!("The Share is online. Your quota starts on {en}. You will only be charged then."))
        }
        "share_pool_failed" => {
            title = ("拼团未成功", "Group buy fell through");
            let (zh, en) = match reason {
                "target_missed" => ("截止前没凑满。", "Too few buyers joined by the deadline."),
                "cancelled" | "gave_up" => ("卖家取消了拼团。", "The seller cancelled the group buy."),
                "not_delivered" => ("卖家没按时上线 Share。", "The seller missed the deadline to bring the Share online."),
                _ => ("拼团已结束。", "The group buy ended."),
            };
            if seller {
                let mut body = (format!("{zh}买家已全额退款。"), format!("{en} Buyers received a full refund."));
                if reason == "not_delivered" {
                    body.0.push_str("你 7 天内不能再发起拼团。");
                    body.1.push_str(" You cannot start another group buy for 7 days.");
                }
                body
            } else {
                let amount = dollars(p).unwrap_or_default();
                (format!("{zh}冻结的 {amount} 已退回，没有扣款。"),
                 format!("{en} The reserved funds ({amount}) are available again. You were not charged."))
            }
        }
        "share_daily_sold" | "share_daily_started" => {
            let sold = event == "share_daily_sold";
            let expanded = p["expanded"] == true;
            let renewed = p["renewed"] == true;
            let amount = dollars(p)?;
            title = match (sold, expanded, renewed) {
                (true, true, _) => ("买家加量了", "Buyer increased their quota"),
                (false, true, _) => ("加量已生效", "Quota increase is active"),
                (true, _, true) => ("买家续订了", "Buyer renewed"),
                (false, _, true) => ("Share 已续订", "Share renewed"),
                (true, _, _) => ("卖出一份 Share 额度", "Share quota sold"),
                (false, _, _) => ("Share 额度已开通", "Share quota is ready"),
            };
            let (mut zh, mut en) = if p["whole"] == true {
                ("整租".to_owned(), "Whole Share".to_owned())
            } else {
                let daily = p["dailyUsd"].as_i64()?;
                if expanded {
                    (format!("加到每天 ${daily}"), format!("Increased to ${daily} a day"))
                } else {
                    (format!("每天 ${daily}"), format!("${daily} a day"))
                }
            };
            if let Some(days) = p["days"].as_i64() {
                let unit = if days == 1 { "day" } else { "days" };
                let (period_zh, period_en) = if expanded {
                    (format!("，本期还有 {days} 天"), format!(" with {days} {unit} left this period"))
                } else if renewed {
                    (format!("，续 {days} 天"), format!(" for {days} more {unit}"))
                } else {
                    (format!("，共 {days} 天"), format!(" for {days} {unit}"))
                };
                zh.push_str(&period_zh);
                en.push_str(&period_en);
            }
            if sold && expanded {
                (format!("{zh}。买家为加量付了 {amount}。"), format!("{en}. The buyer paid {amount} for the increase."))
            } else if sold {
                (format!("{zh}。买家付了 {amount}。"), format!("{en}. The buyer paid {amount}."))
            } else {
                (format!("{zh}，已扣 {amount}。"), format!("{en}. You were charged {amount}."))
            }
        }
        "share_daily_order_waiting" if !p["count"].is_i64() => (
            "有已付款的订单没能开始，请查看挂售。".into(),
            "Paid orders could not start. Check your listings.".into(),
        ),
        "share_daily_order_waiting" => {
            let share = daily_share(p);
            let amount = dollars(p)?;
            let n = p["count"].as_i64()?;
            let (until, by) = utc_before_han(&p["deadlineMs"], external, true)?;
            let (zh, en) = if p["offline"] == true {
                ("Client 离线，请打开它。", "Your Client is offline. Please start it.")
            } else {
                ("Share 现在不可用。", "The Share is unavailable.")
            };
            let orders = if n == 1 { "paid order" } else { "paid orders" };
            (format!("{share} 有 {n} 笔已付款的订单没能开始，共 {amount}。{zh}{until}前恢复就自动开通，否则退给买家。"),
             format!("{n} {orders} for {share} could not start, totaling {amount}. {en} Restore service by {by} for automatic activation. Otherwise buyers will be refunded."))
        }
        "share_daily_paused" if p["waitingStart"] == true => {
            title = ("订阅还没开始", "Your subscription hasn’t started yet");
            let share = daily_share(p);
            let days = p["days"].as_i64()?;
            let amount = dollars(p)?;
            let (zh, en) = utc_before_han(&p["deadlineMs"], external, true).map(|(zh,en)| (
                format!("{zh}前没恢复就全额退回。"),
                format!(" If service hasn’t resumed by {en}, you’ll get a full refund.")
            )).unwrap_or_default();
            (format!("{share} 暂时用不了。恢复后自动开始，算满 {days} 天。{zh}{amount} 已冻结，没有扣款。"),
             format!("{share} is temporarily unavailable. Your full {days} days will start automatically when service resumes.{en} {amount} is reserved. You haven’t been charged."))
        }
        "share_daily_failed" if reason == "start_unavailable" => {
            let amount = dollars(p)?;
            (format!("等了 24 小时，卖家的 Share 一直不可用，没有扣款。{amount} 已退回钱包可用余额。"),
             format!("The seller’s Share was unavailable for 24 hours. You weren’t charged. {amount} is available in your wallet again."))
        }
        "share_daily_failed" => {
            let amount = dollars(p).unwrap_or_default();
            if p["expanded"] == true {
                title = ("每日额度加量失败", "Quota increase failed");
                // The subscription itself may have ended together with the increase.
                let kept = p["kept"] == true;
                (format!("加量失败，{amount} 已退回钱包可用余额。{}", if kept { "原有额度不受影响。" } else { "" }),
                 format!("The increase failed. {amount} is available in your wallet again.{}", if kept { " Your original quota is unchanged." } else { "" }))
            } else {
                (format!("额度没开通，{amount} 已退回钱包可用余额。"),
                 format!("Your quota did not start. {amount} is available in your wallet again."))
            }
        }
        "share_daily_ended" if p["trial"] == true => {
            title = if reason == "trial_failed" {
                ("试用没有开通", "Your trial did not start")
            } else {
                ("试用已结束", "Your trial has ended")
            };
            trial_body(reason, p)
        }
        "share_daily_ended" => {
            if seller && reason == "client_gone" {
                title = ("挂售已下架", "Listing removed");
            }
            paid_end_body(reason, p)
        }
        "share_daily_declined" => {
            let end = utc_before_han(&p["atMs"], external, false);
            if p["declined"] != true {
                let (zh, en) = end.unwrap_or_else(|| ("本期结束".into(), "the end of this period".into()));
                (format!("卖家已恢复续订。请在 {zh}前查看续订设置和余额。"),
                 format!("The seller allows renewal again. Check your renewal settings and balance before {en}."))
            } else if let Some((zh, en)) = end {
                (format!("卖家不再续订，额度到 {zh}结束。本期不受影响，下期不扣款。"),
                 format!("The seller declined renewal. Your quota continues until {en}. You will not be charged for another period."))
            } else {
                // Closed before the first period starts: that period still runs and is charged.
                ("卖家不再续订。第一期照常开通和扣款，期满后结束，不会再扣费。".into(),
                 "The seller declined renewal. Your first period starts and is charged as planned. It then ends and you will not be charged again.".into())
            }
        }
        "share_daily_exit_available" => exit_body(reason),
        "share_daily_self_use" => (
            "今天的 $5 自查额度快用完了。请停止使用整租账号，超额后买家可以退款退出。".into(),
            "Your $5 daily self-check allowance is nearly used up. Stop using the rented account today. If you go over, the buyer can leave with a refund.".into()),
        "share_daily_private_use" => (
            "整租账号已记录私用。请停止使用，买家可以退款退出。".into(),
            "Personal use of the rented account was recorded. Stop using it. The buyer can leave with a refund.".into()),
        "share_termination_updated" => termination(p, external),
        "token_offer_changed" => crate::token_market::offer_changes::text_for(p, external),
        "token_source_expiring" => source_expiry(p, external),
        "token_source_verified" | "token_source_declined" => {
            let [(title_zh, title_en), (zh, en)] = source_renewal(event, p, external)?;
            return Some(LocalizedCopy {
                title_zh,
                title_en,
                zh,
                en,
            });
        }
        "token_unlist_failed" => (
            "已停止接新订单，但未能移除授权。请检查挂售并移除授权。".into(),
            "New orders have stopped, but access is still active. Check your listing and remove access.".into()),
        "token_restricted" | "token_released" | "token_dismissed" | "token_refunded" | "token_matured" => token(event, p, seller),
        _ => return None,
    };
    Some(LocalizedCopy {
        title_zh: title.0.into(),
        title_en: title.1.into(),
        zh,
        en,
    })
}

fn model(p: &Value) -> &str {
    p["model"]
        .as_str()
        .and_then(email::clean_text)
        .filter(|s| !s.contains('@'))
        .unwrap_or("Token")
}

fn token(event: &str, p: &Value, seller: bool) -> (String, String) {
    let model = model(p);
    let (zh, en) = match event {
        "token_restricted" => (
            "收益已冻结，暂不结算。请查看订单。",
            "Earnings are on hold. Check the order for details.",
        ),
        "token_released" => (
            "收益已解冻，将按正常时间结算。",
            "The hold was lifted. Earnings will settle on schedule.",
        ),
        "token_dismissed" => (
            "申诉已驳回，不退款。",
            "The claim was dismissed. There is no refund.",
        ),
        "token_refunded" if seller => (
            "款项已退回买家钱包，这笔订单没有收益。",
            "The buyer was refunded. You will not earn money on this order.",
        ),
        "token_refunded" => (
            "款项已退回你的钱包可用余额。",
            "The refund is available in your wallet.",
        ),
        _ => (
            "收益已结算给卖家，申诉未经裁决已关闭，不退款。",
            "The seller was paid. The claim closed without a ruling or refund.",
        ),
    };
    let sum = dollars(p).map(|v| format!(" ({v})")).unwrap_or_default();
    (
        format!("{model} 订单{sum}，{zh}"),
        format!("{model} order{sum}. {en}"),
    )
}

fn termination(p: &Value, external: bool) -> (String, String) {
    let stage = p["stage"].as_str().unwrap_or_default().split(':').next();
    if stage == Some("accepted")
        && p["role"] == "provider"
        && let Some((zh, en)) = utc_before_han(&p["deadlineMs"], external, false)
    {
        return (
            format!("买家申请退租并提出申诉。请在 {zh}前回应，逾期将免除补偿。"),
            format!(
                "The buyer requested termination and disputed compensation. Respond by {en} or compensation will be waived."
            ),
        );
    }
    let (zh, en) = match stage {
        Some("accepted") => (
            "已收到退租申请，费用待结算。",
            "The termination request was received. Settlement is pending.",
        ),
        Some("respond") => (
            "卖家已回应退租申诉，补偿待审核。",
            "The seller responded. Compensation is under review.",
        ),
        Some("waive") => (
            "卖家已减免退租补偿。",
            "The seller reduced or waived compensation.",
        ),
        Some("withdraw") => (
            "买家已撤回退租申诉，同意支付补偿。",
            "The buyer withdrew the claim and accepted compensation charges.",
        ),
        Some("resolve") => (
            "平台已裁定退租补偿。",
            "The platform decided the compensation claim.",
        ),
        Some("timeout") => (
            "处理超时，剩余退租补偿已自动免除。",
            "The deadline passed. Remaining compensation was waived automatically.",
        ),
        Some("settled") => ("退租费用已结算。", "Rental charges have been settled."),
        _ => (
            "请查看退租进度和费用。",
            "Check the termination details and charges.",
        ),
    };
    let mut body = (zh.to_owned(), en.to_owned());
    for (key, zh, en) in [
        (
            "returnedUnits",
            "已退回买家钱包",
            "Returned to the buyer's wallet",
        ),
        ("heldUnits", "暂时冻结", "Still on hold"),
        (
            "compensationUnits",
            "卖家获得补偿",
            "Compensation for the seller",
        ),
    ] {
        if p[key].as_str().is_some_and(|n| n != "0")
            && let Some(amount) = dollars(&json!({"amountUnits":p[key]}))
        {
            body.0.push_str(&format!("{zh} {amount}。"));
            body.1.push_str(&format!(" {en} {amount}."));
        }
    }
    body
}
