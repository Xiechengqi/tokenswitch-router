//! Client notices. The bell, email and Telegram use the same facts.
use super::*;
use crate::notifications::utc_minute as notice_time;
use crate::online_client_market::changes;

// Snapshot of Intl.DisplayNames(type: region) for ISO 3166-1, XK and EU.
// Mail has no browser locale, so use the same two display names as the catalog.
pub(super) fn region(code: &str, lang: usize) -> &str {
    static NAMES: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../assets/region-names.json")).unwrap()
    });
    NAMES[code][lang].as_str().unwrap_or(code)
}

fn change_copy(p: &Value, label: &str, back: bool) -> Option<LocalizedCopy> {
    let s: changes::Status = serde_json::from_value(p["change"].clone()).ok()?;
    let seller = p["role"] == "provider";
    let mut zh = if seller {
        "你租出的 Client"
    } else {
        "你租的 Client"
    }
    .to_owned();
    if label != "Client" {
        zh += &format!(" {label}");
    }
    zh.push(' ');
    let mut en = format!("{label} ");
    let mut restore_zh = Vec::new();
    let mut restore_en = Vec::new();
    if let Some(c) = &s.country {
        let (from, origin) = (region(&c.from, 0), region(&c.from, 1));
        if back {
            zh += &format!("已换回{from}。");
            en += &format!("is back in {origin}. ");
        } else {
            zh += &format!("从{from}换到了{}。", region(&c.to, 0));
            en += &format!("moved from {origin} to {}. ", region(&c.to, 1));
            restore_zh.push(format!("换回{from}"));
            restore_en.push(format!("switch back to {origin}"));
        }
    }
    if !s.services.is_empty() {
        let names = s.services.join(" / ");
        if s.country.is_some() {
            en += "It ";
        }
        if back {
            zh += &format!("已能连上 {names}。");
            en += &format!("can reach {names} again. ");
        } else {
            zh += &format!("已连续 48 小时连不上 {names}。");
            en += &format!("has been unable to reach {names} for 48 hours. ");
            restore_zh.push(format!("恢复 {names} 访问"));
            restore_en.push(format!("restore access to {names}"));
        }
    }
    let (title_zh, title_en) = if back {
        zh += "这项免费退租条件已取消。";
        en += "This reason for ending the rental for free no longer applies.";
        ("Client 租用条件已恢复", "Client rental conditions restored")
    } else if seller {
        zh += &format!("租客现在可以免费退租。{}后取消。", restore_zh.join("并"));
        en += &format!(
            "The renter can end the rental for free until you {}.",
            restore_en.join(" and ")
        );
        ("租客现在可以免费退租", "Your renter can now leave for free")
    } else {
        zh += "你可以免费退租，剩余租金会退回。";
        en += "You can end the rental for free and get the unused rent back.";
        move_hint(p, &mut zh, &mut en);
        ("你现在可以免费退租", "You can now end your rental for free")
    };
    Some(LocalizedCopy {
        title_zh: title_zh.into(),
        title_en: title_en.into(),
        zh,
        en,
    })
}

fn label(p: &Value) -> &str {
    p["clientLabel"]
        .as_str()
        .or_else(|| p["clientReference"].as_str())
        .filter(|s| {
            !s.trim().is_empty()
                && s.len() <= 320
                && s.chars()
                    .all(|c| (c.is_ascii() && !c.is_control()) || ('一'..='鿿').contains(&c))
        })
        .unwrap_or("Client")
}

pub(super) fn positive_units(p: &Value, key: &str) -> Option<String> {
    let units = p[key].as_str()?;
    if units.parse::<i64>().ok()? <= 0 {
        return None;
    }
    dollars(&json!({"amountUnits":units}))
}

