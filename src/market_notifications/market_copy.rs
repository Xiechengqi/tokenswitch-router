//! Shared outgoing market notices. The bell chooses its own copy via localized_copy.
use super::{
    Claimed, LocalizedCopy, client, dollars, email, kind, listing_copy, seller, voucher_alert_copy,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Notice {
    pub title: String,
    pub intro: String,
    pub amount: Option<String>,
    pub rows: Vec<(&'static str, String)>,
    pub cta: &'static str,
    pub url: Option<String>,
    pub extra: Option<(&'static str, String)>,
}

impl Notice {
    fn body(&mut self, zh: &str, en: &str) {
        self.intro = format!("{zh}\n\n{en}");
    }

    fn localized(&mut self, copy: LocalizedCopy) {
        self.title = format!("{} / {}", copy.title_zh, copy.title_en);
        self.body(&copy.zh, &copy.en);
    }

    fn row(&mut self, label: &'static str, value: Option<String>) {
        if let Some(value) = value.filter(|v| !v.trim().is_empty() && v.trim() != "null") {
            self.rows.push((label, value));
        }
    }

    pub(super) fn text(&self, primary_last: bool) -> String {
        let facts = self
            .rows
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut parts = vec![
            self.title.as_str(),
            self.amount.as_deref().unwrap_or_default(),
            &self.intro,
            &facts,
        ];
        let primary = self.url.as_ref().map(|url| format!("{}\n{url}", self.cta));
        let extra = self
            .extra
            .as_ref()
            .map(|(label, url)| format!("{label}\n{url}"));
        // Keep the top-up link last in a Telegram balance reminder.
        let mut actions = [primary, extra];
        if primary_last {
            actions.reverse();
        }
        parts.extend(actions.iter().filter_map(Option::as_deref));
        parts.retain(|s| !s.is_empty());
        parts.join("\n\n")
    }
}

/// Validate the whole input before trimming or shortening it. An unsafe suffix
/// must not turn into a safe-looking name.
fn display(p: &Value, key: &str) -> Option<String> {
    let raw = p.get(key)?.as_str()?;
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    let s = raw.trim();
    if s.is_empty() || s == "null" || (s.starts_with('{') && s.ends_with('}')) {
        return None;
    }
    Some(if s.chars().nth(160).is_some() {
        s.chars().take(159).chain(['…']).collect()
    } else {
        s.to_owned()
    })
}

pub(super) fn update_share(item: &Claimed) -> Option<String> {
    let p = &item.payload;
    if !item.event_kind.starts_with("share_daily_")
        || super::updates::action(&item.event_kind, p).is_none()
        || p["share"].as_str()?.contains('@')
    {
        return None;
    }
    display(p, "share")
}

fn units(p: &Value, key: &str) -> Option<String> {
    dollars(&json!({"amountUnits":email::field(p, key)?}))
}

fn reset(p: &Value) -> Option<String> {
    let at = DateTime::from_timestamp_millis(p["resetsAtMs"].as_i64()?)?;
    Some(at.format("%Y-%m-%d %H:%M:%S UTC").to_string())
}

fn access(n: &mut Notice, event: &str, p: &Value) {
    match event {
        "market_access_requested" => n.body(
            "买家申请租用。请查看申请，批准后买家才能付款。",
            "A buyer has asked to rent from you. Review the request. They can pay only after you approve.",
        ),
        "market_access_approved" if p["opened"] == true => n.body(
            "卖家已开放租用，无需再申请。现在可以下单并预付租金。",
            "The seller has opened rentals to everyone. You can rent now and pay up front.",
        ),
        "market_access_approved" => n.body(
            "卖家已同意你的申请。现在可以下单并预付租金。",
            "The seller approved your request. You can rent now and pay up front.",
        ),
        _ => n.body("卖家没有同意你的申请，未扣款。可以看看其他商品。",
            "The seller declined your request. You were not charged. You can choose another listing."),
    }
    let market = match email::field(p, "productKind") {
        Some("client_host") => Some("Client"),
        Some("share") => Some("Share"),
        _ => None,
    };
    n.row("市场 / Market", market.map(str::to_owned));
    let (key, label) = if event == "market_access_requested" {
        ("buyerEmail", "买家 / Buyer")
    } else {
        ("supplierEmail", "卖家 / Seller")
    };
    n.row(label, email::field(p, key).map(str::to_owned));
    n.row(
        "月租 / Price per month",
        p["cyclePriceMinor"]
            .as_i64()
            .and_then(|price| dollars(&json!({"amountMinor":price}))),
    );
    if event == "market_access_rejected" {
        n.row("拒绝理由 / Reason", display(p, "reason"));
    }
}

fn criteria(market: &str, c: &Value) -> Option<String> {
    Some(match market {
        "token" => match display(c, "model") {
            Some(model) => format!("模型 / Model {model}"),
            None => "Token 市场的任意模型 / Any model in the Token Market".into(),
        },
        "share" => {
            let mut what = if c["whole"] == true {
                "整租 Share / A whole Share".to_owned()
            } else if let Some(daily) = c["dailyUsd"].as_i64() {
                format!("Share 每日额度 / Daily Share quota ${daily}")
            } else {
                "Share".to_owned()
            };
            if let Some(family) = display(c, "provider") {
                what.push_str(&format!(
                    " · {}",
                    crate::market_alerts::provider_family_name(&family)
                ));
            }
            what
        }
        "client" => {
            let location = if let Some(country) = display(c, "country") {
                let (zh, en) = (client::region(&country, 0), client::region(&country, 1));
                if zh == en {
                    country
                } else {
                    format!("{zh} / {en}")
                }
            } else {
                match email::field(c, "continent") {
                    Some("asia") => "亚洲 / Asia",
                    Some("europe") => "欧洲 / Europe",
                    Some("north_america") => "北美洲 / North America",
                    Some("south_america") => "南美洲 / South America",
                    Some("oceania") => "大洋洲 / Oceania",
                    Some("africa") => "非洲 / Africa",
                    Some("other") => "其他地区 / Other regions",
                    _ => "不限地区 / Any region",
                }
                .to_owned()
            };
            format!("Client · {location}")
        }
        _ => return None,
    })
}

fn stock(n: &mut Notice, p: &Value) {
    let market = email::field(p, "market").unwrap_or_default();
    if market == "voucher" {
        let (title_zh, zh) = voucher_alert_copy(p, "zh");
        let (title_en, en) = voucher_alert_copy(p, "en");
        n.localized(LocalizedCopy {
            title_zh,
            title_en,
            zh,
            en,
        });
    } else {
        n.body(
            "你等的商品现在有货，打开市场即可查看。",
            "The item you were waiting for is available. Open the market to see it.",
        );
        n.row(
            "到货条件 / You were waiting for",
            criteria(market, &p["criteria"]),
        );
        n.rows.push((
            "预留 / Reservation",
            "先到先得，不预留 / None. First come, first served.".into(),
        ));
    }
    let label = if market == "client" {
        "最低月租 / Lowest price per month"
    } else {
        "最低价（30 天） / Lowest price (30 days)"
    };
    n.row(label, email::field(p, "lowestPrice").map(str::to_owned));
    if p["needsApproval"] == true {
        n.rows.push((
            "租用条件 / Access",
            "需要卖家先同意 / Seller approval is required first.".into(),
        ));
    }
}

fn order(n: &mut Notice, p: &Value) -> &'static str {
    let pay = email::payment_total(p, None).map(|v| v.replacen("USD ", "$", 1));
    let due = email::field(p, "dueAt")
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|at| {
            at.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        });
    let cards = p["quantity"]
        .as_u64()
        .zip(p["faceMinor"].as_u64())
        .map(|(count, face)| format!("{count} x ${}", face / 100));
    let minutes = p["minutes"].as_u64().map(|v| v.to_string());
    // Keep amounts and timestamps in one fact row, only if a complete clause
    // references them. In particular, a handler's decision never implies payment.
    let mut render = |lang: &str| {
        let (title, clauses) = email::voucher_order_copy(p, lang)?;
        let zh = lang == "zh";
        let title = if title.contains("{dueAt}") {
            if due.is_some() {
                "还没交卡，逾期转为争议"
            } else {
                "还没交卡"
            }
        } else {
            title
        };
        let body = clauses
            .iter()
            .filter_map(|clause| {
                let mut line = clause.as_str()?.to_owned();
                if line == "{cards}" {
                    if zh {
                        n.row("卡密 / Vouchers", cards.clone());
                    }
                    return None;
                }
                if line.contains("{minutes}") {
                    line = line.replace("{minutes}", minutes.as_ref()?);
                }
                if line.contains("{pay}") {
                    pay.as_ref()?;
                }
                if line.contains("{dueAt}") {
                    due.as_ref()?;
                    if !zh {
                        n.row("截止时间 / Deadline", due.clone());
                    }
                    line = if zh {
                        line.replace("在 {dueAt} 前", "在截止时间前")
                            .replace("{dueAt} 后", "截止时间后")
                            .replace("{dueAt} ", "到期时")
                    } else {
                        line.replace("{dueAt}", "the deadline")
                    };
                }
                if line.contains("{pay}") {
                    if zh {
                        n.row("订单金额 / Payment total", pay.clone());
                        line = line
                            .replace("有一笔 {pay} 的付款", "这笔付款")
                            .replace("应收 {pay}。", "")
                            .replace(" {pay} 后", "订单款项后")
                            .replace(" {pay}", "订单金额");
                    } else {
                        line = line.replace("{pay}", "the order total");
                    }
                }
                Some(line)
            })
            .collect::<Vec<_>>()
            .join(if !zh {
                ". "
            } else if p["action"] == "disputed" || p["action"] == "reversed" {
                "。"
            } else {
                "，"
            });
        Some((title, body))
    };
    if let (Some((title_zh, zh)), Some((title_en, en))) = (render("zh"), render("en")) {
        n.title = format!("{title_zh} / {title_en}");
        if !zh.is_empty() && !en.is_empty() {
            n.body(&zh, &en);
        }
    } else {
        n.row("订单金额 / Payment total", pay);
    }
    if n.intro.is_empty() {
        n.body(
            "请打开卡密订单查看详情。",
            "Open the voucher order for details.",
        );
    }
    n.row(
        "订单 / Order",
        email::field(p, "orderId").map(str::to_owned),
    );
    match (email::voucher_order_action(p), email::field(p, "role")) {
        (Some("paid" | "reopened" | "overdue" | "reminder" | "late"), Some("seller")) => {
            "核对收款 / Check the payment"
        }
        (Some("delivered"), Some("buyer")) => "立即兑换 / Redeem now",
        _ => "查看订单 / View order",
    }
}

fn sale(n: &mut Notice, event: &str, p: &Value) {
    // The bell keeps its original labels. Clean only the outgoing snapshot.
    let mut snapshot = p.clone();
    for key in ["clientLabel", "share", "model", "bestLabel"] {
        if p[key].is_string() {
            snapshot[key] = json!(
                display(p, key).filter(|_| !p[key].as_str().is_some_and(|s| s.contains('@')))
            );
        }
    }
    if event == "market_sold" && p["market"] == "client" {
        let dated =
            |key| email::field(p, key).is_some_and(|v| DateTime::parse_from_rfc3339(v).is_ok());
        if !dated("trialUntil")
            && (p["priceMinor"].as_i64().is_none() || p["priceMinor"] != 0 && !dated("paidUntil"))
        {
            n.body("你的 Client 已租出。租约期间工作区归租客使用。", "Your Client has been rented. The renter has exclusive use of the workspace during the lease.");
            n.row("设备 / Client", display(&snapshot, "clientLabel"));
            return;
        }
    } else if !p["netUnits"]
        .as_str()
        .and_then(|v| v.parse::<i64>().ok())
        .is_some_and(|v| v >= 0)
    {
        if event == "seller_income_week" {
            n.body(
                "上周的收入已汇总，请查看明细。",
                "Your income summary for last week is ready. Open it for details.",
            );
        } else {
            n.body(
                "你有一笔新订单，请查看挂售记录。",
                "You made a sale. Open your listings for details.",
            );
            n.row("名称 / Share", display(&snapshot, "share"));
        }
        return;
    }
    let mut copy = seller::copy(event, &snapshot);
    if event == "market_sold" && p["market"] == "client" && copy.zh.starts_with("US$") {
        copy.zh.drain(..2);
    }
    if event == "seller_income_week"
        && !copy
            .zh
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    {
        copy.zh.push_str("请查看上周收入明细。");
        if !copy.en.is_empty() {
            copy.en.push(' ');
        }
        copy.en.push_str("Review last week’s income details.");
    }
    n.localized(copy);
}

fn termination(n: &mut Notice, item: &Claimed) -> &'static str {
    let p = &item.payload;
    let seller = p["role"] == "provider";
    if item.event_kind == "client_termination_claim" {
        n.localized(client::claim_copy(p, None));
        n.row(
            "卖家回复截止时间 / Seller response deadline",
            email::field(p, "responseDeadline")
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|at| {
                    at.with_timezone(&Utc)
                        .to_rfc3339_opts(SecondsFormat::Secs, true)
                }),
        );
    } else if let Some(copy) = client::copy(&item.event_kind, p) {
        n.localized(copy);
        if !seller && let Some(action) = client::action(item) {
            return action;
        }
    } else {
        n.body("Client 租约已结束。请在退租记录中核对退回钱包的未用租金。",
            "The Client rental has ended. Open the termination record to check the unused rent returned to your wallet.");
    }
    if !seller && p["role"] != "buyer" {
        n.row("设备 / Client", display(p, "clientReference"));
    }
    n.row(
        if seller {
            "退给买家 / Total returned to buyer"
        } else {
            "退回钱包 / Total wallet return"
        },
        client::positive_units(p, "walletReturnUnits"),
    );
    n.row(
        "卖家补偿 / Total seller compensation",
        client::positive_units(p, "compensationUnits"),
    );
    n.row(
        "提前收回补偿 / Early reclaim compensation",
        client::positive_units(p, "reclaimPaidUnits"),
    );
    "查看退租记录 / View termination"
}

