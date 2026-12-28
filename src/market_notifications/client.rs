//! Buyer-only Client notices. The bell, email and Telegram use the same facts.
use super::*;

pub(super) fn copy(event: &str, p: &Value) -> Option<LocalizedCopy> {
    p.get("leaseId")?.as_str()?;
    let entry = kind(event)?;
    let label = p["clientLabel"]
        .as_str()
        .or_else(|| p["clientReference"].as_str())
        .and_then(email::clean_text)
        .unwrap_or("Client");
    let (mut title_zh, mut title_en) = (entry.subject_zh, entry.subject_en);
    let (zh, en) = match event {
        "client_lease_down" => {
            let at = DateTime::from_timestamp(p["startedAt"].as_i64()?, 0)?
                .format("%m-%d %H:%M UTC")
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
        "client_lease_expiring" => {
            let at = DateTime::from_timestamp(p["endsAt"].as_i64()?, 0)?
                .format("%Y-%m-%d %H:%M UTC")
                .to_string();
            let (zh, en) = match p["term"].as_str()? {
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
            (
                format!("{zh}。到期后这台机器上的账号、Share 和 Key 都会删除。"),
                format!(
                    "{en}. All accounts, Shares and API keys on this machine will be deleted when the rental ends."
                ),
            )
        }
        "renewal_upcoming_shortfall" => {
            let at = DateTime::parse_from_rfc3339(p["renewsAt"].as_str()?)
                .ok()?
                .with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string();
            let gap = dollars(p)?;
            (
                format!(
                    "{label} 将于 {at} 自动续租，还差 {gap}。扣款失败会立即收回机器并删除数据。"
                ),
                format!(
                    "You need {gap} more to renew {label} at {at}. If the charge fails, the machine will be reclaimed immediately and its data deleted."
                ),
            )
        }
        "client_termination_settled" if p["role"] == "buyer" => {
            title_zh = "Client 租约已结束";
            title_en = "Your Client rental has ended";
            let (reason_zh, reason_en) = match p["reason"].as_str()? {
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
                "provider_reclaim" => ("卖家已收回机器", "The seller reclaimed the machine."),
                "trial_completed" => ("试用期已结束，未扣款", "The trial ended without a charge."),
                _ => ("租约已结束", "The rental ended."),
            };
            let (data_zh, data_en) = if p["deleted"] == true {
                (
                    "机器上的工作区数据已删除。",
                    "The workspace data on this machine has been deleted.",
                )
            } else {
                (
                    "访问已关闭，尚未确认工作区数据已删除。",
                    "Access has ended. Workspace deletion has not yet been confirmed.",
                )
            };
            let mut zh = format!("{label} · {reason_zh}。{data_zh}");
            let mut en = format!("{label} · {reason_en} {data_en}");
            let paid = |key: &str| {
                let raw = p[key].as_str().filter(|v| *v != "0")?;
                dollars(&json!({"amountUnits":raw}))
            };
            if let Some(amount) = paid("walletReturnUnits") {
                zh += &format!("已退回钱包 {amount}。");
                en += &format!(" {amount} was returned to your wallet.");
            }
            if let Some(amount) = paid("compensationUnits") {
                zh += &format!("付给卖家的提前退租补偿 {amount}。");
                en += &format!(" The seller received {amount} for the early end.");
            }
            (zh, en)
        }
        _ => return None,
    };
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
        "client_lease_expiring" => Some(match item.payload["term"].as_str()? {
            "monthly" => "开启自动续租 / Enable auto-renewal",
            "trial" => "试用后继续租用 / Continue after trial",
            _ => BACKUP,
        }),
        "client_lease_exit_free" => Some("免补偿退租 / End rental without compensation"),
        "client_lease_down"
        | "client_lease_back"
        | "renewal_upcoming_shortfall"
        | "client_termination_settled" => Some("管理租约 / Manage rental"),
        _ => None,
    }
}

pub(super) fn extra(item: &Claimed, link: &str) -> Option<(&'static str, String)> {
    match item.event_kind.as_str() {
        "client_lease_expiring" => Some((BACKUP, format!("{}backup", link.strip_suffix("renew")?))),
        "client_termination_settled" => Some((
            "再租一台 / Rent another Client",
            format!("{}?view=catalog&scope=all", link.split_once('?')?.0),
        )),
        _ => None,
    }
}