/// The compensation part of a settlement after the seller took the machine back.
fn reclaim_result(p: &Value) -> Option<(String, String)> {
    let seller = p["role"] == "provider";
    let paid = positive_units(p, "reclaimPaidUnits");
    let until = || notice_time(p["contestUntil"].as_str()?);
    Some(match (p["reclaimState"].as_str()?, paid) {
        ("paid", Some(x)) if seller => (
            format!("提前收回另补偿租客 {x}，从这笔租金收入里扣。"),
            format!(
                " The renter also received {x} for the early reclaim, taken from what this rental earned you."
            ),
        ),
        ("paid", Some(x)) => (
            format!("卖家提前收回，另补偿你 {x}，已到账。"),
            format!(" You also received {x} because the seller took it back early."),
        ),
        ("paid", None) if seller => (
            "这笔租金收入已没有可退的部分，不用另外补偿。".into(),
            " No extra compensation was due because this rental had no refundable income left."
                .into(),
        ),
        ("paid", None) => (
            "卖家这笔租金收入已没有可退的部分，所以没有另外补偿。".into(),
            " There was no extra compensation because the seller had no refundable income left from this rental.".into(),
        ),
        ("pending", _) => (
            "提前收回的补偿还在处理，办好会再通知。".into(),
            " The compensation for the early reclaim is still being processed. We'll let you know."
                .into(),
        ),
        ("contestable", _) if seller => {
            let at = until()?;
            (
                format!("你选了租客违规，没有自动补偿。租客可在 {at} 前申请，由站长裁定。"),
                format!(
                    " You reported a violation, so nothing was paid automatically. The renter can object until {at}, and the site owner decides."
                ),
            )
        }
        ("contestable", _) if p["reclaimCapUnits"] == "0" => (
            "卖家说你违规，所以没有自动补偿。这笔租金收入也没有可退的部分。".into(),
            " The seller reported a violation, so no compensation was paid. This rental also has no refundable income left.".into(),
        ),
        ("contestable", _) => {
            let (at, cap) = (until()?, positive_units(p, "reclaimCapUnits")?);
            (
                format!(
                    "卖家说你违规，所以没有自动补偿。不认可可在 {at} 前申请，最多 {cap}，由站长裁定。"
                ),
                format!(
                    " The seller reported a violation, so no compensation was paid. If you disagree, you can ask for up to {cap} before {at}. The site owner decides."
                ),
            )
        }
        ("contested", _) => (
            "提前收回的补偿等站长裁定。".into(),
            " The site owner is deciding on compensation for the early reclaim.".into(),
        ),
        ("resolved", Some(x)) => (
            format!("站长裁定提前收回补偿 {x}。"),
            format!(" The site owner awarded {x} for the early reclaim."),
        ),
        ("resolved", None) => (
            "站长裁定这次提前收回不用补偿。".into(),
            " The site owner decided that no compensation is due for the early reclaim.".into(),
        ),
        _ => return None,
    })
}

/// Compensation paid after the settlement notice went out.
fn reclaim_paid(p: &Value, label: &str) -> Option<LocalizedCopy> {
    let x = positive_units(p, "reclaimPaidUnits")?;
    Some(if p["role"] == "provider" {
        LocalizedCopy {
            title_zh: format!("{label} 提前收回的补偿已付"),
            title_en: format!("Early reclaim compensation paid for {label}"),
            zh: format!("你提前收回了 {label}，已补偿租客 {x}，从这笔租金收入里扣。"),
            en: format!(
                "You took {label} back early. The renter received {x}, taken from what this rental earned you."
            ),
        }
    } else {
        LocalizedCopy {
            title_zh: format!("{label} 提前收回的补偿已到账"),
            title_en: format!("Compensation received for {label}"),
            zh: format!("卖家提前收回了 {label}，补偿 {x} 已到你的钱包。"),
            en: format!(
                "The seller took {label} back early. {x} in compensation is in your wallet."
            ),
        }
    })
}