fn quota(n: &mut Notice, item: &Claimed) {
    let p = &item.payload;
    let overflow = p["overflowLimitUsd"].as_i64().is_some_and(|v| v > 0);
    if let Some(copy) = super::localized_copy(&item.event_kind, p) {
        n.localized(copy);
    } else if item.event_kind == "share_daily_quota_used" {
        n.body("今日额度已用完，新请求会被拒绝直到重置。打开订阅可加额度，付款确认后马上生效。也可以到 Token 市场按量付费。",
            "Today's quota is used up. New requests are refused until the reset. Add quota in your subscription to resume as soon as you pay, or pay as you go in the Token Market.");
    } else {
        n.body("今天的额度已用到 80% 或以上，用完后新请求会被拒绝。打开订阅可加额度，付款确认后马上生效。",
            "You have used at least 80% of today's quota. New requests will stop when it runs out. Add quota in your subscription and it takes effect as soon as you pay.");
    }
    n.row("名称 / Share", display(p, "share"));
    n.row(
        "每日额度 / Daily quota",
        p["dailyUsd"].as_i64().map(|v| format!("${v}")),
    );
    n.row(
        "今日已用 / Used today",
        email::field(p, "usedPicos")
            .and_then(email::picos_usd)
            .map(|v| v.replacen("USD ", "$", 1)),
    );
    n.row(
        if overflow {
            "额度重置 / Daily quota resets"
        } else {
            "恢复请求 / Requests resume"
        },
        reset(p),
    );
}

