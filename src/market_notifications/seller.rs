//! Render the same settlement snapshot for the bell, Telegram and email.
use super::*;
use crate::{market_common::MONEY_UNITS_PER_MINOR, token_market::spend::units_usd};

fn date(value: &Value, external: bool) -> Option<(String, String)> {
    let at = DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()?
        .with_timezone(&Utc);
    if external {
        let time = at.format("%Y-%m-%d %H:%M UTC").to_string();
        return Some((time.clone(), time));
    }
    Some((
        at.format("%-m月%-d日").to_string(),
        at.format("%b %-d").to_string(),
    ))
}

fn money(units: i64, zh: bool) -> String {
    if units < MONEY_UNITS_PER_MINOR {
        return if zh {
            "不到 $0.01"
        } else {
            "less than $0.01"
        }
        .into();
    }
    units_usd(units)
}

pub(super) fn copy(event: &str, p: &Value, external: bool) -> LocalizedCopy {
    let label = |key: &str| {
        p[key]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains('@') && !s.contains(char::is_control))
    };
    if event == "market_sold" && p["market"] == "client" {
        let name = label("clientLabel").unwrap_or("Client");
        let (zh, en) = if let Some((zh, en)) = date(&p["trialUntil"], external) {
            (
                format!("试用中，到 {zh}。"),
                format!("On trial until {en}."),
            )
        } else if let Some((zh, en)) = date(&p["paidUntil"], external) {
            let price = p["priceMinor"].as_i64().unwrap_or_default();
            let price = format!("${}.{:02}", price / 100, price % 100);
            (
                format!("US{price}/月，已付到 {zh}。每段服务的收入在履约 7 天后自动进入平台余额。"),
                format!(
                    "{price} per month, paid through {en}. Earnings are automatically credited to your platform balance 7 days after each service period is delivered."
                ),
            )
        } else {
            ("免费租用。".into(), "Rented for free.".into())
        };
        return LocalizedCopy {
            title_zh: format!("{name} 已租出"),
            title_en: format!("{name} has been rented"),
            zh: format!("{zh}租约期间工作区归租客使用。"),
            en: format!("{en} The renter has exclusive use of the workspace during the lease."),
        };
    }
    let units = |key: &str| {
        p[key]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let net = units("netUnits");
    if event == "market_sold" {
        let share = label("share").unwrap_or("Share");
        let model = label("model").unwrap_or("Token Market");
        let earned = if net < MONEY_UNITS_PER_MINOR {
            "本单收入不到 $0.01".to_owned()
        } else {
            format!("你得 {}", units_usd(net))
        };
        return LocalizedCopy {
            title_zh: format!("{share} 在 Token 市场卖出第一单"),
            title_en: format!("{share} made its first Token Market sale"),
            zh: format!("{model}，{earned}，7 天后自动进入平台余额。之后的收入每周汇总一次。"),
            en: format!(
                "You earned {} after fees on {model}. It will be credited to your platform balance automatically in 7 days. Future earnings are summarized weekly.",
                money(net, false)
            ),
        };
    }

    let summary = |zh: bool| {
        let amount = |n| money(n, zh);
        let mut lines = Vec::new();
        let parts = [
            ("Share", "shareUnits"),
            ("Client", "clientUnits"),
            ("Token", "tokenUnits"),
        ]
        .into_iter()
        .filter_map(|(market, key)| {
            let n = units(key);
            (n > 0).then(|| format!("{market} {}", amount(n)))
        })
        .collect::<Vec<_>>();
        if !parts.is_empty() {
            lines.push(parts.join(if zh { " · " } else { " / " }));
        }
        let previous = units("previousUnits");
        if previous > 0 && previous != net {
            let diff = amount((net - previous).abs());
            lines.push(if zh {
                format!(
                    "比前一周{} {diff}",
                    if net > previous { "多" } else { "少" }
                )
            } else {
                format!(
                    "{diff} {} than the week before",
                    if net > previous { "more" } else { "less" }
                )
            });
        }
        if let Some(best) = label("bestLabel").filter(|_| units("bestUnits") > 0) {
            let n = amount(units("bestUnits"));
            lines.push(if zh {
                format!("最多的是 {best}，{n}")
            } else {
                format!("{best} earned the most at {n}")
            });
        }
        if units("creditedUnits") > 0 {
            let n = amount(units("creditedUnits"));
            lines.push(if zh {
                format!("已进余额 {n}")
            } else {
                format!("{n} already credited")
            });
        }
        if units("pendingUnits") > 0 {
            let n = amount(units("pendingUnits"));
            let mut pending = if zh {
                format!("待到账 {n}")
            } else {
                format!("{n} pending")
            };
            if let Some((cn, en)) = date(&p["unlockAt"], external) {
                pending += &if zh {
                    format!("，最早 {cn} 到账")
                } else {
                    format!(", starting {en}")
                };
            }
            lines.push(pending);
        }
        if lines.is_empty() {
            return String::new();
        }
        let text = lines.join(if zh { "。" } else { ". " });
        text + if zh { "。" } else { "." }
    };
    LocalizedCopy {
        title_zh: format!("上周收入 {}", money(net, true)),
        title_en: format!("You earned {} last week", money(net, false)),
        zh: summary(true),
        en: summary(false),
    }
}