fn seller_settlement(p: &Value, label: &str) -> LocalizedCopy {
    use crate::client_market_termination::{
        AI_REASON, COUNTRY_REASON, OUTAGE_REASON, PRICE_REASON,
    };
    let compensation = positive_units(p, "compensationUnits");
    let held = positive_units(p, "heldUnits");
    let service_issue = matches!(
        p["reason"].as_str(),
        Some("provider_issue" | "platform_issue")
    );
    // Receipts from before `disputeUsed` can only tell when a service issue ended in a fee.
    // A zero cap can skip the claim entirely.
    let decided =
        held.is_none() && (p["disputeUsed"] == true || service_issue && compensation.is_some());
    let (zh, en) = match p["reason"].as_str().unwrap_or_default() {
        "voluntary" => ("租客主动退租。", "The renter ended the rental."),
        "provider_issue" | "platform_issue" => (
            "租客因服务问题退租。",
            "The renter left over a service issue.",
        ),
        "provider_reclaim" => ("你收回了机器。", "You reclaimed the machine."),
        "trial_completed" => ("试用已结束。", "The trial ended."),
        "workspace_expired" => (
            "租约到期，没有续租。",
            "The rental expired without renewal.",
        ),
        "insufficient_funds" => (
            "租客余额不足，扣款失败。",
            "The renter's balance was too low for the charge.",
        ),
        "client_price_unconfirmed" => (
            "租客没有同意新价格，租约到期结束。",
            "The renter did not accept the new price, so the rental ended.",
        ),
        PRICE_REASON => (
            "你提出涨价后，租客退租，免补偿。",
            "The renter left after your price increase. No exit fee applies.",
        ),
        "client_unreachable" => (
            "机器一直连不上，租约已结束。",
            "The rental ended because the machine stayed offline.",
        ),
        OUTAGE_REASON => (
            "机器中断，租客免补偿退租。",
            "The renter left after an outage. No exit fee applies.",
        ),
        COUNTRY_REASON => (
            "出口国家变了，租客免补偿退租。",
            "The renter left after the country changed. No exit fee applies.",
        ),
        AI_REASON => (
            "机器连续 48 小时连不上模型服务，租客免补偿退租。",
            "The renter left after 48 hours without access to an AI service. No exit fee applies.",
        ),
        _ => ("租约已结束。", "The rental ended."),
    };
    let (mut zh, mut en) = (zh.to_owned(), en.to_owned());
    if decided {
        zh += "申诉已处理。";
        en += " The claim is closed.";
        if compensation.is_none() {
            zh += "这次退租没有补偿。";
            en += " You do not receive an exit fee.";
        }
    }
    if let Some(amount) = compensation {
        zh += &format!("退租补偿 {amount}，结算 7 天后自动转入钱包，不收服务费。");
        en += &format!(
            " You receive an exit fee of {amount}. It goes to your wallet automatically 7 days after settlement, with no service fee."
        );
    }
    if let Some(amount) = positive_units(p, "walletReturnUnits") {
        zh += &format!("已退给租客 {amount}。");
        en += &format!(" The renter received a refund of {amount}.");
    }
    if let Some((more_zh, more_en)) = reclaim_result(p) {
        zh += &more_zh;
        en += &more_en;
    }
    if let Some(amount) = held {
        zh += &format!("有争议的 {amount} 暂时冻结。");
        en += &format!(" The disputed {amount} is on hold.");
    }
    let (title_zh, title_en) = if decided {
        (
            format!("{label} 的退租申诉已处理"),
            format!("Exit fee claim for {label} is closed"),
        )
    } else if label == "Client" {
        ("Client 租约已结束".into(), "Client rental has ended".into())
    } else {
        (
            format!("{label} 的租约已结束"),
            format!("Rental of {label} has ended"),
        )
    };
    LocalizedCopy {
        title_zh,
        title_en,
        zh,
        en,
    }
}