fn balance(n: &mut Notice, event: &str, p: &Value) {
    if event == "token_balance_low" {
        n.body("余额按最近用量撑不到一天。用完后新请求会被拒绝。请及时充值。",
            "At your highest recent daily use, your balance may run out within a day; new requests are refused when it is gone. Top up to keep going.");
    } else {
        n.body("余额不足 $0.10，新请求正在被拒绝。充值后自动恢复，Key 不用换。",
            "Your balance is below $0.10 and new requests are being refused. Top up to resume automatically with the same API key.");
    }
    n.row("可用余额 / Available balance", units(p, "availableUnits"));
    n.row(
        "近期单日最高用量 / Highest recent daily use",
        units(p, "perDayUnits"),
    );
    n.row(
        "预计还能用多久 / Estimated time left",
        p["hoursLeft"].as_i64().map(|hours| {
            if hours < 1 {
                "不到一小时 / Less than an hour".into()
            } else {
                format!("约 {hours} 小时 / About {hours} hours")
            }
        }),
    );
}

fn overflow_share(p: &Value) -> Option<String> {
    display(p, "share").filter(|s| !s.contains("sds_") && !s.contains('@'))
}

pub(super) fn overflow_limit(event: &str, p: &Value) -> LocalizedCopy {
    let share = overflow_share(p);
    let zh_name = share.as_deref().unwrap_or("Share");
    let en_name = share.as_deref().unwrap_or("your Share");
    let limit = units(p, "limitUnits");
    let limit = limit.as_deref().map(|s| s.trim_end_matches(".00"));
    if event == "token_key_limit_low" {
        let (zh, en) = limit
            .zip(units(p, "spentUnits"))
            .map(|(limit, spent)| {
                (
                    format!("今天最多 {limit}，已用 {spent}。"),
                    format!("You have used {spent} of today's {limit} limit. "),
                )
            })
            .unwrap_or_default();
        return LocalizedCopy {
            title_zh: format!("{zh_name} 的按量继续快到今日上限"),
            title_en: format!("Pay-as-you-go for {en_name} is near today's limit"),
            zh: format!(
                "{zh}到上限后，每日额度用完或 Share 停服时，新请求会失败。可以提前提高上限。"
            ),
            en: format!(
                "{en}Once you reach it, new requests fail while your daily quota is used up or the Share is down. You can raise the limit now."
            ),
        };
    }
    let (zh, en) = limit
        .map(|limit| {
            (
                format!("今天最多 {limit}，已用完。"),
                format!("You have reached today's {limit} limit. "),
            )
        })
        .unwrap_or_default();
    let (wait_zh, wait_en) = p["resetsAtMs"]
        .as_i64()
        .and_then(DateTime::from_timestamp_millis)
        .map(|at| {
            let at = at.format("%Y-%m-%d %H:%M UTC");
            (
                format!("，也可以等 {at} 重置"),
                format!(", or wait for the reset at {at}"),
            )
        })
        .unwrap_or_default();
    LocalizedCopy {
        title_zh: format!("{zh_name} 的按量继续已到今日上限"),
        title_en: format!("Pay-as-you-go for {en_name} hit today's limit"),
        zh: format!("{zh}每日额度用完或 Share 停服时，新请求会失败。提高上限马上恢复{wait_zh}。"),
        en: format!(
            "{en}New requests fail while your daily quota is used up or the Share is down. Raise the limit to resume now{wait_en}."
        ),
    }
}

