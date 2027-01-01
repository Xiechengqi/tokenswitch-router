//! Channel-agnostic notification composition.
//!
//! One [`ComposedNotice`] feeds every outbound channel and the in-app center:
//! Bark gets a scannable title + compact plain text, Telegram gets MarkdownV2,
//! email gets the shared HTML card. The header (Router identity) and footer
//! (region · domain · deep link) are built once here so every channel shows
//! the same, branded, minimal frame.

use crate::client_clock::KIND as CLIENT_ENTRY;
use crate::entry_health::PEER_KIND;
use crate::metrics::llm_held::KIND as HELD;
use crate::notification_kinds::{self, NoticeLevel};

pub const BRAND: &str = "TokenSwitch Router";

/// Everything a channel needs to render one notification. Facts are already
/// display-formatted strings; channels never re-interpret raw payloads.
/// Some renderers (Telegram Markdown, email) are wired in as user-facing
/// channels adopt the composer; until then they are exercised by unit tests.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ComposedNotice {
    pub level: NoticeLevel,
    /// Stable kind id, e.g. `llm_error_rate` or `market_voucher_dispute`.
    pub kind: String,
    /// Short state suffix for operator alerts: firing/resolved; empty for
    /// business events.
    pub state: String,
    pub title_zh: String,
    pub title_en: String,
    pub summary_zh: String,
    pub summary_en: String,
    pub action_zh: Option<String>,
    pub action_en: Option<String>,
    pub facts: Vec<(String, String)>,
    pub href: String,
    pub occurred_at: i64,
    pub region: String,
    pub domain: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertCopy {
    pub title_zh: String,
    pub title_en: String,
    pub summary_zh: String,
    pub summary_en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_zh: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_en: Option<String>,
}