// Email and Telegram give the exact deadline its own row and keep the 72-hour rule.
pub(super) fn claim_copy(p: &Value, deadline: Option<&str>) -> LocalizedCopy {
    let label = label(p).trim();
    if p["action"] == "responded" {
        LocalizedCopy {
            title_zh: format!("{label} 的退租申诉已有回复"),
            title_en: format!("The seller responded to the claim for {label}"),
            zh: "卖家已正式回复。仍有争议的补偿会冻结到站长裁决或买家撤回申诉。聊天消息不影响结算。".into(),
            en: "The seller has responded. Disputed compensation stays on hold for an Owner decision unless the buyer withdraws the claim. Chat messages do not settle the claim.".into(),
        }
    } else if p["role"] == "provider" {
        let (zh, en) = if let Some(at) = deadline.and_then(notice_time) {
            (
                format!("请在 {at} 前减免补偿或申请站长裁决。"),
                format!("By {at}, reduce or waive the exit fee, or ask the site owner to decide."),
            )
        } else {
            ("买家申请减免退租补偿。请在 72 小时内减免补偿或申请站长裁决。".into(),
             "The buyer asked to reduce or waive the fee for ending the rental early. Reduce or waive it, or ask the site owner to decide, within 72 hours.".into())
        };
        LocalizedCopy {
            title_zh: format!("{label} 的租客申请减免退租补偿"),
            title_en: format!("The renter of {label} requested a lower exit fee"),
            zh: zh + "逾期未回复，剩余补偿自动免除。",
            en: en + " Otherwise the remaining fee is waived.",
        }
    } else {
        LocalizedCopy {
            title_zh: format!("已收到你对 {label} 的退租申诉"),
            title_en: format!("Your exit fee claim for {label} is open"),
            zh: "已收到你的申诉。仅冻结有争议的补偿，其他未用租金在清理确认后退回。卖家 72 小时内未回复，剩余补偿自动免除。你可以在退租记录中撤回申诉。".into(),
            en: "Your claim is open. Only disputed compensation is on hold. Other unused rent is returned after cleanup. If the seller does not respond within 72 hours, the remaining fee is waived. You can withdraw your claim in the rental record.".into(),
        }
    }
}

pub(super) fn copy(event: &str, p: &Value) -> Option<LocalizedCopy> {
    copy_for(event, p, false)
}