fn key_limit(n: &mut Notice, event: &str, p: &Value) -> &'static str {
    let (reset_label, action) = if let Some(copy) = super::localized_copy(event, p) {
        n.localized(copy);
        n.row("名称 / Share", overflow_share(p));
        ("上限重置 / Limit resets", "调整上限 / Change limit")
    } else {
        if event == "token_key_limit_low" {
            n.body("这个 API Key 已用到额度的 80% 或以上。用完后新请求会被拒绝，可以提前提高额度。",
                "This API key has used at least 80% of its limit. Raise it before it runs out to keep requests running.");
        } else {
            n.body("这个 API Key 的额度已用完，新请求正在被拒绝。提高额度可马上恢复。会定期重置的 Key 也可以等额度重置。",
                "This API key has reached its limit. New requests are being refused. Raise the limit to resume now or wait for the next reset if the key has one.");
        }
        n.row("密钥名称 / API key", display(p, "label"));
        ("恢复请求 / Requests resume", "查看密钥 / Review key")
    };
    n.row("额度 / Limit", units(p, "limitUnits"));
    n.row("已用 / Used", units(p, "spentUnits"));
    let period = match email::field(p, "limitPeriod") {
        Some("day" | "daily") => Some("每天 / Daily"),
        Some("week" | "weekly") => Some("每周 / Weekly"),
        Some("month" | "monthly") => Some("每月 / Monthly"),
        Some("total") => Some("总额度 / Total"),
        _ => None,
    };
    n.row("额度周期 / Limit period", period.map(str::to_owned));
    n.row(reset_label, reset(p));
    action
}

pub(super) fn voucher_rate_copy(p: &Value) -> Option<LocalizedCopy> {
    let (zh, en) = match p["rate"].as_str()? {
        "stale" => (
            "汇率超过 48 小时没有更新",
            "The USD/CNY rate hasn't updated in over 48 hours.",
        ),
        "missing" => (
            "暂时取不到汇率",
            "The USD/CNY rate is temporarily unavailable.",
        ),
        _ => return None,
    };
    Some(LocalizedCopy {
        title_zh: "人民币卡密暂停出售".into(),
        title_en: "CNY voucher sales paused".into(),
        zh: format!(
            "{zh}，你的人民币挂售暂时不对买家显示。汇率更新后自动恢复，不用重新上架。进行中的订单不受影响。"
        ),
        en: format!(
            "{en} Buyers can't see your CNY listings for now. They'll reappear automatically when the rate updates. You don't need to relist them. Open orders are unaffected."
        ),
    })
}