fn decimal(value: f64) -> String {
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

pub(crate) fn is_market_alert(kind: &str) -> bool {
    kind.starts_with("market_")
        || matches!(
            kind,
            "share_control_dead_letter" | "share_grant_contract_violation"
        )
}

fn alert_duration(secs: u64) -> (String, String) {
    let minutes = secs / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if minutes == 0 {
        ("不到 1 分钟".into(), "less than a minute".into())
    } else if hours == 0 {
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        (format!("{minutes} 分钟"), format!("{minutes} {unit}"))
    } else if days == 0 {
        match minutes % 60 {
            0 => (format!("{hours} 小时"), format!("{hours} h")),
            m => (
                format!("{hours} 小时 {m} 分钟"),
                format!("{hours} h {m} min"),
            ),
        }
    } else {
        let unit = if days == 1 { "day" } else { "days" };
        match hours % 24 {
            0 => (format!("{days} 天"), format!("{days} {unit}")),
            h => (
                format!("{days} 天 {h} 小时"),
                format!("{days} {unit} {h} h"),
            ),
        }
    }
}

fn sentence(text: &str, period: &str) -> String {
    let text = text.trim();
    if text.is_empty() || text.ends_with(['。', '.', '！', '!', '？', '?', '…']) {
        text.into()
    } else {
        format!("{text}{period}")
    }
}

pub(crate) fn reminder_summary(copy: &mut AlertCopy, secs: u64, open_count: Option<u64>) {
    let (zh, en) = alert_duration(secs);
    let gap = if secs < 60 { "" } else { " " };
    copy.summary_zh = format!("{}已持续{gap}{zh}。", sentence(&copy.summary_zh, "。"));
    copy.summary_en = sentence(&copy.summary_en, ".");
    if !copy.summary_en.is_empty() {
        copy.summary_en.push(' ');
    }
    copy.summary_en.push_str(&format!("Open for {en}."));
    if let Some(count) = open_count.filter(|&n| n > 1) {
        let more = count - 1;
        copy.summary_zh
            .push_str(&format!("同类还有 {more} 条未处理。"));
        let (noun, verb) = if more == 1 {
            ("alert", "is")
        } else {
            ("alerts", "are")
        };
        copy.summary_en
            .push_str(&format!(" {more} more {noun} of this kind {verb} open."));
    }
}

fn alert_name(value: &serde_json::Value) -> Option<&str> {
    value.as_str().and_then(crate::metrics::alert_label)
}

fn recovery_summary(copy: &mut AlertCopy, kind: &str, facts: &serde_json::Value) {
    let duration = facts["durationSecs"].as_u64();
    let trigger = &facts["trigger"];
    match kind {
        crate::database_backup::offsite::KIND => {
            copy.summary_zh = "异地备份告警已解除。".into();
            copy.summary_en = "The offsite backup warning has cleared.".into();
            return;
        }
        crate::database_backup::KIND => {
            copy.summary_zh = "数据库已成功备份。".into();
            copy.summary_en = "The database backup succeeded.".into();
            return;
        }
        "router_unexpected_exit" => {
            copy.summary_zh = "Router 已稳定运行 10 分钟。".into();
            copy.summary_en = "Router has been running steadily for 10 minutes.".into();
            return;
        }
        "router_task_stopped" => return,
        crate::entry_health::KIND | PEER_KIND | crate::database_watch::KIND => {
            let database = kind == crate::database_watch::KIND;
            if database {
                copy.summary_zh = "主数据库已恢复响应。".into();
                copy.summary_en = "The main database is responding again.".into();
            } else {
                let (zh, en) = entry_address(kind, trigger);
                copy.summary_zh = format!("{zh} 已恢复。");
                copy.summary_en = format!("{en} is reachable again.");
            }
            if let Some(secs) = facts["outageSecs"].as_u64().or(duration) {
                let (zh, en) = alert_duration(secs);
                let verb = if kind == PEER_KIND {
                    "停了 "
                } else if !database {
                    "中断了"
                } else if secs < 60 {
                    "卡了"
                } else {
                    "卡了 "
                };
                copy.summary_zh.push_str(&format!("{verb}{zh}。"));
                copy.summary_en
                    .push_str(&format!(" The outage lasted {en}."));
            }
            return;
        }
        "platform_email_failing" => {
            copy.summary_zh = "Resend 已重新接收平台邮件。".into();
            copy.summary_en = "Resend is accepting platform email again.".into();
            return;
        }
        HELD => {
            let share = alert_name(&facts["share"]).or_else(|| alert_name(&trigger["share"]));
            (copy.summary_zh, copy.summary_en) = match (share, facts["reason"].as_str()) {
                (Some(share), Some("condition_cleared")) => (
                    format!("Share {share} 的长回复又能边写边出现了。"),
                    format!("Long replies on Share {share} are streaming again."),
                ),
                (Some(share), Some("no_long_replies")) => (
                    format!("Share {share} 已经 24 小时没有长回复，不确定是否恢复。"),
                    format!(
                        "Share {share} has had no long replies for 24 hours, so we can't tell if it's fixed."
                    ),
                ),
                _ => ("告警已关闭。".into(), "The alert has closed.".into()),
            };
            return;
        }
        "llm_target_failing" => {
            let first = &trigger["targets"][0];
            let (Some(share), Some(model), Some(count)) = (
                alert_name(&first["share"]),
                alert_name(&first["model"]),
                trigger["targetCount"].as_u64().filter(|&n| n > 0),
            ) else {
                copy.summary_zh = "不再看到连续失败。".into();
                copy.summary_en = "We no longer see repeated failures.".into();
                return;
            };
            let inactive = facts["reason"] == "no_requests";
            let succeeded = facts["allSucceeded"] == true;
            if count == 1 {
                let zh = format!("Share {share} 的 {model}");
                let en = format!("{model} on Share {share}");
                if inactive {
                    copy.summary_zh = format!("{zh} 已经 24 小时没有请求，不确定是否修好。");
                    copy.summary_en = format!(
                        "{en} has had no requests for 24 hours, so we can't tell if it's fixed."
                    );
                } else if succeeded {
                    copy.summary_zh = format!("{zh} 已有请求成功。");
                    copy.summary_en = format!("{en} has had a successful request.");
                } else {
                    copy.summary_zh =
                        format!("{zh} 不再连续失败，但最近没有成功请求，不确定是否修好。");
                    copy.summary_en = format!(
                        "{en} is no longer failing repeatedly, but it has had no recent successful request, so we can't tell if it's fixed."
                    );
                }
            } else {
                // Only the models named in the firing notice were checked.
                let count = count.min(5);
                let zh = format!("Share {share} 的 {model} 等 {count} 个模型");
                let en = format!("{count} models on Share {share}, including {model},");
                if inactive {
                    copy.summary_zh = format!("{zh}里，有的已经 24 小时没有请求，不确定是否修好。");
                    copy.summary_en = format!(
                        "At least one of the {en} has had no requests for 24 hours, so we can't tell if they're fixed."
                    );
                } else if succeeded {
                    copy.summary_zh = format!("{zh}均已有请求成功。");
                    copy.summary_en = format!("{en} have each had a successful request.");
                } else {
                    copy.summary_zh =
                        format!("{zh}不再连续失败，但其中有模型最近没有成功请求，不确定是否修好。");
                    copy.summary_en = format!(
                        "{en} are no longer failing repeatedly, but at least one has had no recent successful request, so we can't tell if they're fixed."
                    );
                }
            }
        }
        "token_model_unavailable" => {
            let first = &trigger["models"][0];
            let (Some(model), Some(count)) =
                (alert_name(&first["model"]), trigger["modelCount"].as_u64())
            else {
                copy.summary_zh = "买家请求不再因为没有卖家被拒。".into();
                copy.summary_en =
                    "Requests are no longer being refused for lack of a seller.".into();
                return;
            };
            if first["reason"] != "not_listed" {
                copy.summary_zh = format!("买家对 {model} 的请求不再因为没有卖家被拒。");
                copy.summary_en = format!(
                    "Requests for {model} are no longer being refused for lack of a seller."
                );
            } else if count == 1 {
                copy.summary_zh = format!("没上架的模型 {model} 最近不再被反复请求。");
                copy.summary_en = format!(
                    "Buyers have stopped repeatedly requesting the unlisted model {model}."
                );
            } else {
                copy.summary_zh = format!("{model} 等 {count} 个没上架的模型最近不再被反复请求。");
                copy.summary_en = format!(
                    "Buyers have stopped repeatedly requesting {count} unlisted models, including {model}."
                );
            }
        }
        "llm_error_rate" | "ssh_emfile" => {
            if copy.summary_zh.is_empty() {
                copy.summary_zh = "告警触发条件已解除。".into();
                copy.summary_en = "The alert condition cleared.".into();
            }
            return;
        }
        "client_removed" => return,
        "client_recovered" | CLIENT_ENTRY => {}
        _ if is_market_alert(kind) => {
            if !copy.summary_zh.is_empty() {
                copy.summary_zh = format!("原告警：{}", sentence(&copy.summary_zh, "。"));
                copy.summary_en = format!("Original alert: {} ", sentence(&copy.summary_en, "."));
            }
            copy.summary_zh.push_str(if duration.is_some() {
                "已处理，"
            } else {
                "已处理。"
            });
            copy.summary_en.push_str("Handled.");
        }
        _ => {
            copy.summary_zh = "已恢复正常。".into();
            copy.summary_en = "Back to normal.".into();
        }
    }
    if let Some(secs) = duration {
        let (zh, en) = alert_duration(secs);
        let gap = if secs < 60 { "" } else { " " };
        copy.summary_zh.push_str(&format!("告警持续{gap}{zh}。"));
        if !copy.summary_en.is_empty() {
            copy.summary_en.push(' ');
        }
        copy.summary_en.push_str(&format!("The alert lasted {en}."));
    }
}

/// Task identifiers come from the spawn sites, never from exception text.
pub(crate) fn task_names(name: &str) -> (&str, &str) {
    match name {
        crate::run_health::OFFSITE => ("异地备份", "Offsite backup"),
        crate::run_health::BACKUPS => ("数据库备份", "Database backup"),
        crate::run_health::METRICS => ("指标采集", "Metrics collection"),
        crate::run_health::ALERTING => ("告警服务", "Alert service"),
        "Market payments" => ("充值对账", "Top-up reconciliation"),
        "Market finance audit" => ("账目核对", "Finance audit"),
        "Market notifications" => ("市场通知", "Market notifications"),
        "Market notification tracking" => ("市场通知跟踪", "Market notification tracking"),
        "PerPay reconciliation" => ("PerPay 对账", name),
        "Binance Pay reconciliation" => ("币安支付对账", name),
        "Payment sweeps" => ("充值漏单检查", "Missed payment checks"),
        "Voucher maintenance" => ("卡密维护", name),
        "Earnings settlement" => ("收益结算", name),
        "Market wallet delivery" => ("市场钱包同步", name),
        "USD/CNY market FX" => ("美元兑人民币汇率更新", "Exchange rate updates"),
        "USD tariff delivery" => ("美元费率同步", name),
        "Token usage comparison" => ("Token 用量比对", name),
        "Token stop sync" => ("Token 市场停用同步", name),
        "Token Market maintenance" => ("Token 市场维护", name),
        "Token route writer" => ("Token 路由记录写入", name),
        "Token settlement" => ("Token 结算与对账", "Token settlement and reconciliation"),
        "Token price estimates" => ("Token 价格估算", name),
        "Token speed metrics" => ("Token 速度统计", name),
        "Daily quota maintenance" => ("每日额度维护", name),
        "Market alert scanner" => ("市场到货提醒", "Market availability alerts"),
        "Server log maintenance" => ("服务器日志维护", name),
        "Client lifecycle recovery" => ("Client 操作恢复", name),
        "Debug session cleanup" => ("调试会话清理", name),
        "moderation event writer" => ("审核事件写入", "Moderation event writer"),
        "Router federation" => ("Router 联邦同步", name),
        "Router upgrade recovery" => ("Router 升级恢复", name),
        "password security notifications" => ("密码安全通知", "Password security notifications"),
        "local user administration" => ("本地用户管理", "Local user administration"),
        "cleanup" => ("过期数据清理", "Expired data cleanup"),
        "database sync" => ("数据库同步", "Database sync"),
        "database watch" => ("主数据库检查", "Main database checks"),
        "IP blacklist logger" => ("IP 黑名单日志", name),
        "Share request watchdog" => ("Share 请求监控", name),
        "Agent detection policy" => ("Agent 识别策略更新", "Agent detection policy updates"),
        "Agent capture writer" => ("Agent 样本写入", name),
        "Free Share protection" => ("免费 Share 保护", name),
        "request moderation" => ("请求审核", "Request moderation"),
        "route health probe" => ("路由健康检查", "Route health checks"),
        "public entry probe" => ("公网访问检查", "Public address checks"),
        crate::entry_health::peers::TASK => ("其他 Router 检查", "Other Router checks"),
        "Share runtime refresh" => ("Share 状态更新", name),
        "Share catalog refresh" => ("Share 目录更新", name),
        "Share model health" => ("Share 模型健康检查", name),
        "Share model health retention" => ("Share 模型健康记录清理", name),
        "Share request log recovery" => ("Share 请求日志恢复", name),
        "Share listing usage rollup" => ("Share 挂售用量汇总", name),
        "Subscription usage" => ("订阅用量统计", name),
        "Market Provider rank" => ("市场供应商排名", "Market provider ranking"),
        "Resend usage refresh" => ("Resend 用量更新", name),
        "clock health" => ("时钟检查", "Clock checks"),
        "client notifications" => ("Client 通知", "Client notifications"),
        "telegram bot" => ("Telegram 机器人", "Telegram bot"),
        "chat email notifications" => ("聊天邮件通知", "Chat email notifications"),
        "online Client Market" => ("在线 Client 市场", "Online Client Market"),
        "Share Market" => ("Share 市场", name),
        _ => (name, name),
    }
}

fn task_summary(copy: &mut AlertCopy, name: &str, resolved: bool) {
    let (zh, en) = task_names(name);
    (copy.summary_zh, copy.summary_en) = if resolved {
        (format!("{zh}已恢复。"), format!("{en} is running again."))
    } else if crate::run_health::auto_restart(name) {
        (
            format!("{zh}中断过，已自动重新启动。"),
            format!("{en} stopped and was restarted automatically."),
        )
    } else {
        (
            format!("{zh}已停止，需要重启 Router 才能恢复。"),
            format!("{en} stopped. Restart Router to resume it."),
        )
    };
}

fn exit_summary(copy: &mut AlertCopy, facts: &serde_json::Value) {
    let reboot = facts["hostRebooted"] == true;
    if let Some(secs) = facts["downtimeSecs"].as_u64() {
        let (zh, en) = if secs < 60 {
            let unit = if secs == 1 { "second" } else { "seconds" };
            (format!("{secs} 秒"), format!("{secs} {unit}"))
        } else {
            alert_duration(secs)
        };
        if reboot {
            copy.summary_zh = format!("服务器重启过，Router 停了约 {zh}。");
            copy.summary_en = format!("The server rebooted. Router was down for about {en}.");
        } else {
            copy.summary_zh = format!("Router 上次没有正常停止，停了约 {zh}后重新启动。");
            copy.summary_en =
                format!("Router did not shut down normally. It restarted after about {en}.");
        }
    } else if reboot {
        copy.summary_zh = "服务器重启过，Router 已重新启动。".into();
        copy.summary_en = "Router restarted after the server rebooted.".into();
    } else {
        copy.summary_zh = "Router 上次没有正常停止，现已重新启动。".into();
        copy.summary_en = "Router restarted after an unclean shutdown.".into();
    }
    if let Some(count) = facts["count"].as_u64().filter(|n| *n > 1) {
        copy.summary_zh
            .push_str(&format!("30 分钟内第 {count} 次异常退出。"));
        copy.summary_en.push_str(&format!(
            " Router exited unexpectedly {count} times in 30 minutes."
        ));
    }
}

fn entry_address(kind: &str, facts: &serde_json::Value) -> (String, String) {
    if kind == PEER_KIND {
        return facts["address"]
            .as_str()
            .and_then(crate::config::watch_origin)
            .map(|address| (address.clone(), address))
            .unwrap_or_else(|| ("另一台 Router".into(), "The other Router".into()));
    }
    let (zh, en) = match facts["entry"].as_str() {
        Some("web") => ("主站", "Main site"),
        Some("api") => ("API", "API"),
        Some("share") => ("Share", "Share"),
        _ => ("公网地址", "Public address"),
    };
    if let Some(address) = facts["address"].as_str()
        && crate::metrics::alert_label(address.trim_start_matches("*.")).is_some()
    {
        return (format!("{zh} {address}"), format!("{en} {address}"));
    }
    (zh.into(), en.into())
}

// Only display our own descriptions, never a provider string from the facts.
fn email_reason(
    facts: &serde_json::Value,
) -> (&'static str, &'static str, &'static str, &'static str) {
    use crate::email_health::Reason;
    match serde_json::from_value(facts["reason"].clone()) {
        Ok(Reason::Credentials) => (
            "发信密钥无效或权限不足。",
            "The sending key is invalid or lacks permission.",
            "请更换 Resend 密钥。",
            "Replace the Resend API key.",
        ),
        Ok(Reason::Domain) => (
            "发件域名未验证或发件地址无效。",
            "The sending domain is unverified or the sender address is invalid.",
            "请核对发件地址，在 Resend 验证发件域名。",
            "Check the sender address and verify the domain in Resend.",
        ),
        Ok(Reason::Quota) => (
            "发信额度已用完。",
            "The email quota is exhausted.",
            "请升级 Resend 套餐或等待额度重置。",
            "Upgrade the Resend plan or wait for the quota to reset.",
        ),
        Ok(Reason::Unreachable) | Err(_) => (
            "邮件服务暂时不可用。",
            "The email service is unavailable.",
            "请检查服务器网络和 Resend 状态页。",
            "Check the server network and the Resend status page.",
        ),
    }
}

fn email_action(
    entry: &notification_kinds::NoticeKind,
    facts: &serde_json::Value,
) -> (String, String) {
    let (_, _, zh, en) = email_reason(facts);
    (
        format!("{zh}{}", entry.copy.action_zh.unwrap_or_default()),
        format!("{en} {}", entry.copy.action_en.unwrap_or_default()),
    )
}

fn alert_action(
    entry: Option<&notification_kinds::NoticeKind>,
    state: &str,
    facts: &serde_json::Value,
) -> (Option<String>, Option<String>) {
    let Some(entry) = entry else {
        return (None, None);
    };
    if state == "resolved"
        || (entry.kind == "router_task_stopped"
            && facts["name"]
                .as_str()
                .is_some_and(crate::run_health::auto_restart))
    {
        return (None, None);
    }
    if entry.kind == "platform_email_failing" {
        let (zh, en) = email_action(entry, facts);
        return (Some(zh), Some(en));
    }
    if entry.kind == crate::entry_health::KIND {
        let (_, _, zh, en) =
            notification_kinds::entry_reason(facts["reason"].as_str().unwrap_or_default());
        return (Some(zh.into()), Some(en.into()));
    }
    if entry.kind == crate::database_watch::KIND
        && let Some((zh, en)) = notification_kinds::database_blocker(facts)
    {
        return (
            Some(format!("{}{zh}", entry.copy.action_zh.unwrap_or_default())),
            Some(format!("{} {en}", entry.copy.action_en.unwrap_or_default())),
        );
    }
    (
        entry.copy.action_zh.map(str::to_owned),
        entry.copy.action_en.map(str::to_owned),
    )
}

// The bell and event history have only a summary. Keep essential advice inline.
pub fn alert_copy(kind: &str, title: &str, state: &str, facts: &serde_json::Value) -> AlertCopy {
    let mut copy = incident_copy(kind, title, state, facts);
    let actions = (copy.action_zh.take(), copy.action_en.take());
    if matches!(
        kind,
        "platform_email_failing"
            | HELD
            | CLIENT_ENTRY
            | crate::entry_health::KIND
            | PEER_KIND
            | crate::database_watch::KIND
    ) && let (Some(zh), Some(en)) = actions
    {
        copy.summary_zh.push_str(&zh);
        copy.summary_en.push(' ');
        copy.summary_en.push_str(&en);
    }
    copy
}

// Audits recorded before the case totals were added only have the number of findings.
pub(crate) fn incident_copy(
    kind: &str,
    title: &str,
    state: &str,
    facts: &serde_json::Value,
) -> AlertCopy {
    let mut copy = alert_summary(kind, title, state, facts);
    if matches!(
        kind,
        "market_finance_audit_mismatch" | "finance_audit_mismatch"
    ) && state != "resolved"
        && copy.summary_zh.is_empty()
    {
        (copy.summary_zh, copy.summary_en) = match facts["findings"].as_u64() {
            Some(n) => (
                format!("发现 {n} 处不一致。"),
                format!("Found {n} mismatch{}.", if n == 1 { "" } else { "es" }),
            ),
            None => ("发现不一致。".into(), "The audit found a mismatch.".into()),
        };
    }
    copy
}

fn append_worst(copy: &mut AlertCopy, worst: &serde_json::Value, failed: u64) {
    let first = &worst[0];
    let (Some(model), Some(n), Some(total)) = (
        first["model"].as_str(),
        first["failed"].as_u64(),
        first["eligible"].as_u64(),
    ) else {
        return;
    };
    if n < failed.div_ceil(2) || worst[1]["failed"].as_u64() == Some(n) {
        copy.summary_zh.push_str("失败分布在多个 Share 或模型。");
        copy.summary_en
            .push_str(" Failures were spread across several Shares or models.");
        return;
    }
    // The leader has no usable model id, so there is nothing to name.
    if model == "-" {
        return;
    }
    let (zh, en) = match first["share"].as_str() {
        Some(share) => (
            format!("Share {share} 的 {model}"),
            format!("{model} on Share {share}"),
        ),
        None => (format!("模型 {model}"), model.to_owned()),
    };
    copy.summary_zh
        .push_str(&format!("主要是 {zh}，{total} 次里失败 {n} 次。"));
    copy.summary_en.push_str(&format!(
        " The most affected was {en}, with {n} failures in {total} requests."
    ));
}

fn held_summary(
    copy: &mut AlertCopy,
    facts: &serde_json::Value,
    entry: &notification_kinds::NoticeKind,
    evaluating: bool,
) {
    let names = (alert_name(&facts["share"]), alert_name(&facts["models"][0]));
    if evaluating && let (Some(share), Some(model)) = names {
        copy.summary_zh =
            format!("Share {share} 的长回复之前攒到最后才一起出现，多为 {model}。还没有确认修好。");
        copy.summary_en = format!(
            "Long replies on Share {share} were arriving all at once, mostly from {model}. We haven't confirmed it's fixed."
        );
        return;
    }
    let ((Some(share), Some(model)), Some(long), Some(held)) = (
        names,
        facts["long"].as_u64().filter(|&n| n >= 5),
        facts["held"].as_u64(),
    ) else {
        copy.summary_zh = entry.copy.summary_zh.into();
        copy.summary_en = entry.copy.summary_en.into();
        return;
    };
    copy.summary_zh = format!(
        "Share {share} 最近 10 分钟有 {long} 条长回复，其中 {held} 条攒到最后才一起出现，多为 {model}。用的人要等整段写完才看到字，写得很久的还可能超时。"
    );
    copy.summary_en = format!(
        "On Share {share}, {held} of {long} long replies in the last 10 minutes arrived all at once, mostly from {model}. People see nothing until the whole reply is done, and very long replies may time out."
    );
    if let Some(n) = facts["otherShares"].as_u64().filter(|&n| n > 0) {
        let verb = if n == 1 { "Share has" } else { "Shares have" };
        copy.summary_zh
            .push_str(&format!("另有 {n} 份 Share 也这样。"));
        copy.summary_en
            .push_str(&format!(" {n} other {verb} the same problem."));
    }
}

fn target_summary(copy: &mut AlertCopy, facts: &serde_json::Value, evaluating: bool) {
    let first = &facts["targets"][0];
    let (Some(share), Some(model), Some(count)) = (
        alert_name(&first["share"]),
        alert_name(&first["model"]),
        facts["targetCount"].as_u64(),
    ) else {
        return;
    };
    let name = format!("Share {share} 的 {model}");
    if evaluating && count == 1 {
        copy.summary_zh = format!("{name} 之前连续失败，还没有确认修好。");
        copy.summary_en = format!(
            "{model} on Share {share} was failing repeatedly. We haven't confirmed it's fixed."
        );
        return;
    }
    let models = (count > 1 && facts["failed"].is_u64()).then(|| {
        facts["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .filter_map(|row| alert_name(&row["model"]))
            .collect::<Vec<_>>()
    });
    if evaluating && let Some(names) = &models {
        copy.summary_zh = format!(
            "Share {share} 有 {count} 个模型之前连续失败，包括 {}。还没有确认都修好。",
            names.join("、")
        );
        copy.summary_en = format!(
            "{count} models on Share {share} were failing repeatedly, including {}. We haven't confirmed they're all fixed.",
            names.join(", ")
        );
        return;
    }
    let (Some(n), Some(total)) = (first["failed"].as_u64(), first["eligible"].as_u64()) else {
        return;
    };
    let (zh, en) = if n == total {
        (
            format!("失败 {n} 次，没有成功过"),
            format!("all {n} requests"),
        )
    } else {
        (
            format!("{total} 次里失败 {n} 次"),
            format!("{n} of {total} requests"),
        )
    };
    if let Some(names) = models {
        copy.summary_zh = format!(
            "最近 10 分钟，Share {share} 有 {count} 个模型连续失败，包括{}。其中 {model} {zh}。",
            names.join("、")
        );
        copy.summary_en = format!(
            "In the last 10 minutes, {count} models on Share {share} had repeated failures, including {}. For {model}, {en} failed.",
            names.join(", ")
        );
    } else if count > 1 {
        // Older incidents grouped pairs across Shares.
        copy.summary_zh =
            format!("最近 10 分钟，{count} 组 Share 和模型连续失败。其中 {name} {zh}。");
        copy.summary_en = format!(
            "In the last 10 minutes, {count} Share and model pairs had repeated failures. For {model} on Share {share}, {en} failed."
        );
    } else {
        copy.summary_zh = format!("最近 10 分钟，{name} {zh}。");
        copy.summary_en =
            format!("In the last 10 minutes, {en} for {model} on Share {share} failed.");
    }
}

// Claim text, seller replies and receipts stay behind the dashboard login. Older
// alerts can even carry free text in "reason", so only translate known codes.
fn decision_summary(kind: &str, facts: &serde_json::Value) -> Option<(String, String)> {
    use crate::token_market::spend::units_usd;
    let amount = |key: &str| {
        let value = &facts[key];
        let n = value.as_i64().or_else(|| value.as_str()?.parse().ok())?;
        (n >= 0).then(|| units_usd(n))
    };
    let name = |key: &str| {
        let text = facts[key].as_str()?;
        // Model variants also use parentheses.
        crate::metrics::alert_label(&text.replace(['(', ')'], ""))?;
        Some(text)
    };
    let cause = facts["cause"].as_str();
    match kind {
        "market_share_daily_claim" | "market_token_dispute" => {
            let amount = amount("amountUnits")?;
            let (zh, en) = match facts["problem"].as_str()? {
                "unavailable" => ("用不了或一直报错", "Unavailable or repeated errors"),
                "slow" => ("太慢", "Too slow"),
                "model" => ("回答的模型不对", "Wrong model answered"),
                "usage" => ("用量不对", "Incorrect usage"),
                "other" => ("其他", "Other"),
                _ => ("其他问题", "Other issue"),
            };
            let (reply, response) = match facts["response"].as_str()? {
                "declined" => ("卖家不同意退款。", "The seller declined the refund."),
                "manual" => ("等你裁决。", "Your decision is needed."),
                _ => return None,
            };
            let (subject, item) = if kind == "market_share_daily_claim" {
                let share = name("share")?;
                // A quota day is a UTC calendar day, independent of the delivery clock.
                let day = chrono::DateTime::from_timestamp(
                    facts["day"].as_i64()?.checked_mul(86400)?,
                    0,
                )?;
                (
                    format!(" {share} {}（UTC）", day.format("%-m 月 %-d 日")),
                    format!("{share} on {} (UTC)", day.format("%b %-d")),
                )
            } else {
                let model = name("model")?;
                (format!("一笔 {model} 订单"), format!("a {model} order"))
            };
            Some((
                format!("买家申诉{subject}「{zh}」，涉及 {amount}。{reply}"),
                format!("A buyer disputed {amount} for {item}, citing “{en}”. {response}"),
            ))
        }
        "market_token_review_due" => {
            let (zh, en) = match cause {
                Some("cleanup_grant_changed") => {
                    return Some((
                        "下架时授权有变动，请复核。".into(),
                        "The grant changed while unlisting. Please review it.".into(),
                    ));
                }
                Some("supply_cleanup_failed") => {
                    return Some((
                        "下架未完成，请复核。".into(),
                        "Unlisting failed. Please review it.".into(),
                    ));
                }
                Some("identity") => ("收款身份待确认", "Payee needs verification"),
                Some("verification") => ("用量核验暂时受阻", "Usage verification delayed"),
                Some("finance") => ("资金核验受阻", "Payout check blocked"),
                Some("reconciliation_required") => ("账务需复核", "Accounting review required"),
                Some("late_usage_conflict") => ("迟到用量冲突", "Late usage conflict"),
                Some("conflicting_receipt") => ("回执冲突", "Conflicting receipt"),
                Some("usage_high") => ("输入和输出偏高", "High reported input and output"),
                Some("usage_input_high") => ("输入偏高", "High reported input"),
                Some("usage_output_high") => ("输出偏高", "High reported output"),
                None if matches!(facts["stage"].as_u64(), Some(1 | 2))
                    || (facts["stage"] == "overdue"
                        && matches!(facts["response"].as_str(), Some("manual" | "declined"))) =>
                {
                    ("买家的申诉还没处理", "The buyer's claim is still open")
                }
                None if facts["stage"] == "overdue" => ("复核逾期", "Review overdue"),
                _ => return None,
            };
            let model = name("model")?;
            let amount = amount("amountUnits")?;
            Some((
                format!("一笔 {model} 订单（{amount}）需要复核：{zh}。"),
                format!("A {model} order ({amount}) needs review. {en}."),
            ))
        }
        "market_voucher_dispute" => {
            let (zh, en) = match facts["action"].as_str()? {
                "late" => (
                    "买家在订单关闭后说已付款。",
                    "The buyer reported payment after the order closed.",
                ),
                "disputed" => ("付款有争议。", "The payment is disputed."),
                "reversed" => (
                    "卖家报告交卡后付款被撤回。请核对双方说明。",
                    "The seller reports a payment reversal after delivery. Review both statements.",
                ),
                "appealed" => (
                    "买家申诉，请复核购买限制。卡密和款项不变。",
                    "The buyer appealed. Review the purchase restriction only. Vouchers and money stay unchanged.",
                ),
                "escalated" => (
                    "买家说已付款，24 小时仍未解决。",
                    "The buyer reported payment 24 hours ago. The case is still open.",
                ),
                _ => return None,
            };
            let price = |key: &str| {
                Some(units_usd(
                    crate::market_wallet::units_from_minor(facts[key].as_i64()?).ok()?,
                ))
            };
            let face = price("faceMinor")?;
            let face = face.strip_suffix(".00").unwrap_or(&face);
            let cards = match facts["quantity"].as_u64()? {
                0 => return None,
                1 => face.to_owned(),
                n => format!("{n} × {face}"),
            };
            let pay = price("payMinor")?;
            let pay = match facts["currency"].as_str()? {
                "USD" => pay,
                "CNY" => pay.replacen('$', "¥", 1),
                _ => return None,
            };
            Some((
                format!("一笔 {cards} 卡密订单（应付 {pay}）需要核对。{zh}"),
                format!("Check a {cards} voucher order ({pay} due). {en}"),
            ))
        }
        "market_client_compensation_dispute" | "market_client_compensation_dispute_overdue" => {
            let cap = amount("capUnits")?;
            if kind.ends_with("_overdue") {
                let days = facts["waitDays"].as_u64()?;
                Some((
                    format!("退租补偿最多 {cap}，已等 {days} 天，裁决已逾期。"),
                    format!(
                        "Compensation for ending the rental is capped at {cap}. The decision is overdue after {days} days."
                    ),
                ))
            } else {
                Some((
                    format!("退租补偿最多 {cap}，责任待定，等你裁决。"),
                    format!(
                        "Compensation for ending the rental is capped at {cap}. Please decide who is responsible."
                    ),
                ))
            }
        }
        _ => None,
    }
}

fn missing_summary(copy: &AlertCopy, kind: &str, facts: &serde_json::Value) -> (String, String) {
    let (zh, en) = match kind {
        "market_topup_review_stale" => {
            if let Some(n) = facts["count"].as_u64() {
                let subject = if n == 1 {
                    "top-up needs"
                } else {
                    "top-ups need"
                };
                return (
                    format!("有 {n} 笔充值等待人工核对。"),
                    format!("{n} {subject} manual review."),
                );
            }
            ("有充值等待人工核对。", "A top-up needs manual review.")
        }
        "market_topup_reconcile_failing" => {
            if let Some(n) = facts["failures"].as_u64() {
                let times = if n == 1 { "time" } else { "times" };
                return (
                    format!("充值核对已失败 {n} 次。"),
                    format!("Top-up reconciliation failed {n} {times}."),
                );
            }
            (
                "有充值多次核对失败。",
                "Repeated attempts to reconcile a top-up failed.",
            )
        }
        "market_payment_secret_unreadable" => (
            "支付渠道密钥无法读取，充值受阻。",
            "A payment channel key is unreadable, blocking top-ups.",
        ),
        "market_payment_channel_auth_failed" => (
            "支付网关拒绝了渠道凭据。",
            "The payment gateway rejected the channel credentials.",
        ),
        "market_gateway_identity_conflict" => (
            "支付网关的商户身份与绑定信息不符。",
            "The gateway merchant does not match the linked account.",
        ),
        "market_gateway_orphan_paid_order" => (
            "有一笔网关收款找不到对应的充值单。",
            "A gateway payment has no matching top-up.",
        ),
        "market_gateway_external_refund" => (
            "支付网关有一笔退款待核对。",
            "A gateway refund needs checking.",
        ),
        "market_duplicate_external_reference" => (
            "多笔付款使用了同一流水号。",
            "Multiple payments share a transfer reference.",
        ),
        "market_channel_promoted_live" => {
            ("支付渠道已开始正式收款。", "A payment channel is now live.")
        }
        "market_dispute_opened" => (
            "有一笔服务争议待处理。",
            "A service dispute needs a response.",
        ),
        "market_earning_unlock_failed" => (
            "有一笔到期收益未能解冻。",
            "An earning could not be released when due.",
        ),
        "market_client_cleanup_finalization_failed" => (
            "Client 已清理，退租结算尚未完成。",
            "Client cleanup is complete. The rental still needs settlement.",
        ),
        "market_share_termination_finance_pending" => (
            "Share 已回收，退租结算尚未完成。",
            "The Share was revoked. The rental still needs settlement.",
        ),
        "market_token_source_review_requested" => {
            if let Some(n) = facts["modelCount"].as_u64() {
                let models = if n == 1 { "model" } else { "models" };
                return (
                    format!("有自定义来源等待核验，涉及 {n} 个模型。"),
                    format!("A custom source with {n} {models} needs review."),
                );
            }
            (
                "有自定义来源等待核验。",
                "A custom source is awaiting review.",
            )
        }
        _ => {
            return (
                sentence(&copy.title_zh, "。"),
                sentence(&copy.title_en, "."),
            );
        }
    };
    (zh.into(), en.into())
}

fn alert_since(facts: &serde_json::Value) -> Option<String> {
    let since = chrono::DateTime::from_timestamp(facts["since"].as_i64()?, 0)?;
    Some(since.format("%Y-%m-%d %H:%M UTC").to_string())
}

fn append_share_impact(copy: &mut AlertCopy, impact: &serde_json::Value) {
    let [Some(total), Some(accepting), Some(listed), Some(rented)] =
        ["total", "accepting", "listed", "rented"].map(|k| impact[k].as_u64())
    else {
        return;
    };
    if total == 0 {
        copy.summary_zh.push_str("上面没有 Share，不影响买家。");
        copy.summary_en
            .push_str(" This Client has no Shares. No buyers are affected.");
        return;
    }
    let plural = if total == 1 { "" } else { "s" };
    copy.summary_zh
        .push_str(&format!("上面有 {total} 份 Share"));
    copy.summary_en
        .push_str(&format!(" This Client has {total} Share{plural}."));
    let mut zh = Vec::new();
    let mut en = Vec::new();
    for (n, cn, verb) in [
        (accepting, "接单", "accepting requests"),
        (listed, "挂售", "listed"),
        (rented, "出租", "rented"),
    ] {
        if n > 0 {
            zh.push(format!("{n} 份正在{cn}"));
            let be = if n == 1 { "is" } else { "are" };
            en.push(format!("{n} {be} {verb}"));
        }
    }
    if zh.is_empty() {
        copy.summary_zh.push_str("，都没有在接单、挂售或出租。");
        copy.summary_en.push_str(if total == 1 {
            " It is not accepting requests, listed or rented."
        } else {
            " None are accepting requests, listed or rented."
        });
    } else {
        copy.summary_zh.push_str(&format!("：{}。", zh.join("，")));
        copy.summary_en.push_str(&format!(" {}.", en.join(". ")));
    }
}

fn client_presence_copy(copy: &mut AlertCopy, facts: &serde_json::Value) {
    let client = alert_name(&facts["clientLabel"])
        .map_or_else(|| "Client".into(), |name| format!("Client {name}"));
    let count = facts["outageCount"].as_u64().unwrap_or(0);
    match facts["presenceEvent"].as_str() {
        Some("again") => {
            copy.title_zh = "Client 又掉线了".into();
            copy.title_en = "Client offline again".into();
            copy.summary_zh = format!(
                "{client} 又掉线了：恢复后不到 1 小时，这是第 2 次。之后不再逐次通知，稳定在线 1 小时后再告诉你。"
            );
            copy.summary_en = format!(
                "{client} went offline for the second time, less than an hour after reconnecting. You won't be notified of each drop. We'll tell you once it has been online for 1 hour."
            );
        }
        Some("long") => {
            copy.title_zh = "Client 已连续离线 30 分钟".into();
            copy.title_en = "Client offline for 30 minutes".into();
            copy.summary_zh = format!("{client} 已连续离线 30 分钟。");
            copy.summary_en = format!("{client} has been offline for 30 minutes.");
        }
        Some("update" | "watching") if count >= 2 => {
            if facts["presenceEvent"] == "watching" {
                copy.title_zh = "Client 已连回，还在观察".into();
                copy.title_en = "Client back online under observation".into();
                copy.summary_zh = format!("{client} 已连回，还在观察。这段时间掉线 {count} 次。");
                copy.summary_en =
                    format!("{client} is back online after {count} outages. Monitoring continues.");
                copy.action_zh = None;
                copy.action_en = None;
            } else {
                copy.summary_zh = format!("{client} 目前离线。这段时间掉线 {count} 次。");
                copy.summary_en = format!("{client} is offline. There have been {count} outages.");
            }
        }
        Some("stable") if count >= 2 => {
            copy.title_zh = "Client 已稳定在线".into();
            copy.title_en = "Client connection stable".into();
            let secs = facts["offlineSecs"].as_u64().unwrap_or(0);
            let (zh, en) = match secs / 60 {
                0 => ("0 分钟".into(), "0 minutes".into()),
                // Keep the total in hours and minutes even when alert_duration switches to days.
                minutes if minutes >= 24 * 60 => match (minutes / 60, minutes % 60) {
                    (h, 0) => (format!("{h} 小时"), format!("{h} h")),
                    (h, m) => (format!("{h} 小时 {m} 分钟"), format!("{h} h {m} min")),
                },
                _ => alert_duration(secs),
            };
            copy.summary_zh =
                format!("{client} 已稳定在线 1 小时。这段时间掉线 {count} 次，共 {zh}。");
            copy.summary_en = format!(
                "{client} has been online for 1 hour. The {count} outages lasted {en} in total."
            );
        }
        _ => {}
    }
    append_share_impact(copy, &facts["impact"]);
}

pub(crate) fn share_presence_copy(
    phase: &str,
    labels: &[&str],
    total: usize,
    count: u64,
    seconds: i64,
) -> serde_json::Value {
    let n = labels.len();
    let mut names: Vec<_> = labels
        .iter()
        .map(|name| crate::namespace::parse_share_label(name).map(|parsed| parsed.label))
        .collect::<Result<_, _>>()
        .unwrap_or_default();
    names.sort_unstable();
    names.truncate(3);
    let (zh_name, en_name, zh_list, en_list) = match names.as_slice() {
        [name] if phase != "joined" => (
            format!("Share {name}"),
            format!("Share {name}"),
            String::new(),
            String::new(),
        ),
        _ => {
            let noun = if n == 1 { "Share" } else { "Shares" };
            let mut zh = format!("{n} 份 Share");
            let en = if phase == "joined" {
                format!("{n} more {noun}")
            } else {
                format!("{n} {noun}")
            };
            let (zh_list, en_list) = if names.is_empty() {
                (String::new(), String::new())
            } else if n > names.len() {
                zh = format!("{} 等 {zh}", names.join("、"));
                (String::new(), format!(", including {}", names.join(", ")))
            } else {
                (
                    format!("：{}", names.join("、")),
                    format!(": {}", names.join(", ")),
                )
            };
            (zh, en, zh_list, en_list)
        }
    };
    let is = if n == 1 { "is" } else { "are" };
    let (zh, en) = match phase {
        "offline" => (
            format!("{zh_name} 已离线{zh_list}。"),
            format!("{en_name} {is} offline{en_list}."),
        ),
        "again" => (
            format!(
                "{zh_name} 又离线了{zh_list}。恢复后不到 1 小时，这是第 2 次。之后不再逐次说明，全部稳定在线 1 小时后再说。"
            ),
            format!(
                "{en_name} {is} offline again{en_list}. This is the second outage, less than an hour after the last recovery. We won't post each one, and will post once all Shares have been online for 1 hour."
            ),
        ),
        "joined" => {
            let now = if total == 1 { "is" } else { "are" };
            (
                format!("又有 {zh_name} 离线{zh_list}。现在共 {total} 份离线。"),
                format!("{en_name} {is} offline{en_list}. {total} {now} offline now."),
            )
        }
        "long" => {
            let have = if n == 1 { "has" } else { "have" };
            (
                format!("{zh_name} 已连续离线 30 分钟{zh_list}。"),
                format!("{en_name} {have} been offline for 30 minutes{en_list}."),
            )
        }
        "recovered" => {
            let (zh, en) = alert_duration(seconds as u64);
            let (approx, about) = if seconds < 60 {
                ("", "")
            } else {
                ("约 ", "about ")
            };
            if n == 1 {
                (
                    format!("{zh_name} 已恢复，离线了{approx}{zh}。"),
                    format!("{en_name} is back online after {about}{en}."),
                )
            } else {
                (
                    format!("{n} 份 Share 已全部恢复，前后{approx}{zh}。"),
                    format!("All {n} Shares are back online. The outage lasted {about}{en}."),
                )
            }
        }
        "stable" => {
            let (zh, en) = alert_duration(seconds as u64);
            let noun = if total == 1 { "Share" } else { "Shares" };
            (
                format!(
                    "Share 已全部稳定在线 1 小时。这段时间离线 {count} 次，涉及 {total} 份 Share，共 {zh}。"
                ),
                format!(
                    "All Shares have been online for 1 hour. There were {count} outages affecting {total} {noun}, {en} in total."
                ),
            )
        }
        _ => unreachable!(),
    };
    serde_json::json!({"summary":en, "summaryZh":zh})
}

fn alert_summary(kind: &str, title: &str, state: &str, facts: &serde_json::Value) -> AlertCopy {
    let resolved = state == "resolved";
    // Resume and silence-expiry notifications can also carry the current evaluation.
    let evaluating =
        matches!(state, "firing" | "acknowledged" | "silenced") && facts["evaluation"].is_string();
    let kind = match kind {
        "client_offline" if resolved && facts["reason"] == "installation_removed" => {
            "client_removed"
        }
        "client_offline" if resolved => "client_recovered",
        _ => kind,
    };
    let entry = notification_kinds::describe(kind);
    let kind = entry.map_or(kind, |e| e.kind);
    let (action_zh, action_en) = alert_action(entry, state, facts);
    let mut copy = AlertCopy {
        action_zh,
        action_en,
        title_zh: entry.map_or(title, |e| e.copy.title_zh).into(),
        title_en: entry.map_or(title, |e| e.copy.title_en).into(),
        summary_zh: String::new(),
        summary_en: String::new(),
    };
    if kind == CLIENT_ENTRY
        && let Some(entry) = entry
    {
        let label = facts.get("name").unwrap_or(&facts["trigger"]["name"]);
        let name = crate::client_clock::client_name(label.as_str().unwrap_or_default());
        if resolved && facts["reason"] == "watch_removed" {
            copy.summary_zh = format!("{name} 已离线或下架，不再跟踪。");
            copy.summary_en = format!("{name} is offline or removed, so we stopped tracking it.");
        } else if resolved {
            copy.summary_zh = format!("{name} 又能打开了。");
            copy.summary_en = format!("{name} can be opened again.");
            recovery_summary(&mut copy, kind, facts);
        } else {
            let (zh, en) = alert_duration(facts["failedSecs"].as_u64().unwrap_or_default());
            if facts["reason"] == "tunnel" {
                copy.summary_zh = format!(
                    "{name} 有心跳，但隧道已经 {zh}没连上。它的控制台打不开，上面的 Share 可能也用不了。"
                );
                copy.summary_en = format!(
                    "{name} is sending heartbeats, but its tunnel has been down for {en}. Its console won't open, and its Shares may not work."
                );
            } else {
                copy.summary_zh = entry
                    .copy
                    .summary_zh
                    .replace("{name}", name)
                    .replace("{duration}", &zh);
                copy.summary_en = entry
                    .copy
                    .summary_en
                    .replace("{name}", name)
                    .replace("{duration}", &en);
            }
        }
        return copy;
    }
    if kind == crate::database_backup::offsite::KIND
        && let Some(entry) = entry
    {
        let (zh, en) = match facts["reason"].as_str() {
            Some("fingerprint_changed") => (
                "备份机指纹已变，已拒绝连接。",
                "The backup machine fingerprint changed. Connection refused.",
            ),
            Some("limit_too_small") => (
                "空间上限太小，放不下新备份和最近一份备份。",
                "The storage limit cannot fit both the latest backup and the new one.",
            ),
            Some("settings_unreadable") => (
                "无法读取异地备份设置，已停止上传。",
                "Offsite backup settings cannot be read. Uploads stopped.",
            ),
            Some("no_space") => ("备份机空间不够。", "The backup machine is low on space."),
            Some("foreign_directory") => (
                "备份目录不属于本站。",
                "The backup directory does not belong to this site.",
            ),
            Some("login") => ("备份机拒绝登录。", "The backup machine refused sign-in."),
            _ => (entry.copy.summary_zh, entry.copy.summary_en),
        };
        copy.summary_zh = zh.into();
        copy.summary_en = en.into();
    } else if kind == crate::database_backup::KIND
        && let Some(entry) = entry
    {
        let (zh, en) = if facts["beforeFailed"] == true {
            (
                "升级前的数据库备份失败。",
                "The database backup before the upgrade failed.",
            )
        } else {
            (entry.copy.summary_zh, entry.copy.summary_en)
        };
        let (why_zh, why_en) = match facts["reason"].as_str() {
            Some("no_space") => ("磁盘空间不足。", " Not enough disk space."),
            Some("write_failed") => ("无法写入备份。", " Could not write the backup."),
            Some("check_failed") => ("备份检查未通过。", " Backup verification failed."),
            Some(_) => ("原因未明。", " The cause is unknown."),
            None => ("", ""),
        };
        copy.summary_zh = format!("{zh}{why_zh}");
        copy.summary_en = format!("{en}{why_en}");
    } else if kind == "router_unexpected_exit" {
        exit_summary(&mut copy, facts);
    } else if kind == "router_task_stopped"
        && let Some(name) = facts["name"].as_str()
    {
        task_summary(&mut copy, name, resolved);
    } else if kind == HELD
        && let Some(entry) = entry
    {
        held_summary(&mut copy, facts, entry, evaluating);
    } else if kind == "llm_target_failing" {
        target_summary(&mut copy, facts, evaluating);
    } else if kind == "llm_error_rate" && facts["ruleVersion"] == 2 {
        copy.title_zh = "LLM 服务失败率偏高".into();
        copy.title_en = "Elevated LLM service failure rate".into();
        let w = &facts["service"];
        if let (Some(failed), Some(ok), Some(rate)) = (
            w["failed"].as_u64(),
            w["succeeded"].as_u64(),
            w["errorRate"].as_f64(),
        ) {
            let total = ok + failed;
            let percent = decimal(rate * 100.0);
            let when = if resolved { "恢复时的" } else { "最近" };
            let label = if resolved { "At recovery, " } else { "" };
            copy.summary_zh = format!(
                "{when} 5 分钟内，{total} 个可判定请求中有 {failed} 个服务失败（{percent}%）。"
            );
            copy.summary_en = format!(
                "{label}{failed} of {total} eligible requests failed in 5 minutes ({percent}%)."
            );
            if let Some(reasons) = w["reasons"].as_object() {
                for (key, n) in reasons {
                    let (zh, en) = match key.as_str() {
                        "timeout" => ("超时", "timeouts"),
                        "upstream_error" => ("上游错误", "upstream errors"),
                        "transport_error" => ("传输错误", "transport errors"),
                        "protocol_error" => ("协议错误", "protocol errors"),
                        "upstream_auth" => ("上游鉴权失败", "upstream authentication failures"),
                        "capacity" => ("服务容量不足", "capacity failures"),
                        "upstream_limit" => ("上游限流", "upstream rate limits"),
                        _ => ("服务错误", "service errors"),
                    };
                    if let Some(n) = n.as_u64() {
                        copy.summary_zh.push_str(&format!("{zh} {n} 次。"));
                        copy.summary_en.push_str(&format!(" {en}: {n}."));
                    }
                }
            }
            if !resolved {
                append_worst(&mut copy, &facts["worst"], failed);
            }
        }
    } else if kind == crate::database_watch::KIND {
        if let (Some(entry), Some(since)) = (entry, alert_since(facts)) {
            let data = serde_json::json!({"since":since});
            copy.summary_zh = notification_kinds::fill(entry.copy.summary_zh, &data);
            copy.summary_en = notification_kinds::fill(entry.copy.summary_en, &data);
        }
    } else if matches!(kind, crate::entry_health::KIND | PEER_KIND) {
        if let (Some(entry), Some(since)) = (entry, alert_since(facts)) {
            let (address_zh, address_en) = entry_address(kind, facts);
            let reason = facts["reason"].as_str().unwrap_or_default();
            let (zh, en, _, _) = notification_kinds::entry_reason(reason);
            let status = facts["httpStatus"]
                .as_u64()
                .filter(|s| reason == "http" && (100..=599).contains(s))
                .map(|s| format!(" (HTTP {s})"))
                .unwrap_or_default();
            let mut data = serde_json::json!({"address":address_zh, "since":since, "reason":format!("{zh}{status}")});
            copy.summary_zh = notification_kinds::fill(entry.copy.summary_zh, &data);
            data["address"] = address_en.into();
            data["reason"] = format!("{en}{status}").into();
            copy.summary_en = notification_kinds::fill(entry.copy.summary_en, &data);
        }
    } else if kind == "platform_email_failing" {
        if let (Some(entry), Some(since), Some(count)) =
            (entry, alert_since(facts), facts["count"].as_u64())
        {
            let (zh, en, _, _) = email_reason(facts);
            let mut data = serde_json::json!({"since":since, "count":count, "reason":zh});
            copy.summary_zh = notification_kinds::fill(entry.copy.summary_zh, &data);
            data["reason"] = en.into();
            copy.summary_en = notification_kinds::fill(entry.copy.summary_en, &data);
        }
    } else if kind == "token_model_unavailable"
        && let (Some(model), Some(count), Some(refused)) = (
            alert_name(&facts["models"][0]["model"]),
            facts["modelCount"].as_u64(),
            facts["refused"].as_u64(),
        )
    {
        let (zh, en) = if count > 1 {
            (
                format!("{model} 等 {count} 个模型"),
                format!("{count} models including {model}"),
            )
        } else {
            (format!("{model} "), model.to_owned())
        };
        if facts["models"][0]["reason"] == "not_listed" {
            let these = if count == 1 {
                "这个模型"
            } else {
                "这些模型"
            };
            copy.summary_zh =
                format!("最近 10 分钟，{zh}有 {refused} 次请求被拒。没有卖家上架{these}。");
            copy.summary_en = format!(
                "No seller has listed {en}. Buyers had {refused} requests refused in the last 10 minutes."
            );
        } else {
            copy.summary_zh = format!("最近 10 分钟，{zh}有 {refused} 次请求没有卖家可接。");
            copy.summary_en = format!(
                "In the last 10 minutes, no seller could take {refused} requests for {en}."
            );
        }
    } else if kind == "ssh_emfile" {
        (copy.summary_zh, copy.summary_en) = ssh_fd_summary(facts, resolved);
    } else if kind == "llm_error_rate" {
        let trigger = facts.get("trigger").unwrap_or(facts);
        if let (Some(rate), Some(rpm)) = (trigger["errorRate"].as_f64(), trigger["rpm"].as_f64()) {
            let rate = decimal(rate * 100.0);
            let rpm = decimal(rpm);
            copy.summary_zh =
                format!("触发时按原口径计算的请求错误率为 {rate}%，每分钟 {rpm} 个请求。");
            copy.summary_en = format!(
                "At triggering, the original request error rate was {rate}% at {rpm} requests/min."
            );
        }
    } else if let Some(entry) = entry {
        let facts = if resolved && is_market_alert(kind) {
            facts.get("trigger").unwrap_or(facts)
        } else {
            facts
        };
        let complete = |text: &str| {
            text.split('{')
                .skip(1)
                .filter_map(|part| part.split_once('}'))
                .all(|(key, _)| match &facts[key] {
                    serde_json::Value::String(s) => {
                        !s.trim().is_empty() && !(kind.starts_with("market_") && s.contains('@'))
                    }
                    v => v.is_number() || v.is_boolean(),
                })
        };
        if let Some(summary) = decision_summary(kind, facts) {
            (copy.summary_zh, copy.summary_en) = summary;
        } else if complete(entry.copy.summary_zh) && complete(entry.copy.summary_en) {
            copy.summary_zh = notification_kinds::fill(entry.copy.summary_zh, facts);
            copy.summary_en = notification_kinds::fill(entry.copy.summary_en, facts);
        }
        // The audit has its own count-aware fallback in incident_copy.
        if kind.starts_with("market_")
            && kind != "market_finance_audit_mismatch"
            && copy.summary_zh.is_empty()
        {
            (copy.summary_zh, copy.summary_en) = missing_summary(&copy, kind, facts);
        }
        let id = match kind {
            "market_share_daily_claim" => facts.get("claimId").unwrap_or(&facts["subscriptionId"]),
            "market_token_review_due" | "market_token_dispute" | "market_voucher_dispute" => {
                &facts["orderId"]
            }
            "market_client_compensation_dispute" | "market_client_compensation_dispute_overdue" => {
                &facts["terminationId"]
            }
            "market_client_cleanup_finalization_failed" => &facts["installationId"],
            _ => &serde_json::Value::Null,
        };
        if let Some(id) = alert_name(id) {
            copy.summary_zh.push_str(&format!("编号 {id}。"));
            copy.summary_en.push_str(&format!(" ID {id}."));
        }
    }
    if matches!(kind, "client_offline" | "client_recovered") {
        client_presence_copy(&mut copy, facts);
        if facts["presenceEvent"] == "stable" {
            return copy;
        }
    }
    // A marketplace dispute can quote arbitrary buyer text in `reason`.
    if state == "reminder"
        && let Some(secs) = facts["durationSecs"].as_u64()
    {
        reminder_summary(&mut copy, secs, facts["openCount"].as_u64());
    } else if resolved && kind == PEER_KIND && facts["reason"] == "watch_removed" {
        let (zh, en) = entry_address(kind, facts);
        copy.title_zh = "已停止检查另一台 Router".into();
        copy.title_en = "Router watch removed".into();
        copy.summary_zh = format!("已不再看着 {zh}。");
        copy.summary_en = format!("No longer watching {en}.");
    } else if !is_market_alert(kind) && facts["reason"] == "rule_replaced" {
        copy.summary_zh.push_str("原规则已停用。");
        copy.summary_en
            .push_str(" The previous alert rule was retired.");
    } else if resolved {
        recovery_summary(&mut copy, kind, facts);
    }
    if entry.is_some()
        && kind != "market_finance_audit_mismatch"
        && (copy.summary_zh.trim().is_empty() || copy.summary_en.trim().is_empty())
    {
        (copy.summary_zh, copy.summary_en) = missing_summary(&copy, kind, facts);
    }
    copy
}

/// Old operator notices stored only the rendered summary, without a Client label.
pub(crate) fn repair_legacy_client_alert(event_kind: &str, payload: &mut serde_json::Value) {
    if event_kind != "operator_alert_resolved"
        || payload["kind"] != "client_offline"
        || payload.get("durationSecs").is_some()
    {
        return;
    }
    let label = payload["summaryEn"]
        .as_str()
        .and_then(|s| {
            s.strip_prefix("Client ")?
                .strip_suffix(" is confirmed offline.")
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut facts = payload.clone();
    facts["clientLabel"] = label.into();
    let copy = alert_copy("client_offline", "", "resolved", &facts);
    payload["titleZh"] = copy.title_zh.into();
    payload["title"] = copy.title_en.into();
    payload["summaryZh"] = copy.summary_zh.into();
    payload["summaryEn"] = copy.summary_en.into();
}

fn ssh_fd_summary(facts: &serde_json::Value, resolved: bool) -> (String, String) {
    let (sample, window_zh, window_en) =
        if let Some(trigger) = facts.get("trigger").filter(|v| v.is_object()) {
            (trigger, "触发采样", "the triggering sample")
        } else if let Some(last) = facts.get("lastFailureSample").filter(|v| v.is_object()) {
            (last, "最后一次失败采样", "the last recorded failure sample")
        } else {
            (facts, "本次采样", "this sample")
        };
    let Some(count) = sample["newErrors"].as_u64() else {
        return if resolved {
            (
                "SSH 监听的文件描述符告警已恢复。".into(),
                "The SSH listener file descriptor alert cleared.".into(),
            )
        } else {
            (
                "SSH 监听因文件描述符不足而失败。".into(),
                "An SSH listener operation failed due to file descriptor exhaustion.".into(),
            )
        };
    };
    let mut zh = format!("{window_zh}中，SSH 监听因文件描述符不足失败 {count} 次。");
    let mut en = format!(
        "{count} SSH listener operations failed due to file descriptor exhaustion in {window_en}."
    );
    if let Ok(ops) =
        serde_json::from_value::<crate::fd::ListenerFdErrors>(sample["byOperation"].clone())
    {
        let mut zh_parts = Vec::new();
        let mut en_parts = Vec::new();
        for (errors, zh_label, en_label) in [
            (ops.ssh_accept, "SSH 主监听接入", "SSH listener accepts"),
            (
                ops.forward_accept,
                "转发监听接入",
                "forward listener accepts",
            ),
            (ops.forward_bind, "转发监听绑定", "forward listener binds"),
        ] {
            for (count, errno) in [(errors.emfile, "EMFILE"), (errors.enfile, "ENFILE")] {
                if count > 0 {
                    zh_parts.push(format!("{zh_label} {count} 次（{errno}）"));
                    en_parts.push(format!("{count} {en_label} ({errno})"));
                }
            }
        }
        if !zh_parts.is_empty() {
            zh.push_str(&format!("{}。", zh_parts.join("，")));
            en.push_str(&format!(" {}.", en_parts.join(", ")));
        }
    }
    if let Some(total) = sample["total"].as_u64() {
        zh.push_str(&format!("采样时该进程累计 {total} 次。"));
        en.push_str(&format!(" Process total at sampling: {total}."));
    }
    (zh, en)
}

impl ComposedNotice {
    /// Compose an operator alert / Owner signal from its registered kind.
    /// Unregistered kinds fall back to the raw title so a legacy incident
    /// still renders, just without translation.
    pub fn for_alert(
        kind: &str,
        raw_title: &str,
        state: &str,
        facts: &serde_json::Value,
        href: String,
        occurred_at: i64,
        region: String,
        domain: String,
    ) -> Self {
        let registered = notification_kinds::describe(kind);
        let level = registered
            .map(|entry| entry.level)
            .unwrap_or(NoticeLevel::Record);
        let AlertCopy {
            title_zh,
            title_en,
            summary_zh,
            summary_en,
            action_zh,
            action_en,
        } = incident_copy(kind, raw_title, state, facts);
        Self {
            level,
            kind: kind.to_string(),
            state: if (matches!(kind, PEER_KIND | CLIENT_ENTRY)
                && facts["reason"] == "watch_removed")
                || (kind == "llm_target_failing" && facts["reason"] == "no_requests")
                || (kind == HELD && state == "resolved" && facts["reason"] != "condition_cleared")
            {
                String::new()
            } else {
                state.to_string()
            },
            title_zh,
            title_en,
            summary_zh,
            summary_en,
            action_zh,
            action_en,
            facts: if (kind == "client_offline" && facts["presenceEvent"].is_string())
                || registered.map_or(kind, |e| e.kind).starts_with("market_")
                || matches!(
                    kind,
                    "llm_target_failing"
                        | HELD
                        | CLIENT_ENTRY
                        | "token_model_unavailable"
                        | "platform_email_failing"
                        | crate::entry_health::KIND
                        | PEER_KIND
                        | crate::database_watch::KIND
                        | crate::database_backup::KIND
                        | crate::database_backup::offsite::KIND
                        | "router_unexpected_exit"
                        | "router_task_stopped"
                ) {
                Vec::new()
            } else if kind == "llm_error_rate" && facts["ruleVersion"] == 2 {
                let service = &facts["service"];
                let mut rows = Vec::new();
                if let Some(rpm) = facts["rpm"].as_f64() {
                    rows.push(("每分钟到达请求".into(), decimal(rpm)));
                }
                for (key, label) in [
                    ("cancelled", "下游取消"),
                    ("rejected", "请求拒绝"),
                    ("pending", "处理中"),
                    ("unknown", "原因未知"),
                ] {
                    if let Some(n) = service[key].as_u64().filter(|n| *n > 0) {
                        rows.push((label.into(), n.to_string()));
                    }
                }
                rows
            } else {
                display_facts(facts)
            },
            href,
            occurred_at,
            region,
            domain,
        }
    }

    fn level_icon(&self) -> &'static str {
        match self.level {
            NoticeLevel::Action => "🔴",
            NoticeLevel::Attention => "🟠",
            NoticeLevel::Record => "ℹ️",
        }
    }

    fn title_state(&self) -> &str {
        if self.state == "resolved"
            && matches!(
                self.kind.as_str(),
                "client_offline" | "client_recovered" | "client_removed"
            )
        {
            return "";
        }
        &self.state
    }

    fn mobile_title(&self) -> String {
        let state = match self.title_state() {
            "resolved" => "（已恢复）",
            "escalated" => "（已升级）",
            "reminder" => "（仍未解决）",
            _ => "",
        };
        format!("{} {}{}", self.level_icon(), self.title_zh, state)
    }

    /// Bark list title: icon + concrete subject, never a generic "alert push".
    pub fn bark_title(&self) -> String {
        format!("{} · {BRAND}", self.mobile_title())
    }

    /// Compact plain text for Bark. Kept short: lock-screen real estate.
    pub fn bark_body(&self) -> String {
        let mut lines = vec![self.summary_zh.clone()];
        if let Some(action) = &self.action_zh {
            lines.push(format!("建议：{action}"));
        }
        for (key, value) in self.facts.iter().take(3) {
            lines.push(format!("{key}: {value}"));
        }
        lines.push(self.frame_line());
        lines.join("\n")
    }

    /// Plain-text payload for operator alert deliveries.
    pub fn bark_body_with_header(&self) -> String {
        self.plain_body_with_title(self.mobile_title())
    }

    fn plain_body_with_title(&self, title: String) -> String {
        let mut lines = vec![title];
        if !self.title_en.is_empty() && self.title_en != self.title_zh {
            lines.push(self.title_en.clone());
        }
        if !self.summary_zh.is_empty() {
            lines.push(self.summary_zh.clone());
        }
        if let Some(action) = &self.action_zh {
            lines.push(format!("建议：{action}"));
        }
        if matches!(
            self.kind.as_str(),
            crate::database_watch::KIND | "client_offline"
        ) {
            lines.push(self.summary_en.clone());
            lines.extend(self.action_en.iter().cloned());
        }
        for (key, value) in &self.facts {
            lines.push(format!("{key}: {value}"));
        }
        if !self.href.is_empty() {
            lines.push(self.href.clone());
        }
        lines.push(self.frame_line());
        lines.join("\n")
    }

    fn telegram_title_suffix(&self) -> &'static str {
        match self.title_state() {
            "resolved" => " · 已恢复",
            "escalated" => " · 已升级",
            "reminder" => " · 仍未解决",
            _ => "",
        }
    }

    pub fn telegram_plain(&self) -> String {
        if self.state != "reminder" {
            return self.bark_body_with_header();
        }
        self.plain_body_with_title(format!(
            "{} {}{}",
            self.level_icon(),
            self.title_zh,
            self.telegram_title_suffix()
        ))
    }

    /// Telegram MarkdownV2 body. All dynamic content is escaped.
    pub fn telegram_markdown(&self) -> String {
        let mut out = format!(
            "{} *{}*{}\n",
            self.level_icon(),
            escape_markdown(&self.title_zh),
            escape_markdown(self.telegram_title_suffix()),
        );
        if !self.summary_zh.is_empty() {
            out.push_str(&escape_markdown(&self.summary_zh));
            out.push('\n');
        }
        for (key, value) in &self.facts {
            out.push_str(&format!(
                "▸ {}: `{}`\n",
                escape_markdown(key),
                escape_markdown(value)
            ));
        }
        if let Some(action) = &self.action_zh {
            out.push_str(&format!("💡 {}\n", escape_markdown(action)));
        }
        out.push_str(&escape_markdown(&self.frame_line()));
        if !self.href.is_empty() {
            out.push_str(&format!(
                "\n[查看详情]({})",
                escape_markdown_url(&self.href)
            ));
        }
        out
    }

    /// HTML email body, dropped into the shared email card layout.
    pub fn email_body_html(&self) -> String {
        let level_color = match self.level {
            NoticeLevel::Action => "#dc2626",
            NoticeLevel::Attention => "#d97706",
            NoticeLevel::Record => "#2563eb",
        };
        let level_label = match self.level {
            NoticeLevel::Action => "需要处理",
            NoticeLevel::Attention => "值得关注",
            NoticeLevel::Record => "记录",
        };
        let state = match self.state.as_str() {
            "resolved" => " · 已恢复",
            "escalated" => " · 已升级",
            _ => "",
        };
        let facts = self
            .facts
            .iter()
            .map(|(key, value)| {
                format!(
                    "<tr><th align=\"left\" valign=\"top\" style=\"padding:8px 16px 8px 0;color:#475569;font-size:13px;font-weight:400\">{}</th><td align=\"right\" style=\"padding:8px 0;color:#0f172a;font-size:14px;word-break:break-all\">{}</td></tr>",
                    escape_html(key),
                    escape_html(value)
                )
            })
            .collect::<String>();
        let action_html = self
            .action_zh
            .as_ref()
            .map(|action| {
                format!(
                    "<p style=\"margin:16px 0 0;padding:10px 14px;border-left:3px solid #0052FF;background:#f8fafc;color:#334155;font-size:13px;line-height:1.6\">建议：{}</p>",
                    escape_html(action)
                )
            })
            .unwrap_or_default();
        let link_html = if self.href.is_empty() {
            String::new()
        } else {
            format!(
                "<a href=\"{}\" style=\"display:inline-block;margin-top:24px;padding:12px 20px;border-radius:8px;background:#2563eb;color:#ffffff;text-decoration:none;font-size:14px;font-weight:600;white-space:nowrap\">查看详情</a>",
                escape_html(&self.href)
            )
        };
        format!(
            "<p style=\"margin:0 0 4px;font-size:12px;font-weight:600;letter-spacing:.06em;color:{level_color}\">{level_label}{}</p>\
             <p style=\"margin:0 0 24px;color:#475569;font-size:15px;line-height:1.6\">{}</p>\
             <table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\">{facts}</table>\
             {action_html}{link_html}",
            escape_html(state),
            escape_html(&self.summary_zh),
        )
    }

    pub fn email_subject(&self) -> String {
        let state = match self.title_state() {
            "resolved" => "（已恢复）",
            _ => "",
        };
        format!("TokenSwitch: {}{state}", self.title_zh)
    }

    pub fn email_footer(&self) -> String {
        format!(
            "{} · {} · {}",
            BRAND,
            if self.region.is_empty() {
                "default region"
            } else {
                self.region.as_str()
            },
            self.domain
        )
    }

    /// Plain-text fallback for email clients without HTML.
    pub fn email_text(&self) -> String {
        let mut lines = vec![
            BRAND.to_string(),
            String::new(),
            self.title_zh.clone(),
            self.summary_zh.clone(),
        ];
        for (key, value) in &self.facts {
            lines.push(format!("{key}: {value}"));
        }
        if let Some(action) = &self.action_zh {
            lines.push(format!("建议：{action}"));
        }
        if !self.href.is_empty() {
            lines.push(format!("查看详情: {}", self.href));
        }
        lines.push(String::new());
        lines.push(self.email_footer());
        lines.join("\n")
    }

    fn frame_line(&self) -> String {
        let when = chrono::DateTime::from_timestamp(self.occurred_at, 0)
            .map(|value| {
                value
                    .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
                    .format("%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| self.occurred_at.to_string());
        let region = if self.region.is_empty() {
            "default"
        } else {
            self.region.as_str()
        };
        format!("{BRAND} · {region} · {when} (UTC+8)")
    }
}

/// Pick the operator-meaningful facts for display. Internal bookkeeping keys
/// (ids, cursors, event keys) never reach a phone screen.
fn display_facts(facts: &serde_json::Value) -> Vec<(String, String)> {
    const SKIP: &[&str] = &[
        "clientEventId",
        "notificationEventKey",
        "reviewCaseId",
        "summary",
        "durationSecs",
        "openCount",
    ];
    let Some(object) = facts.as_object() else {
        return Vec::new();
    };
    object
        .iter()
        .filter(|(key, _)| !SKIP.contains(&key.as_str()))
        .filter(|(_, value)| value.is_string() || value.is_number() || value.is_boolean())
        .take(6)
        .map(|(key, value)| {
            let rendered = notification_kinds::fill("{v}", &serde_json::json!({ "v": value }));
            (fact_label(key), rendered)
        })
        .collect()
}

fn fact_label(key: &str) -> String {
    match key {
        "errorRate" => "错误率".into(),
        "rpm" => "每分钟请求".into(),
        "rateLimitPerMinute" => "每分钟限流".into(),
        "fdUsagePercent" => "FD 使用率".into(),
        "cpuPercent" => "CPU 使用率".into(),
        "memoryUsagePercent" => "内存使用率".into(),
        "diskUsagePercent" => "磁盘使用率".into(),
        "newErrors" => "新增错误".into(),
        "newTimeouts" => "新增超时".into(),
        "newStalls" => "新增停滞".into(),
        "newReleases" => "新增释放".into(),
        "newRejections" => "新增拒绝".into(),
        "total" => "累计".into(),
        "activeBridges" => "活跃桥接".into(),
        "pendingChannelOpens" => "待开通道".into(),
        "activeRequests" => "活跃请求".into(),
        "mismatches" => "不一致数".into(),
        "clockOffsetMs" => "时钟偏移(ms)".into(),
        "offsetSeconds" => "偏移(秒)".into(),
        "direction" => "方向".into(),
        "validSources" => "可用时间源".into(),
        "totalSources" => "时间源总数".into(),
        "clientLabel" => "Client".into(),
        other => other.to_string(),
    }
}

#[allow(dead_code)]
pub fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Telegram MarkdownV2 escaping: every reserved byte outside an ASCII letter
/// or digit must be backslash-escaped.
#[allow(dead_code)]
pub fn escape_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        if matches!(
            ch,
            '_' | '*'
                | '['
                | ']'
                | '('
                | ')'
                | '~'
                | '`'
                | '>'
                | '#'
                | '+'
                | '-'
                | '='
                | '|'
                | '{'
                | '}'
                | '.'
                | '!'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_markdown_url(value: &str) -> String {
    value.replace('\\', "\\\\").replace(')', "\\)")
}

#[cfg(test)]
pub(crate) fn check_owner_signal(
    c: &crate::db::Connection,
    kind: &str,
    id: &str,
    amount: &str,
    zh: &str,
    en: &str,
) -> AlertCopy {
    let raw: String = c
        .query_row(
            "SELECT details_json FROM operator_alert_signal_outbox
         WHERE kind=?1 AND entity_id=?2 AND transition='firing' ORDER BY rowid DESC LIMIT 1",
            crate::db::params![kind, id],
            |row| row.get(0),
        )
        .unwrap();
    let facts = serde_json::from_str(&raw).unwrap();
    let copy = alert_copy(kind, "", "firing", &facts);
    let notice = ComposedNotice::for_alert(
        kind,
        "",
        "firing",
        &facts,
        String::new(),
        0,
        String::new(),
        String::new(),
    );
    assert_eq!(notice.summary_zh, copy.summary_zh);
    assert_eq!(notice.summary_en, copy.summary_en);
    for (text, phrase, label) in [(&copy.summary_zh, zh, "编号"), (&copy.summary_en, en, "ID")] {
        assert!(text.contains(phrase) && text.contains(amount), "{text}");
        assert!(text.contains(&format!("{label} {id}")), "{text}");
        assert_eq!(text.matches(id).count(), 1);
    }
    for text in [
        raw,
        copy.summary_zh.clone(),
        copy.summary_en.clone(),
        notice.telegram_plain(),
        notice.bark_body_with_header(),
        notice.telegram_markdown(),
    ] {
        for private in [
            "private-claim",
            "private-reply",
            "private-receipt",
            "@",
            "Verifiable outage evidence",
        ] {
            assert!(!text.contains(private), "{text}");
        }
    }
    assert!(notice.facts.is_empty());
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn notice() -> ComposedNotice {
        ComposedNotice::for_alert(
            "llm_error_rate",
            "LLM request error rate",
            "firing",
            &json!({"errorRate": 0.32, "rpm": 18.0}),
            "https://router.example.com/metrics/?tab=alerts".into(),
            1_762_204_260,
            "japan".into(),
            "router.example.com".into(),
        )
    }

    fn run_notice(kind: &str, state: &str, facts: serde_json::Value) -> ComposedNotice {
        ComposedNotice::for_alert(
            kind,
            "",
            state,
            &facts,
            String::new(),
            100,
            String::new(),
            String::new(),
        )
    }

    #[test]
    fn every_registered_kind_handles_missing_and_empty_fields_in_both_languages() {
        for entry in notification_kinds::KINDS {
            for state in ["firing", "escalated", "reminder", "resolved"] {
                for facts in [json!({}), json!({"summary":"  ","orderId":"A","reason":""})] {
                    let copy = alert_copy(entry.kind, "", state, &facts);
                    let notice = run_notice(entry.kind, state, facts);
                    for text in [
                        copy.summary_zh,
                        copy.summary_en,
                        notice.summary_zh,
                        notice.summary_en,
                    ] {
                        assert!(
                            !text.trim().is_empty()
                                && !text.contains(['{', '}'])
                                && !text.contains("：。"),
                            "{} {state}: {text}",
                            entry.kind
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn legacy_decisions_use_specific_sentences_and_one_public_reference() {
        for (kind, key, zh, en) in [
            (
                "market_share_daily_claim",
                "subscriptionId",
                "每日额度申诉",
                "daily quota claim",
            ),
            ("market_token_dispute", "orderId", "订单申诉", "order claim"),
            (
                "market_token_review_due",
                "orderId",
                "风控记录",
                "risk queue",
            ),
            (
                "market_voucher_dispute",
                "orderId",
                "核对付款",
                "payment check",
            ),
            (
                "market_client_compensation_dispute",
                "terminationId",
                "退租补偿",
                "compensation claim",
            ),
            (
                "market_client_compensation_dispute_overdue",
                "terminationId",
                "已过裁决期限",
                "past its decision deadline",
            ),
        ] {
            let old = json!({(key):"REF_1","reason":"private-claim","reply":"private-reply","buyer":"buyer@example.test"});
            let copy = alert_copy(kind, "", "firing", &old);
            assert!(copy.summary_zh.contains(zh) && copy.summary_zh.ends_with("编号 REF_1。"));
            assert!(copy.summary_en.contains(en) && copy.summary_en.ends_with("ID REF_1."));
            for text in [copy.summary_zh, copy.summary_en] {
                assert_eq!(text.matches("REF_1").count(), 1);
                assert!(!text.contains("private") && !text.contains('@'));
            }
        }
        let stale = alert_copy(
            "market_topup_review_stale",
            "",
            "firing",
            &json!({"count":4}),
        );
        assert_eq!(stale.summary_zh, "有 4 笔充值等待人工核对。");
        assert_eq!(stale.summary_en, "4 top-ups need manual review.");
        let failed = alert_copy(
            "market_topup_reconcile_failing",
            "",
            "firing",
            &json!({"failures":3}),
        );
        assert!(failed.summary_zh.contains("3 次") && failed.summary_en.contains("3 times"));
        let with_summary = alert_copy(
            "market_topup_review_stale",
            "",
            "firing",
            &json!({"summary":"Already described","count":7}),
        );
        assert_eq!(with_summary.summary_zh, "Already described");
        assert_eq!(with_summary.summary_en, "Already described");
    }

    #[test]
    fn claims_escape_markdown_and_recover_from_only_the_safe_trigger_fields() {
        for kind in ["market_share_daily_claim", "market_token_dispute"] {
            let facts = json!({"claimId":"case_1","orderId":"case_1","shareId":"secret",
                "share":"a_b.c-(d)","day":20814,"model":"a_b.c-(d)","amountUnits":"777600",
                "problem":"new_private_code","response":"manual","reason":"private-claim",
                "reply":"private-reply","email":"secret@example.test","seller":"secret-seller","action":"secret"});
            let notice = run_notice(kind, "firing", facts.clone());
            assert!(notice.telegram_markdown().contains(r"a\_b\.c\-\(d\)"));
            assert!(
                notice.summary_zh.contains("其他问题") && notice.summary_en.contains("Other issue")
            );
            assert!(notice.summary_zh.contains("$0.09") && notice.summary_en.contains("$0.09"));
            let resolved = run_notice(
                kind,
                "resolved",
                json!({"trigger":facts,"durationSecs":600,"reason":"private"}),
            );
            assert_eq!(
                resolved.summary_zh,
                format!("原告警：{}已处理，告警持续 10 分钟。", notice.summary_zh)
            );
            assert_eq!(
                resolved.summary_en,
                format!(
                    "Original alert: {} Handled. The alert lasted 10 minutes.",
                    notice.summary_en
                )
            );
            for n in [&notice, &resolved] {
                for text in [
                    n.telegram_markdown(),
                    n.telegram_plain(),
                    n.bark_body(),
                    n.bark_body_with_header(),
                    n.summary_en.clone(),
                ] {
                    for key in [
                        "orderId", "shareId", "claimId", "action", "private", "secret", "@", "。 ",
                    ] {
                        assert!(!text.contains(key), "{text}");
                    }
                }
            }
        }
        for (kind, facts) in [
            (
                "market_topup_payment_reported",
                json!({"buyer":"secret@example.test","amount":"$1.00","channel":"PerPay"}),
            ),
            (
                "market_token_source_review_requested",
                json!({"summary":"secret@example.test asks for review"}),
            ),
        ] {
            let n = run_notice(kind, "firing", facts);
            assert!(!n.telegram_plain().contains("secret") && !n.bark_body().contains("secret"));
        }
    }

    #[test]
    fn voucher_amounts_use_the_order_total_and_bad_supplementary_data_is_optional() {
        let mut facts = json!({"orderId":"v1","faceMinor":1000,"currency":"CNY","payMinor":7200,"quantity":2,"action":"disputed"});
        let copy = alert_copy("market_voucher_dispute", "", "firing", &facts);
        assert_eq!(
            copy.summary_zh,
            "一笔 2 × $10 卡密订单（应付 ¥72.00）需要核对。付款有争议。编号 v1。"
        );
        assert_eq!(
            copy.summary_en,
            "Check a 2 × $10 voucher order (¥72.00 due). The payment is disputed. ID v1."
        );
        facts["payMinor"] = i64::MAX.into();
        assert_eq!(
            alert_copy("market_voucher_dispute", "", "firing", &facts).summary_zh,
            "有一笔卡密订单需要核对付款。编号 v1。"
        );
        let day = json!({"day":i64::MAX,"share":"name","claimId":"c","amountUnits":1,"problem":"slow","response":"manual"});
        assert_eq!(
            alert_copy("market_share_daily_claim", "", "firing", &day).summary_zh,
            "有一笔每日额度申诉等你裁决。编号 c。"
        );
    }

    #[test]
    fn incident_advice_matches_both_channels_and_is_absent_after_resolution() {
        let facts = json!({"since": 1767225600, "count": 7, "reason": "credentials", "name": crate::run_health::METRICS});
        for entry in notification_kinds::KINDS {
            let kind = entry.kind;
            let notice = run_notice(kind, "firing", facts.clone());
            for state in ["firing", "acknowledged", "silenced"] {
                let copy = incident_copy(kind, "", state, &facts);
                assert_eq!(copy.action_zh, notice.action_zh, "{kind}");
                assert_eq!(copy.action_en, notice.action_en, "{kind}");
                if let Some(action) = copy.action_zh {
                    assert!(notice.telegram_plain().contains(&action));
                    assert!(notice.bark_body_with_header().contains(&action));
                }
            }
            let closed = incident_copy(kind, "", "resolved", &facts);
            assert!(
                closed.action_zh.is_none() && closed.action_en.is_none(),
                "{kind}"
            );
        }
    }

    #[test]
    fn audit_incidents_always_explain_mismatches_without_internal_codes() {
        for (facts, zh, en) in [
            (
                json!({"findings": 5, "openCases": 3, "heldAccounts": 1, "recovered": 2,
                    "summary": "Open mismatches: 3 · accounts on hold: 1"}),
                "3 条未处理，1 个账户被冻结。本次抽查有 2 条已对上。",
                "Open mismatches: 3 · accounts on hold: 1. 2 matched on the latest check.",
            ),
            (
                json!({"findings": 1}),
                "发现 1 处不一致。",
                "Found 1 mismatch.",
            ),
            (
                json!({"findings": 2}),
                "发现 2 处不一致。",
                "Found 2 mismatches.",
            ),
            (json!({}), "发现不一致。", "The audit found a mismatch."),
        ] {
            let copy = incident_copy(
                "market_finance_audit_mismatch",
                "finance_control 1",
                "firing",
                &facts,
            );
            assert_eq!(copy.summary_zh, zh);
            assert_eq!(copy.summary_en, en);
        }
    }

    #[test]
    fn unexpected_exit_copy_distinguishes_downtime_reboots_and_recovery() {
        let kind = "router_unexpected_exit";
        let first = run_notice(kind, "firing", json!({"count":1,"downtimeSecs":7}));
        assert_eq!(first.title_zh, "Router 异常退出后重新启动");
        assert_eq!(first.title_en, "Router restarted after an unexpected exit");
        assert_eq!(
            first.summary_zh,
            "Router 上次没有正常停止，停了约 7 秒后重新启动。"
        );
        assert!(first.summary_en.contains("about 7 seconds"));
        let zh = first.action_zh.unwrap();
        let en = first.action_en.unwrap();
        assert!(zh.contains("回滚") && zh.contains("标准错误") && zh.contains("journalctl -u"));
        assert!(
            en.contains("roll back")
                && en.contains("standard error")
                && en.contains("journalctl -u")
        );
        assert!(first.facts.is_empty());
        let third = run_notice(kind, "escalated", json!({"count":3}));
        assert_eq!(
            third.summary_zh,
            "Router 上次没有正常停止，现已重新启动。30 分钟内第 3 次异常退出。"
        );
        assert!(third.summary_en.contains("3 times in 30 minutes"));
        assert!(!third.summary_en.contains("seconds"));
        let reboot = run_notice(
            kind,
            "firing",
            json!({"hostRebooted":true,"downtimeSecs":120}),
        );
        assert_eq!(reboot.summary_zh, "服务器重启过，Router 停了约 2 分钟。");
        assert_eq!(
            reboot.summary_en,
            "The server rebooted. Router was down for about 2 minutes."
        );
        let resolved = run_notice(kind, "resolved", json!({"durationSecs":630}));
        assert_eq!(resolved.summary_zh, "Router 已稳定运行 10 分钟。");
        assert!(resolved.summary_en.contains("for 10 minutes"));
        assert!(resolved.action_zh.is_none() && resolved.action_en.is_none());
    }

    #[test]
    fn task_copy_names_the_task_and_separates_manual_and_automatic_restarts() {
        let kind = "router_task_stopped";
        let facts = |name: &str| json!({"name":name,"reason":"panic","stoppedAt":1,"error":"private /path"});
        let manual = run_notice(kind, "firing", facts("Market payments"));
        assert_eq!(manual.title_zh, "后台任务已停止");
        assert_eq!(manual.title_en, "Background task stopped");
        assert_eq!(
            manual.summary_zh,
            "充值对账已停止，需要重启 Router 才能恢复。"
        );
        assert_eq!(
            manual.summary_en,
            "Top-up reconciliation stopped. Restart Router to resume it."
        );
        assert_eq!(
            task_names("Market finance audit"),
            ("账目核对", "Finance audit")
        );
        assert!(manual.facts.is_empty());
        assert!(!format!("{manual:?}").contains("private"));
        assert!(manual.action_zh.unwrap().contains("运维 → 服务与版本"));
        assert!(
            manual
                .action_en
                .unwrap()
                .contains("Operations → Service & Version")
        );
        let auto = run_notice(kind, "firing", facts("operator alerting"));
        assert_eq!(auto.summary_zh, "告警服务中断过，已自动重新启动。");
        assert_eq!(
            auto.summary_en,
            "Alert service stopped and was restarted automatically."
        );
        assert!(auto.action_en.is_none() && auto.action_zh.is_none());
        let unknown = run_notice(kind, "firing", facts("custom"));
        assert!(unknown.summary_zh.starts_with("custom已停止"));
        let mut done = facts("Market payments");
        done["durationSecs"] = 660.into();
        let done = run_notice(kind, "resolved", done);
        assert_eq!(done.summary_zh, "充值对账已恢复。");
        assert_eq!(done.summary_en, "Top-up reconciliation is running again.");
        assert!(done.action_en.is_none() && done.action_zh.is_none());
    }

    #[test]
    fn database_diagnosis_follows_the_advice_and_never_leaks_into_recovery() {
        let kind = crate::database_watch::KIND;
        let base = json!({"since": 1767225600});
        let plain = alert_copy(kind, "", "firing", &base);
        assert!(!plain.summary_zh.contains("发给开发者"));
        assert!(!plain.summary_en.contains("Tell the developer"));
        for (state, zh, en) in [
            (
                "holding",
                "发给开发者：src/share_daily/routes.rs:614 占着主数据库，已 31 秒。",
                "has held the main database for 31 seconds.",
            ),
            (
                "waiting",
                "发给开发者：没有代码占着主数据库，排在最前面的是 src/share_daily/routes.rs:614，已等 31 秒。",
                "is first in line and has waited 31 seconds.",
            ),
        ] {
            let mut facts = base.clone();
            facts["blocker"] =
                json!({"location":"src/share_daily/routes.rs:614", "state":state, "secs":31});
            let copy = alert_copy(kind, "", "firing", &facts);
            assert_eq!(copy.summary_zh, format!("{}{zh}", plain.summary_zh));
            assert!(
                copy.summary_en
                    .starts_with(&format!("{} Tell the developer", plain.summary_en))
            );
            assert!(copy.summary_en.ends_with(en));
            let notice = run_notice(kind, "firing", facts.clone());
            for text in [notice.telegram_plain(), notice.bark_body_with_header()] {
                assert!(text.contains(zh) && text.contains(en));
            }
            let done = run_notice(kind, "resolved", facts.clone());
            for text in [done.telegram_plain(), done.bark_body_with_header()] {
                assert!(!text.contains("src/"));
            }
            for location in [
                "",
                "other.rs:9",
                "/src/x.rs:4",
                "src/../x.rs:1",
                "src/a.rs:x",
                "src/x.rs:1\nextra",
                "src/foo.txt:7",
            ] {
                facts["blocker"]["location"] = location.into();
                let rejected = alert_copy(kind, "", "firing", &facts);
                assert_eq!(rejected.summary_zh, plain.summary_zh);
                assert_eq!(rejected.summary_en, plain.summary_en);
            }
        }
    }

    #[test]
    fn database_notices_give_instructions_without_exposing_diagnostics() {
        let kind = crate::database_watch::KIND;
        let facts = json!({"since":1767225600, "error":"internal_error", "sql":"private_query"});
        let notice = run_notice(kind, "firing", facts.clone());
        assert_eq!(notice.level, NoticeLevel::Action);
        assert!(notice.facts.is_empty());
        let copy = alert_copy(kind, "", "firing", &facts);
        assert!(copy.summary_zh.contains("先看服务器负载"));
        assert!(copy.summary_en.contains("Check server load"));
        for text in [notice.telegram_plain(), notice.bark_body_with_header()] {
            for phrase in [
                "2026-01-01 00:00 UTC",
                "登录、下单",
                "负载很高就等它降下来",
                "重启 Router",
                "一两分钟",
                "Sign-in, orders",
                "wait for it to drop",
                "restart Router",
                "minute or two",
            ] {
                assert!(text.contains(phrase), "{phrase}");
            }
            for raw in [kind, "internal_error", "private_query", "1767225600"] {
                assert!(!text.contains(raw));
            }
        }
        let done = run_notice(
            kind,
            "resolved",
            json!({"outageSecs":1064,"durationSecs":990}),
        );
        assert_eq!(done.summary_zh, "主数据库已恢复响应。卡了 17 分钟。");
        assert!(done.summary_en.contains("The outage lasted 17 minutes."));
        assert!(done.action_zh.is_none() && done.action_en.is_none());
    }

    #[test]
    fn client_entry_notices_are_bilingual_private_and_distinguish_removal() {
        let kind = crate::client_clock::KIND;
        let mut facts = json!({"name":"henlagoon","failedSecs":720,"reason":"tunnel",
            "ip":"192.0.2.5","email":"test@example.org","error":"RAW_CLIENT_RESPONSE"});
        let tunnel = run_notice(kind, "firing", facts.clone());
        assert_eq!(tunnel.level, NoticeLevel::Attention);
        assert_eq!(tunnel.title_zh, "Client 在线，但打不开");
        assert_eq!(tunnel.title_en, "Client online but unreachable");
        assert_eq!(
            tunnel.summary_zh,
            "henlagoon 有心跳，但隧道已经 12 分钟没连上。它的控制台打不开，上面的 Share 可能也用不了。"
        );
        assert!(
            tunnel
                .summary_en
                .contains("its tunnel has been down for 12 minutes.")
        );
        assert_eq!(
            tunnel.action_zh.as_deref(),
            Some("重启那台机器上的 tokenswitch-client。还不行，就看它的日志。")
        );
        assert!(
            tunnel
                .action_en
                .unwrap()
                .contains("Restart tokenswitch-client")
        );
        assert!(tunnel.facts.is_empty());
        facts["reason"] = json!("entry");
        let normal = run_notice(kind, "firing", facts.clone());
        assert!(
            normal
                .summary_zh
                .contains("Router 已经 12 分钟打不开它的控制台")
        );
        assert!(
            normal
                .summary_en
                .contains("open its console for 12 minutes")
        );
        for private in ["192.0.2.5", "test@example.org", "RAW_CLIENT_RESPONSE"] {
            assert!(!normal.telegram_plain().contains(private));
            facts["name"] = json!(private);
            assert!(
                !run_notice(kind, "firing", facts.clone())
                    .summary_en
                    .contains(private)
            );
        }
        let fast = run_notice(kind, "resolved", json!({"name":"alpha","durationSecs":20}));
        assert_eq!(fast.summary_zh, "alpha 又能打开了。告警持续不到 1 分钟。");
        let ok = run_notice(
            kind,
            "resolved",
            json!({"name":"alpha","durationSecs":3660}),
        );
        assert_eq!(ok.summary_zh, "alpha 又能打开了。告警持续 1 小时 1 分钟。");
        assert_eq!(
            ok.summary_en,
            "alpha can be opened again. The alert lasted 1 h 1 min."
        );
        assert!(ok.action_zh.is_none() && ok.action_en.is_none());
        let stopped = run_notice(
            kind,
            "resolved",
            json!({"name":"alpha","reason":"watch_removed"}),
        );
        assert_eq!(stopped.summary_zh, "alpha 已离线或下架，不再跟踪。");
        assert_eq!(
            stopped.summary_en,
            "alpha is offline or removed, so we stopped tracking it."
        );
        assert!(!stopped.telegram_plain().contains("已恢复"));
        assert!(!stopped.bark_title().contains("已恢复"));
    }

    #[test]
    fn peer_alerts_include_safe_bilingual_facts_and_only_give_advice_while_open() {
        let address = "https://b.example:8443";
        let facts = json!({"address":address,"since":1767225600,"reason":"wrong_server",
            "error":"raw_network_failure","body":"private_reply"});
        let notice = run_notice(PEER_KIND, "firing", facts.clone());
        assert_eq!(notice.title_zh, "另一台 Router 打不开");
        assert_eq!(notice.level, NoticeLevel::Action);
        assert!(notice.facts.is_empty());
        let copy = alert_copy(PEER_KIND, "", "firing", &facts);
        assert!(copy.summary_zh.contains("先登录那台服务器"));
        assert!(copy.summary_en.contains("Sign in to that server"));
        for text in [copy.summary_zh, copy.summary_en] {
            assert!(text.contains(address) && text.contains("2026-01-01 00:00 UTC"));
            for private in [
                PEER_KIND,
                "wrong_server",
                "raw_network_failure",
                "private_reply",
            ] {
                assert!(!text.contains(private));
            }
        }
        let done = run_notice(
            PEER_KIND,
            "resolved",
            json!({"trigger":facts, "outageSecs":1020, "durationSecs":840}),
        );
        assert_eq!(done.summary_zh, format!("{address} 已恢复。停了 17 分钟。"));
        assert_eq!(
            done.summary_en,
            format!("{address} is reachable again. The outage lasted 17 minutes.")
        );
        assert!(done.action_zh.is_none() && done.action_en.is_none());
        let removed = run_notice(
            PEER_KIND,
            "resolved",
            json!({"address":address, "reason":"watch_removed"}),
        );
        assert!(!removed.telegram_plain().contains("已恢复"));
        assert!(!removed.bark_title().contains("已恢复"));
    }

    #[test]
    fn entry_notices_name_the_address_and_give_safe_advice_in_both_languages() {
        let kind = crate::entry_health::KIND;
        for (reason, zh, en) in [
            ("dns", "域名是否到期", "domain expiry"),
            ("tls", "续期证书", "Renew the certificate"),
            ("connect", "443 端口", "port 443"),
            ("timeout", "443 端口", "port 443"),
            ("http", "回源设置", "origin settings"),
            ("wrong_server", "旧服务器", "old server"),
            ("router_busy", "服务器负载", "server load"),
        ] {
            let facts = json!({"entry":"api","address":"api.example:8443","since":1767225600,
                "reason":reason,"httpStatus":502,"error":"raw_network_failure","nonce":"private_value"});
            let notice = run_notice(kind, "firing", facts.clone());
            assert_eq!(notice.level, NoticeLevel::Action);
            assert!(notice.facts.is_empty());
            assert!(notice.action_zh.unwrap().contains(zh));
            assert!(notice.action_en.unwrap().contains(en));
            let copy = alert_copy(kind, "", "firing", &facts);
            assert!(copy.summary_zh.contains(zh));
            assert!(copy.summary_en.contains(en));
            for text in [copy.summary_zh, copy.summary_en] {
                assert!(text.contains("API api.example:8443"));
                assert!(text.contains("2026-01-01 00:00 UTC"));
                assert_eq!(text.contains("HTTP 502"), reason == "http");
                for private in [
                    kind,
                    "raw_network_failure",
                    "private_value",
                    "wrong_server",
                    "router_busy",
                    "httpStatus",
                ] {
                    assert!(!text.contains(private));
                }
            }
        }
        let resolved = run_notice(
            kind,
            "resolved",
            json!({
                "outageSecs":180, "durationSecs":150, "trigger":{"entry":"share","address":"*.example.com"}
            }),
        );
        assert!(
            resolved
                .summary_zh
                .contains("Share *.example.com 已恢复。中断了3 分钟")
        );
        assert!(resolved.summary_en.contains("The outage lasted 3 minutes."));
        assert!(resolved.action_en.is_none() && resolved.action_zh.is_none());
    }

    #[test]
    fn platform_email_alerts_are_bilingual_actionable_and_exclude_private_details() {
        let kind = "platform_email_failing";
        for (reason, zh, en) in [
            (
                "credentials",
                "更换 Resend 密钥",
                "Replace the Resend API key",
            ),
            ("domain", "验证发件域名", "verify the domain"),
            ("quota", "等待额度重置", "quota to reset"),
            ("unreachable", "Resend 状态页", "Resend status page"),
        ] {
            let facts = json!({"since": 1767225600, "count": 7, "reason": reason,
                "recipient":"private@example.test","key":"re_secret","message":"provider_details"});
            let notice = ComposedNotice::for_alert(
                kind,
                "",
                "firing",
                &facts,
                String::new(),
                0,
                String::new(),
                String::new(),
            );
            assert_eq!(notice.level, NoticeLevel::Action);
            assert_eq!(notice.title_zh, "平台邮件发不出去");
            assert_eq!(notice.title_en, "Platform email is failing");
            assert!(notice.facts.is_empty());
            assert!(
                notice.summary_zh.contains("连续 7 次") && notice.summary_zh.contains("验证码登录")
            );
            assert!(
                notice.summary_en.contains("All 7 send attempts")
                    && notice.summary_en.contains("Sign-in codes")
            );
            let action_zh = notice.action_zh.as_deref().unwrap();
            let action_en = notice.action_en.as_deref().unwrap();
            assert!(action_zh.contains(zh) && action_zh.contains("测试邮件"));
            assert!(action_en.contains(en) && action_en.contains("test email"));
            let copy = alert_copy(kind, "", "firing", &facts);
            assert!(copy.summary_zh.contains(action_zh));
            assert!(copy.summary_en.contains(action_en));
            for text in [&copy.summary_zh, &copy.summary_en] {
                assert!(text.contains("2026-01-01 00:00 UTC"));
            }
            for text in [
                &notice.title_zh,
                &notice.title_en,
                &copy.summary_zh,
                &copy.summary_en,
                &notice.bark_body(),
                &notice.telegram_markdown(),
            ] {
                for forbidden in ["{", "null", "@", "re_secret", "provider_details", "。 "] {
                    assert!(!text.contains(forbidden));
                }
            }
        }
        let resolved = resolved_notice(kind, json!({}));
        assert!(resolved.summary_zh.contains("重新接收"));
        assert!(resolved.summary_en.contains("accepting"));
        assert!(resolved.action_zh.is_none() && resolved.action_en.is_none());
    }

    #[test]
    fn failure_attribution_requires_a_unique_leader_with_at_least_half_the_failures() {
        let mut facts =
            json!({"ruleVersion":2, "service":{"failed":6,"succeeded":14,"errorRate":0.3}});
        let summary = |facts: &serde_json::Value| alert_copy("llm_error_rate", "", "firing", facts);
        let original = summary(&facts);
        assert!(!original.summary_zh.contains("Share"));
        facts["worst"] = json!([{"share":"night-pro","model":"m","failed":3,"eligible":5},
            {"failed":2},{"failed":1}]);
        assert_eq!(
            summary(&facts).summary_zh,
            format!(
                "{}主要是 Share night-pro 的 m，5 次里失败 3 次。",
                original.summary_zh
            )
        );
        let named = facts["worst"][0]["model"].take();
        facts["worst"][0]["model"] = "-".into();
        assert_eq!(summary(&facts).summary_zh, original.summary_zh);
        facts["worst"][0]["model"] = named;
        facts["worst"][0]["failed"] = 2.into();
        assert!(
            summary(&facts)
                .summary_zh
                .ends_with("失败分布在多个 Share 或模型。")
        );
    }

    #[test]
    fn held_reply_warnings_use_only_safe_names_and_never_call_inactivity_a_fix() {
        let kind = "llm_replies_held";
        assert_eq!(
            notification_kinds::alert_level(kind, "critical"),
            NoticeLevel::Attention
        );
        let mut facts =
            json!({"share":"one","models":["m","other"],"long":5,"held":4,"otherShares":1});
        let open = run_notice(kind, "firing", facts.clone());
        assert_eq!(open.title_zh, "回复攒到最后才一起出现");
        assert_eq!(open.title_en, "Replies arrive all at once");
        assert_eq!(
            open.summary_zh,
            "Share one 最近 10 分钟有 5 条长回复，其中 4 条攒到最后才一起出现，多为 m。用的人要等整段写完才看到字，写得很久的还可能超时。另有 1 份 Share 也这样。"
        );
        assert_eq!(
            open.summary_en,
            "On Share one, 4 of 5 long replies in the last 10 minutes arrived all at once, mostly from m. People see nothing until the whole reply is done, and very long replies may time out. 1 other Share has the same problem."
        );
        assert_eq!(
            open.action_zh.as_deref(),
            Some(
                "看看别的 Share 是不是也这样。都这样，多半是上游的问题，可以先换别的供应商。只有这一份，就检查那台 Client。"
            )
        );
        assert_eq!(
            open.action_en.as_deref(),
            Some(
                "See if other Shares have it too. If they do, it is probably the upstream, so use another supplier for now. If only this one does, check that Client."
            )
        );
        assert!(open.facts.is_empty());
        facts["otherShares"] = 2.into();
        let bell = alert_copy(kind, "", "firing", &facts);
        assert!(
            bell.summary_en
                .contains("2 other Shares have the same problem. See if")
        );
        assert!(bell.summary_zh.contains("另有 2 份 Share 也这样。看看"));
        facts["models"] = json!(["sk-secret"]);
        for state in ["firing", "resolved"] {
            let fallback = run_notice(kind, state, facts.clone());
            for text in [fallback.summary_en, fallback.summary_zh] {
                assert!(
                    !text.is_empty() && !text.contains(['{', '}']) && !text.contains("sk-secret")
                );
            }
        }
        let idle = run_notice(
            kind,
            "resolved",
            json!({"trigger":facts,"reason":"no_long_replies"}),
        );
        assert!(idle.action_en.is_none() && idle.action_zh.is_none());
        assert!(!idle.telegram_plain().contains("已恢复"));
        assert!(!idle.bark_title().contains("已恢复"));
        assert!(!idle.summary_en.contains("streaming again"));
    }

    #[test]
    fn open_llm_alerts_stop_quoting_the_last_window_while_waiting_for_confirmation() {
        let target = "llm_target_failing";
        for (kind, mut facts, evaluation, zh, en) in [
            (
                target,
                json!({"targetCount":1,"failed":5,"targets":[
                    {"share":"X","model":"M","failed":5,"eligible":5}]}),
                "awaiting_traffic",
                "Share X 的 M 之前连续失败，还没有确认修好。",
                "M on Share X was failing repeatedly. We haven't confirmed it's fixed.",
            ),
            (
                target,
                json!({"targetCount":2,"failed":11,"targets":[
                    {"share":"X","model":"A","failed":6,"eligible":7},
                    {"share":"X","model":"B","failed":5,"eligible":5}]}),
                "recovering",
                "Share X 有 2 个模型之前连续失败，包括 A、B。还没有确认都修好。",
                "2 models on Share X were failing repeatedly, including A, B. We haven't confirmed they're all fixed.",
            ),
            (
                HELD,
                json!({"share":"X","models":["M"],"long":5,"held":4,"otherShares":2}),
                "verifying_recovery",
                "Share X 的长回复之前攒到最后才一起出现，多为 M。还没有确认修好。",
                "Long replies on Share X were arriving all at once, mostly from M. We haven't confirmed it's fixed.",
            ),
        ] {
            let firing = incident_copy(kind, "", "firing", &facts);
            assert!(firing.summary_zh.contains("最近 10 分钟"));
            assert!(firing.summary_en.contains("last 10 minutes"));
            facts["evaluation"] = evaluation.into();
            for state in ["firing", "acknowledged", "silenced"] {
                let current = incident_copy(kind, "", state, &facts);
                assert_eq!(current.summary_zh, zh);
                assert_eq!(current.summary_en, en);
            }
            for state in ["resumed", "unsilenced"] {
                let notice = run_notice(kind, state, facts.clone());
                assert_eq!(notice.summary_zh, firing.summary_zh);
                assert_eq!(notice.summary_en, firing.summary_en);
            }
        }
    }

    #[test]
    fn evaluation_preserves_legacy_pairs_and_missing_name_fallbacks() {
        let target = "llm_target_failing";
        for (kind, mut facts) in [
            (
                target,
                json!({"targetCount":2,"targets":[
                {"share":"X","model":"M","failed":5,"eligible":5}]}),
            ),
            (
                target,
                json!({"targetCount":1,"targets":[
                {"share":"X","model":"sk-secret","failed":5,"eligible":5}]}),
            ),
            (HELD, json!({"models":["M"],"long":5,"held":4})),
        ] {
            let original = incident_copy(kind, "", "firing", &facts);
            facts["evaluation"] = "unavailable".into();
            let waiting = incident_copy(kind, "", "firing", &facts);
            assert_eq!(waiting.summary_zh, original.summary_zh);
            assert_eq!(waiting.summary_en, original.summary_en);
        }
    }

    #[test]
    fn confirmed_llm_recoveries_keep_their_notification_text() {
        let target = resolved_notice(
            "llm_target_failing",
            json!({
                "reason":"condition_cleared","allSucceeded":true,
                "trigger":{"targetCount":1,"targets":[{"share":"X","model":"M"}]}
            }),
        );
        assert_eq!(target.summary_zh, "Share X 的 M 已有请求成功。");
        assert_eq!(
            target.summary_en,
            "M on Share X has had a successful request."
        );
        let held = resolved_notice(HELD, json!({"reason":"condition_cleared","share":"X"}));
        assert_eq!(held.summary_zh, "Share X 的长回复又能边写边出现了。");
        assert_eq!(
            held.summary_en,
            "Long replies on Share X are streaming again."
        );
    }

    #[test]
    fn legacy_target_warnings_show_only_the_leading_pair_and_never_claim_a_fix() {
        let kind = "llm_target_failing";
        assert_eq!(
            notification_kinds::alert_level(kind, "critical"),
            NoticeLevel::Attention
        );
        for (count, total, zh, en) in [
            (
                1,
                12,
                "最近 10 分钟，Share night-pro 的 gpt-6.3-astra 失败 12 次，没有成功过。",
                "In the last 10 minutes, all 12 requests for gpt-6.3-astra on Share night-pro failed.",
            ),
            (
                3,
                13,
                "最近 10 分钟，3 组 Share 和模型连续失败。其中 Share night-pro 的 gpt-6.3-astra 13 次里失败 12 次。",
                "In the last 10 minutes, 3 Share and model pairs had repeated failures. For gpt-6.3-astra on Share night-pro, 12 of 13 requests failed.",
            ),
        ] {
            let facts = json!({"targetCount":count, "targets":[{"share":"night-pro",
                "model":"gpt-6.3-astra","failed":12,"eligible":total}],
                "buyer":"private", "key":"sk-private", "email":"private@example.test",
                "error":"private upstream message"});
            let notice = run_notice(kind, "firing", facts.clone());
            assert_eq!(notice.summary_zh, zh);
            assert_eq!(notice.summary_en, en);
            assert!(notice.action_zh.as_ref().unwrap().contains("指标 → LLM"));
            assert!(notice.action_en.as_ref().unwrap().contains("Metrics → LLM"));
            assert!(notice.facts.is_empty());
            for text in [notice.bark_body(), notice.telegram_markdown()] {
                assert!(!text.contains("private") && !text.contains("。 "));
            }
            let recovery = resolved_notice(kind, json!({"durationSecs":600}));
            assert_eq!(recovery.summary_zh, "不再看到连续失败。");
            assert_eq!(recovery.summary_en, "We no longer see repeated failures.");
            assert!(
                recovery.facts.is_empty()
                    && recovery.action_zh.is_none()
                    && recovery.action_en.is_none()
            );
        }
    }

    #[test]
    fn supply_warnings_name_the_leading_model_and_omit_raw_facts_and_recovery_advice() {
        let kind = "token_model_unavailable";
        assert_eq!(
            notification_kinds::alert_level(kind, "critical"),
            NoticeLevel::Attention
        );
        for (count, refused, zh, en) in [
            (
                1,
                35,
                "最近 10 分钟，gpt-6.3-astra 有 35 次请求没有卖家可接。",
                "In the last 10 minutes, no seller could take 35 requests for gpt-6.3-astra.",
            ),
            (
                3,
                60,
                "最近 10 分钟，gpt-6.3-astra 等 3 个模型有 60 次请求没有卖家可接。",
                "In the last 10 minutes, no seller could take 60 requests for 3 models including gpt-6.3-astra.",
            ),
        ] {
            let facts = json!({"windowSeconds":600,"refused":refused,"modelCount":count,
                "models":[{"model":"gpt-6.3-astra","reason":"account_unavailable"}]});
            let notice = ComposedNotice::for_alert(
                kind,
                "",
                "firing",
                &facts,
                String::new(),
                0,
                String::new(),
                String::new(),
            );
            assert_eq!(notice.title_zh, "有模型买不到");
            assert_eq!(notice.title_en, "A model has no available seller");
            assert_eq!(notice.summary_zh, zh);
            assert_eq!(notice.summary_en, en);
            assert!(notice.action_zh.unwrap().contains("管理 → 路由"));
            assert!(notice.action_en.unwrap().contains("Manage → Routes"));
            assert!(notice.facts.is_empty());
            let resolved = resolved_notice(kind, json!({"durationSecs":960}));
            assert_eq!(resolved.summary_zh, "买家请求不再因为没有卖家被拒。");
            assert_eq!(
                resolved.summary_en,
                "Requests are no longer being refused for lack of a seller."
            );
            assert!(
                resolved.action_zh.is_none()
                    && resolved.action_en.is_none()
                    && resolved.facts.is_empty()
            );
        }
    }

    fn check_recovery(kind: &str, facts: serde_json::Value, zh: &str, en: &str) {
        let copy = alert_copy(kind, "", "resolved", &facts);
        let outgoing = resolved_notice(kind, facts);
        assert_eq!(copy.summary_zh, format!("{zh}告警持续 5 分钟。"));
        assert_eq!(copy.summary_en, format!("{en} The alert lasted 5 minutes."));
        assert_eq!(outgoing.summary_zh, copy.summary_zh);
        assert_eq!(outgoing.summary_en, copy.summary_en);
        assert!(outgoing.telegram_plain().contains(&copy.summary_zh));
        assert!(outgoing.bark_body().contains(&copy.summary_zh));
        assert!(outgoing.facts.is_empty());
    }

    #[test]
    fn inactive_models_close_without_a_recovery_claim_in_either_language() {
        let kind = "llm_target_failing";
        for (count, zh, en) in [
            (
                1,
                "Share X 的 M 已经 24 小时没有请求，不确定是否修好。",
                "M on Share X has had no requests for 24 hours, so we can't tell if it's fixed.",
            ),
            (
                2,
                "Share X 的 M 等 2 个模型里，有的已经 24 小时没有请求，不确定是否修好。",
                "At least one of the 2 models on Share X, including M, has had no requests for 24 hours, so we can't tell if they're fixed.",
            ),
        ] {
            let facts = json!({"reason":"no_requests","trigger":{
                "targetCount":count,"targets":[{"share":"X","model":"M"}]
            }});
            let notice = resolved_notice(kind, facts);
            assert_eq!(notice.summary_zh, zh);
            assert_eq!(notice.summary_en, en);
            assert!(!notice.telegram_plain().contains("已恢复"));
            assert!(!notice.bark_title().contains("已恢复"));
            assert!(
                !notice.summary_zh.contains("已有请求成功")
                    && !notice.summary_en.contains("successful")
            );
        }
        for trigger in [
            json!({}),
            json!({"targetCount":1,"targets":[{"share":"X"}]}),
            json!({"targetCount":1,"targets":[{"share":"","model":"M"}]}),
            json!({"targets":[{"share":"X","model":"M"}]}),
        ] {
            let notice = resolved_notice(kind, json!({"reason":"no_requests","trigger":trigger}));
            assert_eq!(notice.summary_zh, "不再看到连续失败。");
            assert_eq!(notice.summary_en, "We no longer see repeated failures.");
        }
    }

    #[test]
    fn share_recovery_names_the_trigger_models_and_distinguishes_missing_successes() {
        let kind = "llm_target_failing";
        for (count, success, zh, en) in [
            (
                1,
                true,
                "Share X 的 M 已有请求成功。",
                "M on Share X has had a successful request.",
            ),
            (
                1,
                false,
                "Share X 的 M 不再连续失败，但最近没有成功请求，不确定是否修好。",
                "M on Share X is no longer failing repeatedly, but it has had no recent successful request, so we can't tell if it's fixed.",
            ),
            (
                3,
                true,
                "Share X 的 M 等 3 个模型均已有请求成功。",
                "3 models on Share X, including M, have each had a successful request.",
            ),
            (
                3,
                false,
                "Share X 的 M 等 3 个模型不再连续失败，但其中有模型最近没有成功请求，不确定是否修好。",
                "3 models on Share X, including M, are no longer failing repeatedly, but at least one has had no recent successful request, so we can't tell if they're fixed.",
            ),
        ] {
            let models = ["M", "N", "O"]
                .into_iter()
                .take(count)
                .map(|model| json!({"share":"X","model":model,"failed":5,"eligible":5}))
                .collect::<Vec<_>>();
            let trigger = json!({"targetCount":count,"targets":models,"failed":5*count});
            if count > 1 {
                let notice = run_notice(kind, "firing", trigger.clone());
                assert!(
                    notice.summary_zh.contains("Share X") && notice.summary_zh.contains("M、N、O")
                );
                assert!(
                    notice.summary_en.contains("Share X") && notice.summary_en.contains("M, N, O")
                );
            }
            check_recovery(
                kind,
                json!({"durationSecs":300,"trigger":trigger,"allSucceeded":success}),
                zh,
                en,
            );
        }
    }

    #[test]
    fn supply_copy_distinguishes_unlisted_models_from_unavailable_sellers() {
        let kind = "token_model_unavailable";
        for (count, reason, zh, en) in [
            (
                1,
                "offline",
                "买家对 M 的请求不再因为没有卖家被拒。",
                "Requests for M are no longer being refused for lack of a seller.",
            ),
            (
                1,
                "not_listed",
                "没上架的模型 M 最近不再被反复请求。",
                "Buyers have stopped repeatedly requesting the unlisted model M.",
            ),
            (
                3,
                "not_listed",
                "M 等 3 个没上架的模型最近不再被反复请求。",
                "Buyers have stopped repeatedly requesting 3 unlisted models, including M.",
            ),
        ] {
            let trigger =
                json!({"modelCount":count,"models":[{"model":"M","reason":reason}],"refused":5});
            let firing = run_notice(kind, "firing", trigger.clone());
            assert_eq!(firing.title_zh, "有模型买不到");
            assert_eq!(
                firing.summary_zh.contains("没有卖家上架"),
                reason == "not_listed"
            );
            assert_eq!(
                firing.summary_en.contains("No seller has listed"),
                reason == "not_listed"
            );
            check_recovery(kind, json!({"durationSecs":300,"trigger":trigger}), zh, en);
        }
    }

    #[test]
    fn alert_duration_boundaries_use_whole_units() {
        for (secs, zh, en) in [
            (0, "不到 1 分钟", "less than a minute"),
            (59, "不到 1 分钟", "less than a minute"),
            (60, "1 分钟", "1 minute"),
            (3599, "59 分钟", "59 minutes"),
            (3600, "1 小时", "1 h"),
            (86399, "23 小时 59 分钟", "23 h 59 min"),
            (86400, "1 天", "1 day"),
            (190800, "2 天 5 小时", "2 days 5 h"),
        ] {
            assert_eq!(alert_duration(secs), (zh.into(), en.into()), "{secs}");
        }
    }

    #[test]
    fn reminders_append_duration_and_only_count_other_open_alerts() {
        for (kind, facts, zh, en) in [
            (
                "market_finance_audit_mismatch",
                json!({"durationSecs":198000,"openCount":1}),
                "已持续 2 天 7 小时。",
                "Open for 2 days 7 h.",
            ),
            (
                "market_finance_critical_case",
                json!({"summary":"ABC","durationSecs":300,"openCount":2}),
                "ABC。已持续 5 分钟。同类还有 1 条未处理。",
                "ABC. Open for 5 minutes. 1 more alert of this kind is open.",
            ),
            (
                "share_control_dead_letter",
                json!({"shareId":"X","durationSecs":198000,"openCount":5}),
                "Share X 的控制操作多次失败，已进入死信。已持续 2 天 7 小时。同类还有 4 条未处理。",
                "Share X control operation failed repeatedly and was parked. Open for 2 days 7 h. 4 more alerts of this kind are open.",
            ),
            (
                "router_clock_skew",
                json!({"directionZh":"快","direction":"fast","offsetSeconds":5,"durationSecs":60}),
                "Router 时钟快 5 秒。已持续 1 分钟。",
                "Router clock is fast by 5s. Open for 1 minute.",
            ),
            (
                "route_lifecycle",
                json!({"durationSecs":0}),
                "已持续不到 1 分钟。",
                "Open for less than a minute.",
            ),
        ] {
            let copy = alert_copy(kind, "", "reminder", &facts);
            assert_eq!(copy.summary_zh, zh, "{kind}");
            assert_eq!(copy.summary_en, en, "{kind}");
        }
    }

    #[test]
    fn reminder_titles_keep_advice_and_hide_raw_counts_and_duration() {
        let notice = ComposedNotice::for_alert(
            "market_finance_audit_mismatch",
            "",
            "reminder",
            &json!({"durationSecs":300,"openCount":5}),
            String::new(),
            0,
            String::new(),
            String::new(),
        );
        let title = "🔴 市场财务审计发现不一致（仍未解决）";
        assert_eq!(notice.bark_title(), format!("{title} · {BRAND}"));
        assert_eq!(notice.bark_body_with_header().lines().next(), Some(title));
        assert_eq!(
            notice.telegram_plain().lines().next(),
            Some("🔴 市场财务审计发现不一致 · 仍未解决")
        );
        assert_eq!(
            notice.telegram_markdown().lines().next(),
            Some("🔴 *市场财务审计发现不一致* · 仍未解决")
        );
        assert!(notice.action_en.is_some());
        for body in [
            notice.bark_body(),
            notice.bark_body_with_header(),
            notice.telegram_plain(),
            notice.telegram_markdown(),
        ] {
            assert!(body.contains("已持续 5 分钟。同类还有 4 条未处理。"));
            assert!(body.contains(notice.action_zh.as_deref().unwrap()));
            assert!(!body.contains("durationSecs") && !body.contains("openCount"));
        }
    }

    #[test]
    fn resolved_alerts_use_the_recovery_copy_in_both_languages() {
        for (kind, facts, title_zh, title_en, zh, en) in [
            (
                "client_offline",
                json!({"clientLabel":"X","durationSecs":2400}),
                "Client 已恢复",
                "Client recovered",
                "Client X 已恢复在线。告警持续 40 分钟。",
                "Client X is back online. The alert lasted 40 minutes.",
            ),
            (
                "client_offline",
                json!({"clientLabel":"X","reason":"installation_removed","durationSecs":2400}),
                "Client 监控已结束",
                "Client monitoring ended",
                "对 X 的监控已结束。",
                "Monitoring for X has ended.",
            ),
            (
                "host_cpu_pressure",
                json!({"cpuPercent":83,"durationSecs":1020}),
                "主机 CPU 负载过高",
                "Host CPU pressure",
                "已恢复正常。告警持续 17 分钟。",
                "Back to normal. The alert lasted 17 minutes.",
            ),
            (
                "router_clock_skew",
                json!({"durationSecs":0}),
                "Router 时钟偏移",
                "Router clock drift",
                "已恢复正常。告警持续不到 1 分钟。",
                "Back to normal. The alert lasted less than a minute.",
            ),
            (
                "market_token_dispute",
                json!({"orderId":"X","reason":"用量偏高。","durationSecs":11280}),
                "Token 市场买家申请复核订单",
                "Token Market order disputed by its buyer",
                "原告警：有一笔 Token 订单申诉等你裁决。编号 X。已处理，告警持续 3 小时 8 分钟。",
                "Original alert: A buyer's Token order claim needs your decision. ID X. Handled. The alert lasted 3 h 8 min.",
            ),
            (
                "share_control_dead_letter",
                json!({"shareId":"X","durationSecs":60}),
                "Share 控制操作重试耗尽",
                "Share control operation exhausted retries",
                "原告警：Share X 的控制操作多次失败，已进入死信。已处理，告警持续 1 分钟。",
                "Original alert: Share X control operation failed repeatedly and was parked. Handled. The alert lasted 1 minute.",
            ),
            (
                "market_share_usage_high",
                json!({"model":"m","durationSecs":11280}),
                "Share 上报用量偏高",
                "High reported Share usage",
                "原告警：Share 上报用量偏高。已处理，告警持续 3 小时 8 分钟。",
                "Original alert: High reported Share usage. Handled. The alert lasted 3 h 8 min.",
            ),
            (
                "llm_error_rate",
                json!({"ruleVersion":2,"service":{"failed":0,"succeeded":9,"errorRate":0},"durationSecs":60}),
                "LLM 服务失败率偏高",
                "Elevated LLM service failure rate",
                "恢复时的 5 分钟内，9 个可判定请求中有 0 个服务失败（0%）。",
                "At recovery, 0 of 9 eligible requests failed in 5 minutes (0%).",
            ),
            (
                "ssh_emfile",
                json!({"durationSecs":60}),
                "SSH 监听缺少可用文件描述符",
                "File descriptor exhaustion on SSH listeners",
                "SSH 监听的文件描述符告警已恢复。",
                "The SSH listener file descriptor alert cleared.",
            ),
            (
                "llm_error_rate",
                json!({"reason":"rule_replaced","durationSecs":60}),
                "LLM 请求错误率偏高",
                "LLM request error rate",
                "原规则已停用。",
                "The previous alert rule was retired.",
            ),
        ] {
            let copy = alert_copy(kind, "", "resolved", &facts);
            assert_eq!(copy.title_zh, title_zh, "{kind}");
            assert_eq!(copy.title_en, title_en, "{kind}");
            assert_eq!(copy.summary_zh, zh, "{kind}");
            assert_eq!(copy.summary_en.trim(), en, "{kind}");
        }
    }

    #[test]
    fn old_recoveries_do_not_guess_duration_or_interpret_buyer_text_as_a_rule() {
        let metric = alert_copy("host_disk_pressure", "", "resolved", &json!({}));
        assert_eq!(metric.summary_zh, "已恢复正常。");
        assert_eq!(metric.summary_en, "Back to normal.");
        let issue = alert_copy(
            "token_dispute",
            "",
            "resolved",
            &json!({"orderId":"X","reason":"rule_replaced"}),
        );
        assert_eq!(
            issue.summary_zh,
            "原告警：有一笔 Token 订单申诉等你裁决。编号 X。已处理。"
        );
        assert_eq!(
            issue.summary_en,
            "Original alert: A buyer's Token order claim needs your decision. ID X. Handled."
        );
        let missing = alert_copy(
            "market_token_dispute",
            "",
            "resolved",
            &json!({"orderId":"X"}),
        );
        assert_eq!(
            missing.summary_zh,
            "原告警：有一笔 Token 订单申诉等你裁决。编号 X。已处理。"
        );
        assert_eq!(
            missing.summary_en,
            "Original alert: A buyer's Token order claim needs your decision. ID X. Handled."
        );
    }

    fn resolved_notice(kind: &str, facts: serde_json::Value) -> ComposedNotice {
        ComposedNotice::for_alert(
            kind,
            "",
            "resolved",
            &facts,
            String::new(),
            0,
            String::new(),
            String::new(),
        )
    }

    #[test]
    fn resolved_notices_never_suggest_action_or_show_raw_duration() {
        for entry in notification_kinds::KINDS {
            let notice = resolved_notice(entry.kind, json!({"durationSecs":60}));
            assert!(
                notice.action_zh.is_none() && notice.action_en.is_none(),
                "{}",
                entry.kind
            );
            assert!(!notice.bark_body_with_header().contains("durationSecs"));
        }
        assert!(notice().action_zh.is_some());
    }

    #[test]
    fn client_mobile_titles_state_the_outcome_once() {
        for (reason, title) in [
            ("recovered", "Client 已恢复"),
            ("installation_removed", "Client 监控已结束"),
        ] {
            let notice =
                resolved_notice("client_offline", json!({"clientLabel":"X","reason":reason}));
            assert_eq!(notice.bark_title(), format!("🟠 {title} · {BRAND}"));
            assert_eq!(
                notice.bark_body_with_header().lines().next().unwrap(),
                format!("🟠 {title}")
            );
            assert_eq!(
                notice.telegram_markdown().lines().next().unwrap(),
                format!("🟠 *{title}*")
            );
        }
    }

    #[test]
    fn only_legacy_resolved_client_notices_are_repaired() {
        let old = json!({"kind":"client_offline","title":"Client offline","titleZh":"Client 已离线",
            "summaryEn":"Client hempro is confirmed offline.","summaryZh":"Client hempro 已确认离线。"});
        let mut fixed = old.clone();
        repair_legacy_client_alert("operator_alert_resolved", &mut fixed);
        assert_eq!(fixed["title"], "Client recovered");
        assert_eq!(fixed["titleZh"], "Client 已恢复");
        assert_eq!(fixed["summaryEn"], "Client hempro is back online.");
        assert_eq!(fixed["summaryZh"], "Client hempro 已恢复在线。");
        let mut removed = old.clone();
        removed["reason"] = "installation_removed".into();
        repair_legacy_client_alert("operator_alert_resolved", &mut removed);
        assert_eq!(removed["titleZh"], "Client 监控已结束");
        assert_eq!(removed["summaryEn"], "Monitoring for hempro has ended.");
        for bad in [
            json!(null),
            json!("unknown"),
            json!("Client   is confirmed offline."),
        ] {
            let mut unknown = old.clone();
            unknown["summaryEn"] = bad;
            repair_legacy_client_alert("operator_alert_resolved", &mut unknown);
            assert_eq!(unknown["titleZh"], "Client 已恢复");
            assert_eq!(unknown["summaryZh"], "Client 已恢复。");
            assert_eq!(unknown["summaryEn"], "Client recovered.");
        }
        for (event, payload) in [
            ("operator_alert_firing", old),
            (
                "operator_alert_resolved",
                json!({"kind":"client_offline","durationSecs":0}),
            ),
            (
                "operator_alert_resolved",
                json!({"kind":"host_cpu_pressure"}),
            ),
        ] {
            let mut unchanged = payload.clone();
            repair_legacy_client_alert(event, &mut unchanged);
            assert_eq!(unchanged, payload);
        }
    }

    #[test]
    fn legacy_recovery_uses_trigger_facts_and_handles_expired_history() {
        let old = alert_copy(
            "llm_error_rate",
            "",
            "resolved",
            &json!({"reason":"condition_cleared","trigger":{"errorRate":0.125,"rpm":3.2}}),
        );
        assert!(old.summary_zh.contains("12.5%"));
        assert!(old.summary_en.contains("3.2"));
        let expired = alert_copy(
            "llm_error_rate",
            "",
            "resolved",
            &json!({"reason":"condition_cleared"}),
        );
        assert_eq!(expired.summary_zh, "告警触发条件已解除。");
    }

    #[test]
    fn bark_title_names_the_alert() {
        let title = notice().bark_title();
        assert!(title.contains("LLM 请求错误率偏高"), "{title}");
        assert!(title.contains(BRAND));
        assert!(!title.contains("alert push"));
    }

    #[test]
    fn telegram_body_is_escaped_and_structured() {
        let body = notice().telegram_markdown();
        assert!(body.contains("*LLM 请求错误率偏高*"), "{body}");
        assert!(body.contains("错误率"), "{body}");
        assert!(body.contains("32%"), "{body}");
        assert!(body.contains("查看详情"), "{body}");
    }

    #[test]
    fn ssh_fd_copy_preserves_window_source_errno_and_process_total_after_recovery() {
        let trigger = json!({
            "newErrors":3,"total":41,"byOperation":{
                "sshAccept":{"emfile":1,"enfile":0},"forwardBind":{"emfile":0,"enfile":2},
                "forwardAccept":{"emfile":0,"enfile":0},"httpAccept":{"emfile":5,"enfile":0}
            }
        });
        let copy = alert_copy(
            "ssh_emfile",
            "",
            "resolved",
            &json!({"trigger":trigger, "reason":"condition_cleared"}),
        );
        assert!(copy.summary_zh.contains("SSH 主监听接入 1 次（EMFILE）"));
        assert!(copy.summary_zh.contains("转发监听绑定 2 次（ENFILE）"));
        assert!(copy.summary_zh.contains("累计 41 次"));
        assert!(copy.summary_en.contains("triggering sample"));
        let unknown = alert_copy(
            "ssh_emfile",
            "",
            "resolved",
            &json!({"reason":"condition_cleared"}),
        );
        assert!(!unknown.summary_zh.contains("次"));
    }

    #[test]
    fn resolved_state_marks_title() {
        let mut resolved = notice();
        resolved.state = "resolved".into();
        assert!(resolved.bark_title().contains("已恢复"));
        assert!(resolved.email_subject().contains("已恢复"));
    }

    #[test]
    fn unregistered_kind_falls_back_to_raw_title_quietly() {
        let legacy = ComposedNotice::for_alert(
            "legacy_unknown",
            "Legacy thing",
            "firing",
            &json!({}),
            String::new(),
            0,
            String::new(),
            "router.example.com".into(),
        );
        assert_eq!(legacy.level, NoticeLevel::Record);
        assert_eq!(legacy.title_zh, "Legacy thing");
    }

    #[test]
    fn internal_keys_never_render() {
        let with_ids = ComposedNotice::for_alert(
            "market_voucher_dispute",
            "Voucher",
            "firing",
            &json!({"clientEventId": "evt-1", "orderId": "ord-9", "summary": "x"}),
            String::new(),
            0,
            String::new(),
            "router.example.com".into(),
        );
        let keys: Vec<&str> = with_ids.facts.iter().map(|(key, _)| key.as_str()).collect();
        assert!(!keys.contains(&"clientEventId"));
        assert!(keys.is_empty());
        assert!(with_ids.summary_zh.ends_with("编号 ord-9。"));
    }

    #[test]
    fn markdown_escapes_reserved_bytes() {
        assert_eq!(escape_markdown("a.b_c(d)"), "a\\.b\\_c\\(d\\)");
    }
}