pub(super) fn copy_for(event: &str, p: &Value, external: bool) -> Option<LocalizedCopy> {
    if event == "client_termination_claim" {
        return Some(claim_copy(p, p["responseDeadline"].as_str()));
    }
    if event != "client_termination_settled" {
        p.get("leaseId")?.as_str()?;
    }
    let label = label(p);
    if event == "client_lease_expiring" && p["term"] == "idle" {
        let at = DateTime::from_timestamp(p["endsAt"].as_i64()?, 0)?.format("%Y-%m-%d %H:%M UTC");
        return Some(LocalizedCopy {
            title_zh: format!("{label} 即将自动收回"),
            title_en: format!("{label} will be released soon"),
            zh: format!(
                "你有一阵没用这台 Client 了。将于 {at} 自动收回，机器上的数据会删除。打开工作区或点「继续保留」就能留住。"
            ),
            en: format!(
                "This Client is idle. It will be released at {at} and its data deleted. Open the workspace or select Keep to keep it."
            ),
        });
    }
    if event == "client_termination_settled"
        && matches!(p["reason"].as_str(), Some("idle" | "unused"))
    {
        let seller = p["role"] == "provider";
        let (zh, en) = if p["reason"] == "unused" {
            (
                "租客没用过，已收回。".to_owned(),
                "The unused Client was reclaimed.".to_owned(),
            )
        } else {
            let days = p["idleDays"].as_i64()?;
            if seller {
                (
                    format!("租客 {days} 天没用，已自动空出来。"),
                    format!("The Client was released after {days} days of inactivity."),
                )
            } else {
                (
                    format!("连续 {days} 天没用，已自动收回。"),
                    format!("Released after {days} days of inactivity."),
                )
            }
        };
        let (tail, more) = if seller {
            ("可以再租。", " You can rent it out again.")
        } else if p["deleted"] == true {
            (
                "机器上的数据已删除。",
                " The data on this Client has been deleted.",
            )
        } else {
            ("数据还在清理中。", " Cleanup is pending.")
        };
        return Some(LocalizedCopy {
            title_zh: format!("{label} 租用已结束"),
            title_en: format!("Rental ended for {label}"),
            zh: zh + tail,
            en: en + more,
        });
    }
    if event == "client_termination_settled" && p["action"] == "reclaim_paid" {
        return reclaim_paid(p, label.trim());
    }
    if event == "client_termination_settled" && p["role"] == "provider" {
        return Some(seller_settlement(p, label.trim()));
    }
    if matches!(event, changes::CHANGED | changes::RESTORED) {
        return change_copy(p, label, event == changes::RESTORED);
    }
    if event == "client_price_decision" {
        let price = dollars(&json!({"amountMinor":p["priceMinor"]}))?;
        let at =
            DateTime::from_timestamp(p["effectiveAt"].as_i64()?, 0)?.format("%Y-%m-%d %H:%M UTC");
        let agreed = p["agreed"] == true;
        return Some(LocalizedCopy {
            title_zh: if agreed {
                "租客已同意新价格"
            } else {
                "租客已关闭自动续费"
            }
            .into(),
            title_en: if agreed {
                "New price accepted"
            } else {
                "Auto-renewal turned off"
            }
            .into(),
            zh: if agreed {
                format!("{label} 的租客已同意从 {at} 起每月付 {price}。")
            } else {
                format!("{label} 的租客已改主意，不再按 {price} 续租。")
            },
            en: if agreed {
                format!("The tenant of {label} agreed to pay {price} a month from {at}.")
            } else {
                format!("The tenant of {label} will no longer renew at {price}.")
            },
        });
    }
    let entry = kind(event)?;
    let (mut title_zh, mut title_en) = (entry.subject_zh, entry.subject_en);
    let (mut zh, mut en) = match event {
        "client_lease_down" => {
            let at = DateTime::from_timestamp(p["startedAt"].as_i64()?, 0)?
                .format(if external {
                    "%Y-%m-%d %H:%M UTC"
                } else {
                    "%m-%d %H:%M UTC"
                })
                .to_string();
            let (zh, en) = match p["term"].as_str()? {
                "trial" => (
                    "中断时间不计入试用。",
                    "Downtime does not count toward your trial. ",
                ),
                "monthly" => (
                    "不可用的小时不收费。",
                    "Unavailable hours are not charged. ",
                ),
                _ => ("", ""),
            };
            (
                format!("{label} 从 {at} 起连不上。{zh}机器上的数据还在，恢复后会通知你。"),
                format!(
                    "{label} has been offline since {at}. {en}Your data is still on the machine. We’ll let you know when it’s back."
                ),
            )
        }
        "client_lease_back" => {
            let minutes = (p["seconds"].as_i64()? + 30) / 60;
            let mut zh = format!(
                "{label} 已恢复，这次中断 {}。",
                outage_duration(minutes, true)
            );
            let mut en = format!(
                "{label} is back online after {}.",
                outage_duration(minutes, false)
            );
            if p["term"] == "trial" {
                zh += "中断时间不计入试用。";
                en += " Downtime does not count toward your trial.";
            } else if p["term"] == "monthly" {
                if let Some(raw) = p["refundUnits"].as_str().filter(|u| *u != "0") {
                    let amount = dollars(&json!({"amountUnits":raw}))?;
                    zh += &format!("已退回 {amount}。");
                    en += &format!(" We’ve refunded {amount}.");
                }
                if p["pending"] == true {
                    zh += "不收费的部分会在整点结算后退回。";
                    en += " Any outstanding refund will be credited after hourly settlement.";
                }
            }
            (zh, en)
        }
        "client_lease_exit_free" => {
            if p["continuous"] == true {
                (
                    format!("{label} 已连续中断 48 小时，现在退租不用付补偿。"),
                    format!(
                        "{label} has been offline for 48 hours straight. You can now end the rental without paying compensation."
                    ),
                )
            } else {
                (
                    format!("{label} 最近 7 天累计中断已满 48 小时，现在退租不用付补偿。"),
                    format!(
                        "{label} has been offline for a total of 48 hours in the last 7 days. You can now end the rental without paying compensation."
                    ),
                )
            }
        }
        "client_price_increase" | "client_price_changed" => {
            let at = DateTime::from_timestamp(p["effectiveAt"].as_i64()?, 0)?
                .format("%Y-%m-%d %H:%M UTC");
            let old = dollars(&json!({"amountMinor":p["oldPriceMinor"]}))?;
            let new = dollars(&json!({"amountMinor":p["priceMinor"]}))?;
            if p["revised"] == true {
                title_zh = "卖家调整了新价格";
                title_en = "The seller revised the new price";
            }
            match p["action"].as_str()? {
                "increase" => (
                    format!(
                        "{label} 现在每月 {old}，{at} 起每月 {new}。要继续租，请先同意新价格。不同意就到期结束，不扣款，数据会删除。"
                    ),
                    format!(
                        "{label} costs {old} a month now. From {at} it will cost {new}. Agree to the new price to continue. Otherwise the rental ends that day without a charge and your data will be deleted."
                    ),
                ),
                "decrease" => (
                    format!("{label} 现在每月 {old}，{at} 起降到 {new}，自动生效。"),
                    format!(
                        "{label} costs {old} a month now. The lower price of {new} applies automatically from {at}."
                    ),
                ),
                "withdraw" => (
                    format!("{label} 原定 {at} 起每月 {new}，卖家已撤回。月租仍是 {old}。"),
                    format!(
                        "The seller withdrew the {new} price for {label} due on {at}. Rent stays at {old} a month."
                    ),
                ),
                _ => return None,
            }
        }
        "client_lease_expiring" => {
            let at = DateTime::from_timestamp(p["endsAt"].as_i64()?, 0)?
                .format("%Y-%m-%d %H:%M UTC")
                .to_string();
            let (zh, en) = match p["term"].as_str()? {
                "price" => (
                    format!("{label} 的新价还没同意，租约将在 {at} 结束，不扣款"),
                    format!(
                        "You have not agreed to the new price for {label}. The rental ends at {at} without a charge"
                    ),
                ),
                "free" => (
                    format!("{label} 的免费期将于 {at} 结束"),
                    format!("The free term for {label} ends at {at}"),
                ),
                "trial" => (
                    format!("{label} 的试用预计于 {at} 结束"),
                    format!("The trial for {label} is expected to end at {at}"),
                ),
                "reclaim" => (
                    format!("卖家将于 {at} 收回 {label}"),
                    format!("The seller will reclaim {label} at {at}"),
                ),
                _ => (
                    format!("{label} 将于 {at} 到期，自动续租已关闭"),
                    format!("{label} expires at {at}. Auto-renewal is off"),
                ),
            };
            // Only a reclaim that cuts the paid month short carries these.
            let (pay_zh, pay_en) = if p["reclaimViolation"] == true {
                (
                    "没用完的租金全退。卖家说你违规，不认可可在结束后 72 小时内申请补偿。".into(),
                    " All unused rent is refunded. The seller reported a violation. If you disagree, you can ask for compensation within 72 hours after it ends.".into(),
                )
            } else if let Some(x) = positive_units(p, "reclaimPayUnits") {
                (
                    format!("没用完的租金全退，卖家另补偿你约 {x}。"),
                    format!(
                        " All unused rent is refunded, and the seller also pays you about {x}."
                    ),
                )
            } else {
                (String::new(), String::new())
            };
            (
                format!("{zh}。{pay_zh}到期后这台机器上的账号、Share 和 Key 都会删除。"),
                format!(
                    "{en}.{pay_en} All accounts, Shares and API keys on this machine will be deleted when the rental ends."
                ),
            )
        }
        "renewal_upcoming_shortfall" => {
            let at = notice_time(p["renewsAt"].as_str()?)?;
            let gap = dollars(p)?;
            if p["trialWindow"].is_string() {
                (
                    format!(
                        "{label} 的试用预计于 {at} 结束，首月还差 {gap}。扣款失败会立即收回机器并删除数据。"
                    ),
                    format!(
                        "The trial for {label} is expected to end at {at}. You need {gap} more for the first month. If the charge fails, the machine is reclaimed immediately and its data deleted."
                    ),
                )
            } else {
                (
                    format!(
                        "{label} 将于 {at} 自动续租，还差 {gap}。扣款失败会停用，24 小时内没有充值就会删除机器上的数据。"
                    ),
                    format!(
                        "You need {gap} more to renew {label} at {at}. If the charge fails, access stops. The data on it is deleted unless you top up within 24 hours."
                    ),
                )
            }
        }
        "contract_suspended" => {
            let at = notice_time(p["terminatesAt"].as_str()?)?;
            (
                format!(
                    "{label} 续租没有成功，已停用。{at} 前充值就会自动恢复，过时会删除机器上的账号、Share 和 Key。"
                ),
                format!(
                    "{label} could not be renewed and is paused. Top up before {at} to resume. After that, its accounts, Shares and API keys are deleted."
                ),
            )
        }
        "contract_terminating_soon" => {
            let at = notice_time(p["terminatesAt"].as_str()?)?;
            (
                format!("{label} 将在 {at} 删除数据，现在充值还能恢复。"),
                format!("The data on {label} will be deleted at {at}. Top up now to keep it."),
            )
        }
        "contract_resumed" => (
            format!("{label} 已续租，可以继续使用。"),
            format!("{label} is renewed and ready to use."),
        ),
        "client_termination_settled" if p["role"] == "buyer" => {
            title_zh = "Client 租约已结束";
            title_en = "Your Client rental has ended";
            let (reason_zh, reason_en) = match p["reason"].as_str().unwrap_or_default() {
                "client_price_unconfirmed" => (
                    "未同意新价格，租约已到期，未扣款",
                    "The rental ended without a charge because the new price was not accepted.",
                ),
                "client_price_increase" => (
                    "卖家提出涨价，退租免补偿",
                    "The seller proposed a higher price. No early exit fee was charged.",
                ),
                "client_unreachable" => (
                    "机器一直连不上，租约已结束",
                    "The rental ended because the machine stayed offline.",
                ),
                "workspace_expired" => ("到期未续租", "The rental expired without renewal."),
                "insufficient_funds" => (
                    "余额不足，扣款失败",
                    "Your balance was too low for the charge.",
                ),
                "voluntary" | "provider_issue" | "platform_issue" => {
                    ("你已退租", "You ended the rental.")
                }
                crate::client_market_termination::OUTAGE_REASON => (
                    "因机器中断免补偿退租",
                    "You ended the rental without compensation due to downtime.",
                ),
                crate::client_market_termination::COUNTRY_REASON => (
                    "因出口国家变化免费退租",
                    "You ended the rental for free after the country changed.",
                ),
                crate::client_market_termination::AI_REASON => (
                    "因连续 48 小时连不上模型服务，已免费退租",
                    "You ended the rental for free after 48 hours without access to an AI service.",
                ),
                "provider_reclaim" => ("卖家已收回机器", "The seller reclaimed the machine."),
                "trial_completed" => ("试用期已结束，未扣款", "The trial ended without a charge."),
                _ => ("租约已结束", "The rental ended."),
            };
            let mut zh = format!("{label} · {reason_zh}。");
            let mut en = format!("{label} · {reason_en}");
            if let Some(deleted) = p["deleted"].as_bool() {
                if deleted {
                    zh += "机器上的工作区数据已删除。";
                    en += " The workspace data on this machine has been deleted.";
                } else {
                    zh += "访问已关闭，尚未确认工作区数据已删除。";
                    en += " Access has ended. Workspace deletion has not yet been confirmed.";
                }
            }
            if let Some(amount) = positive_units(p, "walletReturnUnits") {
                zh += &format!("已退回钱包 {amount}。");
                en += &format!(" {amount} was returned to your wallet.");
            }
            if let Some(amount) = positive_units(p, "compensationUnits") {
                zh += &format!("付给卖家的提前退租补偿 {amount}。");
                en += &format!(" The seller received {amount} for the early end.");
            }
            if let Some((more_zh, more_en)) = reclaim_result(p) {
                zh += &more_zh;
                en += &more_en;
            }
            (zh, en)
        }
        _ => return None,
    };
    if matches!(event, "client_lease_exit_free" | "client_lease_expiring")
        || (event == "client_price_increase" && p["rentalsPaused"] == true)
    {
        move_hint(p, &mut zh, &mut en);
    }
    if event == "client_termination_settled" && p["role"] == "buyer" {
        zh += "有备份可以在新 Client 导入。";
        en += " If you have a backup, you can import it on a new Client.";
    }
    Some(LocalizedCopy {
        title_zh: title_zh.into(),
        title_en: title_en.into(),
        zh,
        en,
    })
}