pub(super) fn notice(item: &Claimed, dashboard: &str) -> Option<Notice> {
    if super::share_access::is_notice(item) {
        return share_access_notice(item, dashboard);
    }
    if item.event_kind == "chat_reply" {
        let p = &item.payload;
        let name = display(p, "name").filter(|name| !name.contains('@'))?;
        let count = p["count"].as_u64().filter(|n| *n > 0)?;
        let client = display(p, "clientLabel").filter(|label| !label.contains('@'));
        let (zh, en) = match client {
            Some(label) => (format!("在 {label} 聊天室"), format!("in the {label} chat")),
            None => ("在这个 Client 聊天室".into(), "in this Client chat".into()),
        };
        let title = if count == 1 {
            format!("{name} {zh}回复了你 / {name} replied to you {en}")
        } else {
            format!("{name} {zh}回复了 {count} 条 / {name} sent {count} replies {en}")
        };
        return Some(Notice {
            title,
            cta: "查看回复 / View reply",
            url: Some(email::destination(item, dashboard)?),
            ..Notice::default()
        });
    }
    if item.event_kind == "client_console_down" {
        return console_notice(item, dashboard);
    }
    if item.event_kind == "share_account_failed" {
        return account_notice(item, dashboard, 10);
    }
    let event = item.event_kind.as_str();
    let p = &item.payload;
    let mut n = Notice::default();
    n.cta = match event {
        "market_access_requested" | "market_access_approved" | "market_access_rejected" => {
            access(&mut n, event, p);
            "查看申请 / View request"
        }
        "market_alert_matched" => {
            stock(&mut n, p);
            "查看商品 / See what is available"
        }
        "voucher_order_updated" => order(&mut n, p),
        "voucher_card_redeemed" => {
            n.body("另一个账户用卡密兑换了你的卡，金额已存入该账户的钱包。如果你没有分享卡密，请检查谁能看到导出的卡密。",
                "Another account redeemed one of your voucher codes and received the credit. If you did not share it, check who could see your exported codes.");
            n.amount = dollars(p);
            "查看我的卡密 / View my vouchers"
        }
        "voucher_seller_changed" => {
            match p["suspended"].as_bool() {
                _ if p.get("rate").is_some() => n.localized(voucher_rate_copy(p)?),
                Some(true) => {
                    n.title = "卡密出售已暂停 / Voucher selling suspended".into();
                    n.body("你的挂售已隐藏，不能新建挂售。请继续处理进行中的订单，详情请联系站长。",
                        "Your listings are hidden and you cannot list new vouchers. Please handle open orders and contact the site owner for details.");
                }
                Some(false) => {
                    n.title = "卡密出售已恢复 / Voucher selling restored".into();
                    n.body(
                        "你的卡密出售权限已恢复，可以重新挂售。",
                        "Your voucher selling access is restored. You can list vouchers again.",
                    );
                }
                None => n.body(
                    "请查看当前的卡密出售权限。",
                    "Check your current voucher selling status.",
                ),
            }
            "查看挂售 / View listings"
        }
        "market_sold" | "seller_income_week" => {
            sale(&mut n, event, p);
            if event == "market_sold" {
                "查看挂售 / View listings"
            } else {
                "查看收入 / View income"
            }
        }
        "token_offer_changed" | "token_source_expiring" => {
            n.localized(super::localized_copy(event, p)?);
            super::updates::action(event, p)?
        }
        "token_listing_stopped"
        | "token_listing_resumed"
        | "token_source_verified"
        | "token_source_declined" => {
            let renewal = event
                .starts_with("token_source_")
                .then(|| super::localized_copy(event, p))
                .flatten();
            match event {
                _ if renewal.is_some() => n.localized(renewal?),
                "token_source_verified" => n.body("这个 Share 的自定义来源已通过核验。现在可以去 Token 市场挂售。",
                    "The custom source for this Share has been verified. You can now list it in the Token Market."),
                "token_source_declined" => n.body("这个 Share 的自定义来源未通过核验。请在挂售页查看原因，修改后再申请。",
                    "The custom source for this Share was not approved. Check the reason in your listings, correct the source or request, and apply again when allowed."),
                _ if !listing_copy(p, "zh").is_empty() => n.body(listing_copy(p, "zh"), listing_copy(p, "en")),
                _ => n.body("请在挂售页查看各模型的接单状态。", "Open your listings to check which models can take orders."),
            }
            if !p["share"].as_str().is_some_and(|s| s.contains('@')) {
                n.row("名称 / Share", display(p, "share"));
            }
            if event == "token_source_declined" {
                n.row("拒绝理由 / Reason", display(p, "reason"));
            }
            "查看挂售 / View listings"
        }
        "token_balance_low" | "token_balance_out" => {
            balance(&mut n, event, p);
            "去充值 / Top up"
        }
        "token_key_limit_low" | "token_key_limit_used" => key_limit(&mut n, event, p),
        "share_daily_quota_low" | "share_daily_quota_used" => {
            quota(&mut n, item);
            "查看额度 / Review quota"
        }
        "client_ai_unreachable" => {
            n.body("模型服务连续两次拒绝了这台 Client 的连接检查。请打开「管理租约」查看最新结果。检查不会使用你的账号。",
                "An AI service rejected two consecutive checks from this Client. Open Manage rental for the latest results. These checks do not use your account.");
            n.row("设备 / Client", display(p, "clientLabel"));
            n.row("无法访问的服务 / Unavailable", display(p, "services"));
            "管理租约 / Manage rental"
        }
        "client_termination_settled" | "client_termination_claim" => termination(&mut n, item),
        "share_account_low" | "share_account_used_up" => {
            account_quota(&mut n, p);
            "调整每人的限额 / Adjust per-user limits"
        }
        _ => return None,
    };
    if n.title.is_empty() {
        let entry = kind(event)?;
        n.title = format!("{} / {}", entry.subject_zh, entry.subject_en);
    }
    n.row("服务名称 / Service name", display(p, "serviceName"));
    n.row(
        "记录时间 / Recorded",
        email::field(p, "notificationTime")
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|at| {
                at.with_timezone(&Utc)
                    .format("%Y-%m-%d %H:%M:%S UTC")
                    .to_string()
            }),
    );
    n.url = email::destination(item, dashboard);
    if let Some(url) = n.url.as_deref() {
        n.extra = match event {
            "client_termination_settled"
                if p["role"] == "buyer" && client::action(item).is_some() =>
            {
                client::extra(item, url)
            }
            "share_daily_quota_used" => super::overflow_link(item, url)
                .map(|url| ("以后自动按量继续 / Set up automatic pay-as-you-go", url)),
            "token_balance_low" | "token_balance_out" => {
                super::plan_advice(p, dashboard).map(|(zh, en, link)| {
                    n.intro = n.intro.replacen("\n\n", &format!("{zh}\n\n"), 1);
                    n.intro.push_str(&format!(" {en}"));
                    ("看这份包月 / View plan", link)
                })
            }
            _ => None,
        }
    }
    Some(n)
}

fn console_notice(item: &Claimed, dashboard: &str) -> Option<Notice> {
    let clients = item.payload["clients"].as_array()?;
    let count = clients.len();
    let label = |v: &Value| {
        display(v, "clientLabel").filter(|s| {
            s.len() <= 63
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    };
    let first = label(clients.first()?)?;
    let mut n = Notice {
        url: email::destination(item, dashboard),
        ..Default::default()
    };
    let (mut zh, mut en) = (String::new(), String::new());
    if count == 1 {
        n.title = format!("Client 控制台打不开：{first} / Client console unreachable: {first}");
        n.cta = "查看这台 Client / View this Client";
    } else {
        let second = label(&clients[1])?;
        let (more, extra) = if count > 2 {
            (" 等", " and more")
        } else {
            ("", "")
        };
        n.title = format!(
            "{count} 台 Client 控制台打不开：{first}、{second}{more} / {count} Client consoles unreachable: {first}, {second}{extra}"
        );
        n.cta = "查看我的 Client / View my Clients";
        zh.push_str("这些 Client 有心跳，但控制台打不开，上面的 Share 可能也用不了。");
        en.push_str("These Clients still send heartbeats, but their consoles do not open. Their Shares may not work either.");
    }
    for client in clients.iter().take(10) {
        let name = label(client)?;
        let since = client["sinceMs"]
            .as_i64()
            .and_then(DateTime::from_timestamp_millis)
            .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string());
        let (when, when_en) = match since {
            Some(at) => (format!("从 {at} 起"), format!("since {at}")),
            None => ("超过 24 小时".into(), "for more than 24 hours".into()),
        };
        let market = client["market"].as_str();
        if count == 1 {
            let (state, state_en) = match market {
                Some("listed") => (
                    "它已暂停出租，恢复后自动可租。",
                    "It is not rentable for now and becomes rentable again once it recovers. ",
                ),
                Some("rented") => (
                    "租客现在也打不开，不可用的小时不向租客收费。",
                    "Your tenant cannot open it either. Unavailable hours are not charged to the tenant. ",
                ),
                _ => ("", ""),
            };
            zh = if client["sinceMs"].is_null() {
                format!("{name} 有心跳，但控制台已经超过 24 小时打不开")
            } else {
                format!("{when}，{name} 有心跳，但控制台打不开")
            };
            zh.push_str(&format!("，上面的 Share 可能也用不了。{state}"));
            en = format!(
                "The console of {name} has not opened {when_en}, although the Client still sends heartbeats. Its Shares may not work either. {state_en}"
            );
        } else {
            let (state, state_en) = match market {
                Some("listed") => ("，已暂停出租", " Rentals paused."),
                Some("rented") => ("，有租客", " Has a tenant."),
                _ => ("", ""),
            };
            zh.push_str(&format!("\n\n{name}，{when}{state}。"));
            en.push_str(&format!("\n\n{name} {when_en}.{state_en}"));
        }
    }
    if count > 10 {
        let omitted = count - 10;
        zh.push_str(&format!("\n\n另有 {omitted} 台 Client 没有列出。"));
        let noun = if omitted == 1 {
            "Client is"
        } else {
            "Clients are"
        };
        en.push_str(&format!("\n\n{omitted} more {noun} not listed."));
    }
    let (machine, machine_en) = if count == 1 {
        ("那台机器", "that machine")
    } else {
        zh.push_str("\n\n");
        en.push_str("\n\n");
        ("每台机器", "each machine")
    };
    zh.push_str(&format!(
        "请在{machine}上重启 tokenswitch-client。还不行，就检查系统时间和它的日志。"
    ));
    en.push_str(&format!("Restart tokenswitch-client on {machine_en}. If that does not help, check its system time and logs."));
    n.body(&zh, &en);
    Some(n)
}

// Keep the repair steps and links when a push would otherwise be cut mid-list.
pub(super) fn account_push(item: &Claimed, dashboard: &str) -> Option<Notice> {
    for limit in (1..=10).rev() {
        let notice = account_notice(item, dashboard, limit)?;
        if notice.text(false).encode_utf16().count() <= 4096 {
            return Some(notice);
        }
    }
    None
}

fn account_notice(item: &Claimed, dashboard: &str, limit: usize) -> Option<Notice> {
    let p = &item.payload;
    let client = display(p, "clientLabel").filter(|s| !s.contains('@'))?;
    let accounts = p["accounts"].as_array()?;
    let count = accounts.len();
    let name = |v: &Value| {
        let name = display(v, "name")
            .filter(|s| !s.contains('@'))
            .unwrap_or_else(|| "Share".into());
        if limit == 1 && name.chars().count() > 24 {
            format!("{}…", name.chars().take(24).collect::<String>())
        } else {
            name
        }
    };
    let first = name(accounts.first()?);
    let mut n = Notice::default();
    let (mut zh, mut en) = (String::new(), String::new());
    if count == 1 {
        n.title = format!("账号需要重新登录：{first} / Sign in again: {first}");
    } else {
        let second = name(&accounts[1]);
        let (more, more_en) = if count > 2 {
            (" 等", " and more")
        } else {
            ("", "")
        };
        n.title = format!(
            "{count} 个账号需要重新登录：{first}、{second}{more} / {count} accounts need a new sign-in: {first}, {second}{more_en}"
        );
        zh = format!("Client（{client}）上有 {count} 个账号被上游拒绝，通常是登录已失效。");
        en = format!(
            "The upstream refuses {count} accounts on the Client ({client}), usually because their sign-ins expired."
        );
    }
    for a in accounts.iter().take(limit) {
        let label = name(a);
        let at =
            DateTime::from_timestamp_millis(a["sinceMs"].as_i64()?)?.format("%Y-%m-%d %H:%M UTC");
        let shares = a["shares"].as_array()?;
        let listed = shares
            .iter()
            .take(limit.min(5))
            .map(name)
            .collect::<Vec<_>>();
        let (mut names, mut names_en) = (listed.join("、"), listed.join(", "));
        let omitted = shares.len() - listed.len();
        if omitted > 0 {
            names.push_str(&format!(" 等 {} 份", shares.len()));
            names_en.push_str(&format!(" and {omitted} more"));
        }
        if count == 1 {
            zh = format!(
                "从 {at} 起，上游一直拒绝「{label}」，通常是登录已失效。用它的 Share 现在都用不了：{names}。"
            );
            en = format!(
                "The upstream has refused \"{label}\" since {at}, usually because its sign-in expired. Shares that use it do not work now: {names_en}. "
            );
        } else {
            zh.push_str(&format!("\n\n{label}，从 {at} 起，影响的 Share：{names}。"));
            en.push_str(&format!(
                "\n\n{label} since {at}. Affected Shares: {names_en}."
            ));
        }
    }
    if count > limit {
        let omitted = count - limit;
        zh.push_str(&format!("\n\n另有 {omitted} 个账号没有列出。"));
        if omitted == 1 {
            en.push_str("\n\n1 more account is not listed.");
        } else {
            en.push_str(&format!("\n\n{omitted} more accounts are not listed."));
        }
    }
    if count > 1 {
        zh.push_str("\n\n");
        en.push_str("\n\n");
    }
    let (account, account_en) = if count == 1 {
        ("这个账号", "this account")
    } else {
        ("这些账号", "these accounts")
    };
    zh.push_str(&format!("请打开 Client（{client}），在供应商里重新登录{account}；用 API Key 的请检查 Key。通常要重新登录才会恢复。"));
    en.push_str(&format!(
        "Open the Client ({client}) and sign in to {account_en} again under Providers. "
    ));
    en.push_str(if count == 1 {
        "If it uses an API key, check the key. It usually stays this way until you do."
    } else {
        "For API keys, check the keys. The accounts usually stay this way until you do."
    });
    n.body(&zh, &en);
    n.url = email::destination(item, dashboard);
    let view = "查看 Share / View the Share";
    n.cta = view;
    if let Some(url) = &n.url
        && let Some(share) = email::account_share_url(p, dashboard)
        && share != *url
    {
        n.cta = "打开 Client / Open the Client";
        n.extra = Some((view, share));
    }
    Some(n)
}

fn grant_amount(s: &Value, field: &str) -> Option<String> {
    let raw = s[field].as_str()?;
    match s["unit"].as_str()? {
        "picos" if field == "used" => Some(email::picos_usd(raw)?.replacen("USD ", "$", 1)),
        "picos" => {
            let scale = crate::share_value_pricing::PICOS_PER_USD;
            let v = crate::share_value_pricing::unsigned_decimal(raw).ok()?;
            let text = format!("${}.{:012}", v / scale, v % scale);
            Some(text.trim_end_matches('0').trim_end_matches('.').to_owned())
        }
        "tokens" => {
            let v = raw.parse::<u64>().ok()?;
            let compact = crate::embed_usage::format_compact_number(v);
            let other = if field == "used" { "limit" } else { "used" };
            let exact = s[other]
                .as_str()
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|n| n != v && crate::embed_usage::format_compact_number(n) == compact);
            Some(format!(
                "{} tokens",
                if exact { v.to_string() } else { compact }
            ))
        }
        _ => None,
    }
}