const BACKUP: &str = "下载备份 / Download backup";

pub(super) fn action(item: &Claimed) -> Option<&'static str> {
    item.payload.get("leaseId")?.as_str()?;
    match item.event_kind.as_str() {
        changes::CHANGED if item.payload["role"] == "provider" => Some("查看挂售 / View listing"),
        changes::CHANGED => Some("免费退租 / End rental for free"),
        "client_price_increase" => Some("查看新价 / View new price"),
        "client_price_changed" => Some("管理租约 / Manage rental"),
        "client_lease_expiring" => Some(match item.payload["term"].as_str()? {
            "idle" => "我租的 Client / My rentals",
            "price" => "查看新价 / View new price",
            "monthly" => "开启自动续租 / Enable auto-renewal",
            "trial" => "试用后继续租用 / Continue after trial",
            _ => BACKUP,
        }),
        "client_lease_exit_free" => Some("免补偿退租 / End rental without compensation"),
        "client_lease_down"
        | "client_lease_back"
        | "renewal_upcoming_shortfall"
        | "contract_suspended"
        | "contract_terminating_soon"
        | "contract_resumed"
        | "client_termination_settled" => Some("管理租约 / Manage rental"),
        _ => None,
    }
}

pub(super) fn extra(item: &Claimed, link: &str) -> Option<(&'static str, String)> {
    match item.event_kind.as_str() {
        "client_lease_expiring" | "client_price_increase" => {
            Some((BACKUP, format!("{}backup", link.strip_suffix("renew")?)))
        }
        _ if !can_shop(&item.payload) => None,
        "client_termination_settled" => Some(("再租一台 / Rent another Client", catalog(link)?)),
        changes::CHANGED | "client_lease_exit_free" if item.payload["role"] != "provider" => {
            Some(("选购 Client / Browse Clients", catalog(link)?))
        }
        _ => None,
    }
}