fn share_access_notice(item: &Claimed, dashboard: &str) -> Option<Notice> {
    let shares = item.payload["shares"].as_array()?;
    let first = shares.first()?;
    let count = shares.len();
    let name = |s: &Value| {
        s["name"]
            .as_str()
            .filter(|s| super::share_account::valid_subdomain(s))
            .unwrap_or("Share")
            .to_owned()
    };
    let utc = |v: &Value| {
        DateTime::from_timestamp_millis(v.as_i64()?)
            .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
    };
    let share = name(first);
    let mut n = Notice {
        url: email::destination(item, dashboard),
        ..Default::default()
    };
    let mut zh;
    let mut en;
    match item.event_kind.as_str() {
        "share_free_ended" => {
            n.cta = "看看 Share 市场 / Open Share market";
            n.title = if count == 1 {
                format!("{share} 不再免费开放 / {share} is no longer free to use")
            } else {
                format!("{count} 份 Share 不再免费开放 / {count} Shares are no longer free to use")
            };
            let (market, english) = if first["marketAvailable"] == true {
                (
                    "Share 市场里有别的可以租。",
                    "Other Shares are available to rent.",
                )
            } else {
                (
                    "可以在 Share 市场设个上架提醒。",
                    "You can set an alert in the Share market.",
                )
            };
            zh = format!("新的请求会被拒绝。{market}");
            en = format!("New requests are refused. {english}");
            if count > 1 {
                for s in shares {
                    let label = name(s);
                    zh.push_str(&format!("\n\n{label}"));
                    en.push_str(&format!("\n\n{label}"));
                }
            }
        }
        "share_free_listed" => {
            n.cta = "查看 / View";
            n.title = if count == 1 {
                format!(
                    "你免费用过的 {share} 开始出租 / {share}, which you used for free, is now for rent"
                )
            } else {
                format!(
                    "你免费用过的 {count} 份 Share 开始出租 / {count} Shares you used for free are now for rent"
                )
            };
            zh = String::new();
            en = String::new();
            for s in shares {
                // The shop keeps mills for sub-dollar amounts and cents otherwise.
                let fee = s["dailyUnits"]
                    .as_str()?
                    .parse::<i64>()
                    .ok()
                    .filter(|v| *v > 0)?;
                let cent = crate::market_common::MONEY_UNITS_PER_MINOR;
                let price = crate::token_market::spend::units_usd(if fee >= 100 * cent {
                    fee / cent * cent
                } else {
                    fee
                });
                if count > 1 {
                    if !zh.is_empty() {
                        zh.push_str("\n\n");
                        en.push_str("\n\n");
                    }
                    let label = name(s);
                    zh.push_str(&format!("{label}，"));
                    en.push_str(&format!("{label}. "));
                }
                zh.push_str(&format!("每天 {price} 起。"));
                en.push_str(&format!("From {price} a day."));
                if s["trial"] == true {
                    zh.push_str("可以先试用。");
                    en.push_str(" A trial is available.");
                }
            }
        }
        "share_access_granted" => {
            n.title = if count == 1 {
                format!("你可以使用 {share} 了 / You can now use {share}")
            } else {
                format!("你可以使用 {count} 个新的 Share / You can now use {count} new Shares")
            };
            n.cta = "查看 Share / Open Share";
            zh = "Share 的主人给你开通了使用权限。用你自己的 API Key 就能调用。".to_string();
            en = "The owner of this Share gave you access. Call it with your own API key."
                .to_string();
            if count > 1 {
                en = "The owners gave you access. Call these Shares with your own API key.".into();
            }
            for s in shares {
                if count > 1 {
                    let label = name(s);
                    zh.push_str(&format!("\n\n{label}"));
                    en.push_str(&format!("\n\n{label}"));
                    if s["limit"].is_string() || s["expiresAtMs"].is_i64() {
                        zh.push('。');
                        en.push('.');
                    }
                }
                if let Some(limit) = grant_amount(s, "limit") {
                    let (period, english) = match s["period"].as_str()? {
                        "day" => ("每天", "daily"),
                        "week" => ("每周", "weekly"),
                        "calendarMonth" => ("每个自然月", "each calendar month"),
                        "sevenDays" => ("每 7 天", "every 7 days"),
                        "thirtyDays" => ("每 30 天", "every 30 days"),
                        "billingMonth" => ("每个计费月", "monthly"),
                        "accountReset" => ("每个账号周期", "resets with the account"),
                        "lifetime" => ("总共", "total"),
                        _ => return None,
                    };
                    zh.push_str(&format!("额度：{period} {limit}。"));
                    en.push_str(&format!(" Allowance: {limit}, {english}."));
                }
                if let Some(time) = utc(&s["expiresAtMs"]) {
                    zh.push_str(&format!("有效期到 {time}。"));
                    en.push_str(&format!(" Valid until {time}."));
                }
            }
        }
        "share_access_ended" => {
            n.cta = "打开控制台 / Open dashboard";
            zh = "新的请求会被拒绝。想继续用，请联系主人。".into();
            en = "New requests are refused. Contact the owner if you still need it.".into();
            if count > 1 {
                n.title = format!(
                    "{count} 个 Share 已停止对你开放 / Your access to {count} Shares has ended"
                );
                for s in shares {
                    let label = name(s);
                    let (reason, english) = if s["expired"] == true {
                        ("已到期", "expired")
                    } else {
                        ("已停用", "turned off")
                    };
                    zh.push_str(&format!("\n\n{label}，{reason}"));
                    en.push_str(&format!("\n\n{label}, {english}"));
                }
            } else if first["expired"] == true {
                n.title = format!("{share} 的使用权限已到期 / Your access to {share} has expired");
            } else {
                n.title = format!("{share} 已停止对你开放 / Your access to {share} has ended");
                zh = "主人关闭了你的使用权限，新的请求会被拒绝。想继续用，请联系主人。".into();
                en="The owner turned off your access, so new requests are refused. Contact the owner if you still need it.".into();
            }
        }
        "share_quota_low" | "share_quota_exhausted" if super::share_access::is_own(item) => {
            let low = item.event_kind == "share_quota_low";
            let reset = utc(&first["resetsAtMs"]);
            n.cta = "调整我的额度 / Adjust my limit";
            if low {
                n.title = format!(
                    "{share}：你给自己设的额度剩余不足 20% / {share}: less than 20% of the limit you set for yourself is left"
                );
                let used = grant_amount(first, "used")?;
                let limit = grant_amount(first, "limit")?;
                zh = format!("已用 {used} / {limit}");
                en = format!("{used} of {limit} used");
                if let Some(time) = reset {
                    zh.push_str(&format!("，{time} 重置"));
                    en.push_str(&format!(", resets {time}"));
                }
                zh.push_str("。用完后你自己的请求会被拒绝。");
                en.push_str(". Your own requests are refused once it runs out.");
            } else {
                n.title = format!(
                    "{share}：你给自己设的额度已用完 / {share}: the limit you set for yourself is used up"
                );
                if let Some(time) = reset {
                    zh = format!("你自己的请求会被拒绝，{time} 恢复。");
                    en = format!("Your own requests are refused until {time}.");
                } else {
                    zh = "你自己的请求会被拒绝。".into();
                    en = "Your own requests are refused.".into();
                }
            }
            if let Some(window) = first.get("accountWindow") {
                let period = match window.as_str() {
                    Some("seven_day") => Some(("本周", "weekly")),
                    Some("30_day") => Some(("本期", "current 30-day")),
                    _ => None,
                };
                if let (Some((period, label)), Some(left @ 1..=100), Some(time)) = (
                    period,
                    first["remainingPercent"].as_u64(),
                    utc(&first["observedMs"]),
                ) {
                    zh.push_str(&format!("账号{period}还剩约 {left}%（读数时间 {time}），"));
                    en.push_str(&format!(
                        " About {left}% of the account's {label} quota was left at {time}."
                    ));
                    if low || first["accountReady"].as_bool() != Some(true) {
                        zh.push_str("需要的话可以调高。");
                        en.push_str(" Raise your limit if you need to.");
                    } else {
                        zh.push_str("调高额度后马上能继续用。");
                        en.push_str(" Raise your limit to continue right away.");
                    }
                    zh.push_str("账号的百分比包括别处和其他人的用量。");
                    en.push_str(
                        " The account percentage includes usage elsewhere and by other people.",
                    );
                } else {
                    zh.push_str("账号余量暂时读不到，需要的话可以调高额度。");
                    en.push_str(" The account's remaining quota can't be read right now. Raise your limit if you need to.");
                }
            }
        }
        "share_quota_low" | "share_quota_exhausted" => {
            let limit = grant_amount(first, "limit")?;
            let reset = utc(&first["resetsAtMs"]);
            n.cta = "查看用量 / View usage";
            if item.event_kind == "share_quota_low" {
                n.title = format!(
                    "{share} 的额度剩余不足 20% / Less than 20% of your allowance on {share} is left"
                );
                let used = grant_amount(first, "used")?;
                zh = format!("已用 {used} / {limit}");
                en = format!("{used} of {limit} used.");
                if let Some(time) = reset {
                    zh.push_str(&format!("，{time} 重置"));
                    en.push_str(&format!(" Resets {time}."));
                }
                zh.push_str("。用完后新的请求会被拒绝。需要更多额度，请联系主人。");
                en.push_str(
                    " New requests are refused once it runs out. Ask the owner if you need more.",
                );
            } else {
                n.title = format!("{share} 的额度已用完 / Your allowance on {share} is used up");
                if let Some(time) = reset {
                    zh = format!(
                        "已用完 {limit}，新的请求会被拒绝，{time} 恢复。想提前恢复，请联系主人。"
                    );
                    en = format!(
                        "{limit} used. New requests are refused until {time}. Ask the owner if you need more sooner."
                    );
                } else {
                    zh = format!("已用完 {limit}，新的请求会被拒绝。需要更多额度，请联系主人。");
                    en = format!(
                        "{limit} used. New requests are refused. Ask the owner if you need more."
                    );
                }
            }
        }
        _ => return None,
    }
    n.body(&zh, &en);
    Some(n)
}

fn account_quota(n: &mut Notice, p: &Value) {
    use chrono::Timelike;

    let zh = "百分比是整个账号的，包括在别处的用量。";
    let en = "The percentage covers the whole account, including use elsewhere.";
    if let Some(end) = p["runsOutMs"]
        .as_i64()
        .and_then(DateTime::from_timestamp_millis)
    {
        n.body(
            &format!("{zh}只是按这几天的平均速度推算，实际可能更早或更晚。"),
            &format!("{en} This estimate uses the recent average. The quota may run out earlier or later."),
        );
        let when = if end <= Utc::now() {
            "随时可能用完 / Could run out at any time".to_string()
        } else {
            let (zh, en) = [
                ("凌晨", "early morning"),
                ("上午", "morning"),
                ("下午", "afternoon"),
                ("晚上", "evening"),
            ][(end.hour() / 6) as usize];
            format!(
                "约 {}{zh}（UTC） / Around the {en} of {} (UTC)",
                end.format("%-m月%-d日"),
                end.format("%b %-d")
            )
        };
        n.row("预计用完 / Estimated to run out", Some(when));
    } else {
        n.body(zh, en);
    }
    n.row("套餐 / Plan", display(p, "plan"));
    let period = if p["window"] == "30_day" {
        "本期已用 / 30-day usage"
    } else {
        "本周已用 / Weekly usage"
    };
    n.row(
        period,
        p["usedPercent"]
            .as_f64()
            .map(|v| format!("{}%", (v * 10.0).floor() / 10.0)),
    );
    n.row("重置 / Resets", reset(p));
    let shares = p["shares"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| display(s, "name"))
        .collect::<Vec<_>>();
    n.row("Share", Some(shares.join(", ")));
}