// Legacy copies have no field. An explicit null means the live check failed.
fn can_shop(p: &Value) -> bool {
    p.get("rentalsPaused").is_none() || p["rentalsPaused"] == false
}

fn move_hint(p: &Value, zh: &mut String, en: &mut String) {
    if p["rentalsPaused"] == true {
        zh.push_str("现在暂停了新的租用，请先下载备份。");
        en.push_str(" New rentals are paused right now, so download a backup first.");
    } else if can_shop(p) {
        zh.push_str("可以先租一台新的，把账号搬过去。");
        en.push_str(" You can rent a new Client first and move your accounts there.");
    }
}

fn catalog(link: &str) -> Option<String> {
    Some(format!(
        "{}?view=catalog&scope=all",
        link.split_once('?')?.0
    ))
}

#[cfg(test)]
#[test]
fn idle_notice_and_receipts_do_not_blame_either_party() {
    let n = copy(
        "client_lease_expiring",
        &json!({"leaseId":"l","term":"idle","idleDays":7,"endsAt":1800000000}),
    )
    .unwrap();
    assert!(n.zh.contains("继续保留") && n.en.contains("Keep") && !n.zh.contains("卖家"));
    for role in ["buyer", "provider"] {
        let n = copy(
            "client_termination_settled",
            &json!({"role":role,"reason":"idle","idleDays":3,"deleted":true}),
        )
        .unwrap();
        assert!(n.zh.contains("3 天") && n.en.contains("3 days"));
        assert!(n.zh.contains(if role == "buyer" {
            "已删除"
        } else {
            "可以再租"
        }));
        assert!(!n.en.contains("seller reclaimed"));
    }
}
