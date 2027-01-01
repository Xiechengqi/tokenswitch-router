//! Notification kind registry and graded routing.
//!
//! Every operator-facing notification kind is registered exactly once here.
//! Producers (metrics, clock health, market finance, share/client lifecycle)
//! report only *facts*; this registry owns the wording, the audience tier
//! ([`NoticeLevel`]) and the flap-suppression window. Wording therefore stays
//! consistent across the in-app center, Bark and Telegram, and "should this
//! page a human" is decided in one place instead of at every call site.
//!
//! Adding a new operator alert or owner signal without registering it here is
//! a startup/compile-time error (see [`describe`]), never a silent fallback.

/// How much a notification may interrupt a human.
///
/// Delivery routing key: outbound channels (Bark/Telegram/email) declare the
/// minimum level they carry; the in-app center always receives every level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoticeLevel {
    /// Record only: in-app center feed. Never interrupts.
    Record = 0,
    /// Attention: in-app center, surfaced. Outbound only when the channel's
    /// minimum level allows it.
    Attention = 1,
    /// Action: something is broken or money needs a decision. Outbound
    /// channels default to this minimum.
    Action = 2,
}

impl NoticeLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::Attention => "attention",
            Self::Action => "action",
        }
    }

    /// Parse a stored level. Legacy severity values map onto the tier ladder:
    /// `critical` → action, `warning` → attention, `info` → record. Unknown or
    /// empty values default to action so a malformed setting fails loud
    /// (outbound), not silent.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "record" | "info" => Self::Record,
            "attention" | "warning" => Self::Attention,
            _ => Self::Action,
        }
    }

    pub fn meets(self, minimum: Self) -> bool {
        self >= minimum
    }
}

/// Alert severity is kept for the incident pipeline (escalation ordering and
/// the existing three-band model); the registry derives it from the level so
/// producers cannot pick an inconsistent pair.
pub fn severity_for_level(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::Action => "critical",
        NoticeLevel::Attention => "warning",
        NoticeLevel::Record => "info",
    }
}

/// One sentence of context shown under the title and a one-line suggested
/// next step. Placeholders `{field}` are filled from the alert's details /
/// payload facts at render time; missing fields render as an empty string.
pub struct NoticeCopy {
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub summary_en: &'static str,
    pub summary_zh: &'static str,
    pub action_en: Option<&'static str>,
    pub action_zh: Option<&'static str>,
}

pub struct NoticeKind {
    pub kind: &'static str,
    pub level: NoticeLevel,
    /// Minimum seconds between a resolve and a re-fire of the same
    /// fingerprint before the re-fire is folded into the existing incident
    /// instead of notifying again. Resource metrics flap; money does not.
    pub flap_suppress_secs: i64,
    pub copy: NoticeCopy,
    destination: Destination,
}

// Every kind explicitly selects a dashboard destination or opts out.
type Destination = Option<(&'static str, &'static str)>;
const NO_LINK: Destination = None;
const HOST: Destination = Some(("/metrics/?tab=host", "metrics.alerts.openHost"));
const LLM: Destination = Some(("/metrics/?tab=llm", "metrics.alerts.openLlm"));
const ROUTER: Destination = Some(("/metrics/?tab=router", "metrics.alerts.openRouter"));
const CLIENTS: Destination = Some(("/metrics/?tab=clients", "metrics.alerts.openClients"));
const LOGS: Destination = Some(("/operations/?section=logs", "metrics.alerts.openLogs"));
const NOTIFICATIONS: Destination = Some((
    "/operations/?section=deliveries",
    "metrics.alerts.openNotifications",
));
const WALLET_RISK: Destination = Some((
    "/settings/?section=wallet_risk",
    "metrics.alerts.openWalletRisk",
));
const PAYMENTS: Destination = Some((
    "/settings/?section=payment_channels",
    "metrics.alerts.openPayments",
));
const CASES_PATH: &str = "/operations/?section=finance&view=cases";
const FINANCE: Destination = Some((CASES_PATH, "metrics.alerts.openFinance"));
const ACCOUNTS: Destination = Some((
    "/operations/?section=finance&view=accounts",
    "metrics.alerts.openAccounts",
));
const DISPUTES: Destination = Some((
    "/operations/?section=finance&view=disputes",
    "metrics.alerts.openDisputes",
));
const VOUCHERS: Destination = Some((
    "/operations/?section=finance&view=vouchers",
    "metrics.alerts.openVouchers",
));
const TERMINATIONS: Destination = Some((
    "/operations/?section=finance&view=client-terminations",
    "metrics.alerts.openTerminations",
));
const TOKEN_RISK: Destination = Some((
    "/token-market/?view=manage&tab=risk",
    "metrics.alerts.openRisk",
));
const TOKEN_CLAIMS: Destination = Some((
    "/token-market/?view=manage&tab=risk#tm-claims",
    "metrics.alerts.openRisk",
));
const TOKEN_AUDIT: Destination = Some((
    "/token-market/?view=manage&tab=audit",
    "metrics.alerts.openAudit",
));
const TOKEN_ROUTES: Destination = Some((
    "/token-market/?view=manage&tab=routes",
    "metrics.alerts.openRoutes",
));
const TOKEN_SOURCES: Destination = Some((
    "/token-market/?view=manage&tab=settings#tm-custom",
    "metrics.alerts.openSources",
));
const SHARE: Destination = Some(("/share-market/?view=manage", "metrics.alerts.openShare"));
const SHARE_CLAIMS: Destination = Some((
    "/share-market/?view=manage#daily-claims-0",
    "metrics.alerts.openShare",
));

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertLink {
    pub href: String,
    pub label_key: &'static str,
}

pub(crate) fn refund_path(order_id: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(order_id).ok()?;
    Some(format!("{CASES_PATH}&topup={id}"))
}

fn topup_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn report_path(details: &serde_json::Value) -> Option<String> {
    let facts = details.get("trigger").unwrap_or(details);
    let id: String =
        url::form_urlencoded::byte_serialize(facts["orderId"].as_str()?.as_bytes()).collect();
    Some(if facts["gatewayKind"] == "perpay" {
        format!("/settings/?section=payment_channels&perpayOrder={id}#perpay")
    } else {
        format!("/operations/?section=finance&view=cases&topup={id}#market-finance-topup-recovery")
    })
}

impl NoticeKind {
    // Follow financeDeskLocation's identifier constraints. No URL comes from alert facts.
    pub fn alert_link(
        &self,
        entity: &str,
        id: Option<&str>,
        facts: &serde_json::Value,
    ) -> Option<AlertLink> {
        let (path, mut label_key) = self.destination?;
        let href = match (self.kind, entity, id) {
            ("market_binance_possible_refund", _, _) => {
                facts["orderId"].as_str().and_then(refund_path)
            }
            ("market_topup_payment_reported", _, _)
                if facts["orderId"].as_str().is_some_and(topup_id) =>
            {
                if facts["gatewayKind"] == "perpay" {
                    label_key = PAYMENTS?.1;
                }
                report_path(facts)
            }
            ("market_voucher_dispute", "voucher_order", Some(id))
                if id.len() == 48
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
            {
                Some(format!("{path}&voucherOrder={id}"))
            }
            (_, "topup", Some(id)) if path == CASES_PATH && topup_id(id) => {
                Some(format!("{path}&topup={id}"))
            }
            _ => None,
        };
        Some(AlertLink {
            href: href.unwrap_or_else(|| path.into()),
            label_key,
        })
    }
}

macro_rules! leveled {
    ($name:ident, $level:expr) => {
        const fn $name(
            kind: &'static str,
            flap: i64,
            destination: Destination,
            title_en: &'static str,
            title_zh: &'static str,
            summary_en: &'static str,
            summary_zh: &'static str,
            action_en: Option<&'static str>,
            action_zh: Option<&'static str>,
        ) -> NoticeKind {
            base(
                kind,
                $level,
                flap,
                destination,
                title_en,
                title_zh,
                summary_en,
                summary_zh,
                action_en,
                action_zh,
            )
        }
    };
}

leveled!(record, NoticeLevel::Record);
leveled!(attention, NoticeLevel::Attention);
leveled!(action, NoticeLevel::Action);

/// `const` variant constructor; the `level` helpers below wrap it.
const fn base(
    kind: &'static str,
    level: NoticeLevel,
    flap: i64,
    destination: Destination,
    title_en: &'static str,
    title_zh: &'static str,
    summary_en: &'static str,
    summary_zh: &'static str,
    action_en: Option<&'static str>,
    action_zh: Option<&'static str>,
) -> NoticeKind {
    NoticeKind {
        kind,
        level,
        flap_suppress_secs: flap,
        destination,
        copy: NoticeCopy {
            title_en,
            title_zh,
            summary_en,
            summary_zh,
            action_en,
            action_zh,
        },
    }
}

const NO_FLAP: i64 = 0;
pub(crate) const CLIENT_STABLE_SECS: i64 = 60 * 60;
pub(crate) const CLIENT_LONG_OFFLINE_SECS: i64 = 30 * 60;
/// Resource metrics flap around thresholds; fold re-fires inside 15 minutes.
const METRIC_FLAP_SECS: i64 = 15 * 60;

pub(crate) fn database_blocker(facts: &serde_json::Value) -> Option<(String, String)> {
    let blocker = &facts["blocker"];
    let location = blocker["location"].as_str()?;
    let (file, line) = location.rsplit_once(':')?;
    if !crate::database_lock::source_file(file)
        || !line.bytes().all(|b| b.is_ascii_digit())
        || line.parse::<u32>().ok()? == 0
    {
        return None;
    }
    let secs = blocker["secs"].as_u64()?;
    let unit = if secs == 1 { "second" } else { "seconds" };
    match blocker["state"].as_str()? {
        "holding" => Some((
            format!("发给开发者：{location} 占着主数据库，已 {secs} 秒。"),
            format!(
                "Tell the developer that {location} has held the main database for {secs} {unit}."
            ),
        )),
        "waiting" => Some((
            format!(
                "发给开发者：没有代码占着主数据库，排在最前面的是 {location}，已等 {secs} 秒。"
            ),
            format!(
                "Tell the developer that no code holds the main database. {location} is first in line and has waited {secs} {unit}."
            ),
        )),
        _ => None,
    }
}

/// Only fixed, public descriptions and advice may leave the Router.
pub(crate) fn entry_reason(
    reason: &str,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match reason {
        "dns" => (
            "域名解析失败",
            "The domain did not resolve",
            "检查域名是否到期和 DNS 记录是否正确。",
            "Check the domain expiry date and DNS records.",
        ),
        "tls" => (
            "证书校验失败",
            "Certificate validation failed",
            "续期证书或检查证书是否包含这个域名。",
            "Renew the certificate or check that it covers this domain.",
        ),
        "timeout" => (
            "请求超时",
            "The request timed out",
            "检查 443 端口是否被防火墙拦住，以及服务器网络和反向代理是否正常。",
            "Check whether a firewall blocks port 443, then the server network and reverse proxy.",
        ),
        "http" => (
            "代理返回错误",
            "The proxy returned an error",
            "检查反向代理或 Cloudflare 的回源设置。",
            "Check the reverse proxy or Cloudflare origin settings.",
        ),
        "wrong_server" => (
            "无法确认回应来自这台 Router",
            "The reply could not be verified as coming from this Router",
            "检查 DNS 是否还指向旧服务器，或请求是否被 Cloudflare 拦下。",
            "Check whether DNS points to an old server or Cloudflare blocked the request.",
        ),
        "router_busy" => (
            "本机 Router 也没有回应",
            "The local Router also failed to respond",
            "先检查 Router 进程和服务器负载。",
            "Check the Router process and server load first.",
        ),
        _ => (
            "连不上",
            "Connection failed",
            "检查 Caddy 或 Nginx 是否在运行，443 端口是否放行。",
            "Check that Caddy or Nginx is running and port 443 is open.",
        ),
    }
}

// Buyer receipts use the same wording in the bell, email and Telegram.
// They are dispatched by the wallet outbox, never as operator incidents.
pub(crate) const TOPUP_REVIEW: NoticeKind = record(
    "topup_review_required",
    NO_FLAP,
    NO_LINK,
    "Top-up needs review",
    "充值需要人工核对",
    "The site owner is checking this payment. Open the top-up to check progress. Do not pay again.",
    "站长正在核对付款。打开充值单查看进度。不要重复付款。",
    None,
    None,
);
pub(crate) const TOPUP_NOT_FOUND: NoticeKind = record(
    "topup_payment_not_found",
    NO_FLAP,
    NO_LINK,
    "Payment not found",
    "没查到付款",
    "The site owner couldn’t find this payment. Check the reference and submit it again.",
    "站长没查到这笔付款。请检查编号，可以再交一次。",
    None,
    None,
);
pub(crate) const TOPUP_RECEIVED: NoticeKind = record(
    "topup_credited_received",
    NO_FLAP,
    NO_LINK,
    "Top-up corrected",
    "充值已更正",
    "We received {received} for an order of {ordered}. We credited {credit} after a {fee} maintenance fee.",
    "收到 {received}，和订单的 {ordered} 不同。已按实收入账 {credit}（扣维护费 {fee}）。",
    None,
    None,
);
pub(crate) const TOPUP_REFUNDED: NoticeKind = record(
    "topup_refunded",
    NO_FLAP,
    NO_LINK,
    "Payment returned on Binance",
    "付款已在币安退回",
    "We returned {received} on Binance. No wallet credit was added. Refund reference {reference}.",
    "收到的 {received} 已在币安退回，没有入账。退款编号或备注为 {reference}。",
    None,
    None,
);
pub(crate) const TOPUP_REVERSED: NoticeKind = record(
    "topup_reversed",
    NO_FLAP,
    NO_LINK,
    "Top-up reversed",
    "充值已冲正",
    "{channel} refund {reference}. Wallet deduction {debit}. This top-up has {remaining} left.",
    "{channel}退款编号 {reference}。已从钱包扣回 {debit}，这笔充值还剩 {remaining}。",
    None,
    None,
);
pub(crate) const TOPUP_DUPLICATE: NoticeKind = record(
    "topup_duplicate_payment",
    NO_FLAP,
    NO_LINK,
    "Extra payment under review",
    "重复付款核对中",
    "We received another payment for this order and are checking it. Please don’t pay again.",
    "这笔订单多收到一次付款，正在核对。不用再付。",
    None,
    None,
);

/// Operator alert kinds produced from metrics (`metrics/mod.rs`) and clock
/// health (`clock_health.rs`), plus market Owner signals
/// (`market_notifications.rs`) and client-presence signals (`store.rs`).
pub const KINDS: &[NoticeKind] = &[
    TOPUP_REVIEW,
    TOPUP_NOT_FOUND,
    TOPUP_RECEIVED,
    TOPUP_REFUNDED,
    TOPUP_REVERSED,
    TOPUP_DUPLICATE,
    action(
        "market_topup_risk_circuit",
        NO_FLAP,
        WALLET_RISK,
        "Top-up safety circuit opened",
        "充值安全熔断已触发",
        "Top-up credit velocity exceeded the configured aggregate limit. Review pending payments before resuming.",
        "充值到账总额超过聚合限额。恢复前请核对待处理付款。",
        Some(
            "Review payment evidence and risk limits, then explicitly close the circuit in wallet settings.",
        ),
        Some("核对付款证据及风控限额，再在钱包设置中手动解除熔断。"),
    ),
    attention(
        crate::database_backup::KIND,
        NO_FLAP,
        Some(("/operations/?section=service", "metrics.alerts.openBackups")),
        "Database backup needs attention",
        "数据库备份异常",
        "No successful database backup in over 48 hours.",
        "已超过 48 小时没有成功备份数据库。",
        Some("Check disk space and permissions, then start a backup under Service & Version."),
        Some("检查磁盘空间和写入权限，再到运维的版本页立即备份。"),
    ),
    attention(
        crate::database_backup::offsite::KIND,
        NO_FLAP,
        Some(("/operations/?section=service", "metrics.alerts.openBackups")),
        "Offsite backup needs attention",
        "异地备份异常",
        "No successful offsite backup in over 48 hours.",
        "已超过 48 小时没有成功上传备份。",
        Some(
            "Check offsite backup under Service & Version. Verify the machine fingerprint before reconnecting.",
        ),
        Some("请到运维的服务与版本页检查异地备份。重新连接前先核对备份机指纹。"),
    ),
    attention(
        "router_unexpected_exit",
        NO_FLAP,
        LOGS,
        "Router restarted after an unexpected exit",
        "Router 异常退出后重新启动",
        "Router restarted after an unclean shutdown.",
        "Router 上次没有正常停止，现已重新启动。",
        Some(
            "Router logs show events before the crash. The cause may appear only in the service's standard error. For systemd, run journalctl -u <service>. If crashes continue, roll back to the previous version.",
        ),
        Some(
            "「Router 日志」只记录崩溃前的情况。崩溃原因可能只在服务的标准错误里。使用 systemd 时请查 journalctl -u <服务名>。反复崩溃时先回滚到上一个版本。",
        ),
    ),
    action(
        "router_task_stopped",
        NO_FLAP,
        LOGS,
        "Background task stopped",
        "后台任务已停止",
        "A Router background task stopped.",
        "Router 的后台任务已停止。",
        Some("Check the logs, then restart Router under Operations → Service & Version."),
        Some("先查看日志，再到「运维 → 服务与版本」重启 Router。"),
    ),
    // ---- Metrics: resource pressure. Attention unless sustained; flap a lot.
    attention(
        "fd_pressure",
        METRIC_FLAP_SECS,
        HOST,
        "Router file descriptor pressure",
        "Router 文件描述符不足",
        "FD usage reached {fdUsagePercent}% of the process limit.",
        "FD 用量已达进程上限的 {fdUsagePercent}%。",
        Some("Raise the nofile limit or restart the Router during a quiet window."),
        Some("提高 nofile 上限，或在低峰期重启 Router。"),
    ),
    attention(
        "host_cpu_pressure",
        METRIC_FLAP_SECS,
        HOST,
        "Host CPU pressure",
        "主机 CPU 负载过高",
        "Host CPU averaged {cpuPercent}% over the last 5 minutes.",
        "最近 5 分钟主机 CPU 平均使用率 {cpuPercent}%。",
        Some("Check for runaway processes; sustained load slows request proxying."),
        Some("检查异常进程；持续高负载会拖慢请求转发。"),
    ),
    attention(
        "host_memory_pressure",
        METRIC_FLAP_SECS,
        HOST,
        "Host memory pressure",
        "主机内存不足",
        "Host memory usage reached {memoryUsagePercent}%.",
        "主机内存使用率已达 {memoryUsagePercent}%。",
        Some("Free memory or resize the host before the OOM killer picks a victim."),
        Some("释放内存或扩容，避免触发 OOM。"),
    ),
    attention(
        "host_disk_pressure",
        METRIC_FLAP_SECS,
        HOST,
        "Host disk pressure",
        "主机磁盘空间不足",
        "Primary disk usage reached {diskUsagePercent}%.",
        "主磁盘使用率已达 {diskUsagePercent}%。",
        Some("Prune logs and old metrics; a full disk stops the business database."),
        Some("清理日志与历史数据；磁盘写满会导致业务库不可用。"),
    ),
    // ---- Metrics: data path health.
    action(
        "route_lifecycle",
        NO_FLAP,
        ROUTER,
        "SSH route lifecycle mismatch",
        "SSH 路由生命周期不一致",
        "The proxy route table and SSH forwarding state disagree ({mismatches} mismatches).",
        "代理路由表与 SSH 转发状态不一致（{mismatches} 处）。",
        Some("Requests to affected Shares may be dropped; inspect recent tunnel churn."),
        Some("受影响的 Share 请求可能被丢弃，请检查最近的隧道变动。"),
    ),
    attention(
        "route_failover",
        METRIC_FLAP_SECS,
        LLM,
        "Model route retry forwards",
        "模型路由重试转发增多",
        "In approximately 10 minutes, {count} retry forwards started after failed attempts.",
        "最近约 10 分钟有 {count} 次失败后的实际重试转发。",
        Some("Inspect upstream errors. This count does not prove that fallback succeeded."),
        Some("请检查上游错误；该次数不代表备选已成功处理请求。"),
    ),
    record(
        "db_error",
        METRIC_FLAP_SECS,
        LOGS,
        "Router database errors",
        "Router 数据库错误",
        "{newErrors} new database errors (total {total}).",
        "新增 {newErrors} 个数据库错误（累计 {total}）。",
        Some("Check server logs for the failing statement."),
        Some("查看服务端日志定位失败的语句。"),
    ),
    action(
        "ssh_emfile",
        METRIC_FLAP_SECS,
        ROUTER,
        "File descriptor exhaustion on SSH listeners",
        "SSH 监听缺少可用文件描述符",
        "{newErrors} SSH listener operations failed due to file descriptor exhaustion in the sample.",
        "本次采样中，SSH 监听因文件描述符不足失败 {newErrors} 次。",
        Some(
            "Check the Router process file limit, incoming HTTP connections and system file usage.",
        ),
        Some("请查看 Router 进程的 FD 上限、入站 HTTP 连接数和系统文件表用量。"),
    ),
    record(
        "ssh_bridge_write_stall",
        METRIC_FLAP_SECS,
        ROUTER,
        "SSH bridge write progress stalled",
        "SSH 桥接写入停滞",
        "{newStalls} bridge writes stalled (total {total}).",
        "{newStalls} 次桥接写入停滞（累计 {total}）。",
        None,
        None,
    ),
    record(
        "ssh_channel_open_timeout",
        METRIC_FLAP_SECS,
        ROUTER,
        "SSH forwarded channel open timed out",
        "SSH 转发通道打开超时",
        "{newTimeouts} channel opens timed out (total {total}).",
        "{newTimeouts} 次通道打开超时（累计 {total}）。",
        None,
        None,
    ),
    record(
        "ssh_channel_open_session_error",
        METRIC_FLAP_SECS,
        ROUTER,
        "SSH session failed while opening a channel",
        "SSH 通道会话错误",
        "{newErrors} terminal session errors (total {total}).",
        "{newErrors} 次会话错误（累计 {total}）。",
        None,
        None,
    ),
    attention(
        "ssh_forward_capacity",
        METRIC_FLAP_SECS,
        ROUTER,
        "SSH forwarding capacity exhausted",
        "SSH 转发容量耗尽",
        "Forwarded connections were rejected at the limit ({total} rejections, {activeBridges} active bridges).",
        "转发连接达到上限被拒绝（累计 {total} 次，当前 {activeBridges} 条桥接）。",
        Some("Raise the forwarding limit or shed stale tunnels."),
        Some("提高转发上限或清理闲置隧道。"),
    ),
    record(
        "share_request_watchdog_release",
        METRIC_FLAP_SECS,
        ROUTER,
        "Share request leases were force-released",
        "Share 请求租约被强制释放",
        "{newReleases} requests exceeded their lifecycle deadline (total {total}).",
        "{newReleases} 个请求超过生命周期上限被回收（累计 {total}）。",
        None,
        None,
    ),
    record(
        "proxy_downstream_stall",
        METRIC_FLAP_SECS,
        ROUTER,
        "Proxy downstream delivery stalled",
        "代理下行投递停滞",
        "{newTimeouts} clients stopped consuming responses (total {total}).",
        "{newTimeouts} 个客户端停止消费响应（累计 {total}）。",
        None,
        None,
    ),
    attention(
        "llm_error_rate",
        METRIC_FLAP_SECS,
        LLM,
        "LLM request error rate",
        "LLM 请求错误率偏高",
        "Error rate reached {errorRate} at {rpm} requests/min.",
        "错误率达到 {errorRate}，当前每分钟 {rpm} 个请求。",
        Some("Inspect upstream provider health and recent Share runtime reports."),
        Some("检查上游供应商状态与最近的 Share 运行时上报。"),
    ),
    attention(
        crate::client_clock::KIND,
        NO_FLAP,
        CLIENTS,
        "Client online but unreachable",
        "Client 在线，但打不开",
        "{name} is sending heartbeats, but the Router hasn't been able to open its console for {duration}. Its Shares may not work.",
        "{name} 有心跳，但 Router 已经 {duration}打不开它的控制台，上面的 Share 可能也用不了。",
        Some("Restart tokenswitch-client on that machine. If that doesn't help, check its logs."),
        Some("重启那台机器上的 tokenswitch-client。还不行，就看它的日志。"),
    ),
    attention(
        crate::metrics::llm_held::KIND,
        5 * 60,
        LLM,
        "Replies arrive all at once",
        "回复攒到最后才一起出现",
        "Long replies on a Share arrive all at once.",
        "有份 Share 的长回复攒到最后才一起出现。",
        Some(
            "See if other Shares have it too. If they do, it is probably the upstream, so use another supplier for now. If only this one does, check that Client.",
        ),
        Some(
            "看看别的 Share 是不是也这样。都这样，多半是上游的问题，可以先换别的供应商。只有这一份，就检查那台 Client。",
        ),
    ),
    attention(
        "llm_target_failing",
        5 * 60,
        LLM,
        "Repeated model failures on a Share",
        "Share 上的模型连续失败",
        "A model keeps failing on a Share.",
        "一个 Share 上的模型连续失败。",
        Some(
            "Check the failure reasons for this Share in Metrics → LLM, then ask the seller to check the account.",
        ),
        Some("在「指标 → LLM」看这个 Share 的失败原因，再联系卖家检查账号。"),
    ),
    attention(
        "token_model_unavailable",
        5 * 60,
        TOKEN_ROUTES,
        "A model has no available seller",
        "有模型买不到",
        "In the last 10 minutes, no seller could take {refused} requests.",
        "最近 10 分钟，有 {refused} 次请求没有卖家可接。",
        Some("Open Token Market → Manage → Routes to see why each Share could not take orders."),
        Some("打开 Token 市场「管理 → 路由」，查看各 Share 为什么不能接单。"),
    ),
    action(
        crate::database_watch::KIND,
        NO_FLAP,
        ROUTER,
        "Main database not responding",
        "主数据库没有响应",
        "The main database has not responded since {since}. Sign-in, orders and most requests will stall.",
        "从 {since} 起，主数据库没有响应。登录、下单和大部分请求都会卡住。",
        Some(
            "Check server load first. If it is high, wait for it to drop. Otherwise, restart Router. It may take a minute or two to stop.",
        ),
        Some("先看服务器负载。负载很高就等它降下来。负载不高就重启 Router。停止可能要等一两分钟。"),
    ),
    action(
        crate::entry_health::KIND,
        NO_FLAP,
        ROUTER,
        "Public address unreachable",
        "公网地址打不开",
        "{address} has been unreachable since {since}. {reason}.",
        "从 {since} 起，{address} 打不开。{reason}。",
        None,
        None,
    ),
    action(
        crate::entry_health::PEER_KIND,
        NO_FLAP,
        ROUTER,
        "Another Router is unreachable",
        "另一台 Router 打不开",
        "{address} has been unreachable since {since}. {reason}. It may no longer be able to send alerts.",
        "从 {since} 起，{address} 打不开：{reason}。它自己可能已经发不出告警。",
        Some(
            "Sign in to that server and check whether the machine and the Router process are running. Start Router if it stopped. If you cannot reach the server, check your hosting provider’s console.",
        ),
        Some(
            "先登录那台服务器，看机器还在不在、Router 进程还在不在。进程没了就启动它。机器连不上，去服务商后台看。",
        ),
    ),
    action(
        "platform_email_failing",
        NO_FLAP,
        NOTIFICATIONS,
        "Platform email is failing",
        "平台邮件发不出去",
        "All {count} send attempts since {since} have failed. {reason} Sign-in codes and payment and refund receipts are affected.",
        "从 {since} 起连续 {count} 次发信失败。{reason}验证码登录和付款、退款回执都会受影响。",
        Some("After fixing it, send a test email from Notification settings."),
        Some("修好后，在通知设置里发一封测试邮件确认。"),
    ),
    record(
        "llm_rate_limit",
        METRIC_FLAP_SECS,
        LLM,
        "LLM rate limiting",
        "LLM 触发限流",
        "Rate limits hit {rateLimitPerMinute} per minute.",
        "限流达到每分钟 {rateLimitPerMinute} 次。",
        None,
        None,
    ),
    record(
        "client_metrics_unavailable",
        METRIC_FLAP_SECS,
        CLIENTS,
        "Client status metrics unavailable",
        "Client 状态指标不可用",
        "Router could not read the Client presence state.",
        "Router 无法读取 Client 在线状态。",
        None,
        None,
    ),
    // ---- Clock health.
    action(
        "router_clock_skew",
        METRIC_FLAP_SECS,
        HOST,
        "Router clock drift",
        "Router 时钟偏移",
        "Router clock is {direction} by {offsetSeconds}s.",
        "Router 时钟{directionZh} {offsetSeconds} 秒。",
        Some("Fix the host clock; signatures and payment verification depend on it."),
        Some("校准主机时钟；签名校验与支付核对都依赖准确时间。"),
    ),
    attention(
        "router_clock_assurance_lost",
        METRIC_FLAP_SECS,
        HOST,
        "Router clock assurance unavailable",
        "Router 时钟可信源不可用",
        "Only {validSources} of {totalSources} time sources answer.",
        "{totalSources} 个时间源中仅 {validSources} 个可用。",
        Some("Check outbound NTP/HTTPS reachability from the host."),
        Some("检查主机对外的 NTP/HTTPS 连通性。"),
    ),
    record(
        "router_ntp_unsynchronized",
        METRIC_FLAP_SECS,
        HOST,
        "Router NTP is not synchronized",
        "Router NTP 未同步",
        "External time is aligned, but the primary NTP guard is unavailable.",
        "外部时间目前对齐，但主 NTP 守护不可用。",
        None,
        None,
    ),
    // ---- Client presence (fired from store.rs presence watcher).
    attention(
        "client_offline",
        CLIENT_STABLE_SECS,
        NO_LINK,
        "Client offline",
        "Client 已离线",
        "Client {clientLabel} is confirmed offline.",
        "Client {clientLabel} 已确认离线。",
        Some("Check the host and restart tokenswitch-client if needed."),
        Some("检查主机状态，必要时重启 tokenswitch-client。"),
    ),
    record(
        "client_recovered",
        NO_FLAP,
        NO_LINK,
        "Client recovered",
        "Client 已恢复",
        "Client {clientLabel} is back online.",
        "Client {clientLabel} 已恢复在线。",
        None,
        None,
    ),
    attention(
        "client_shutdown_by_router_owner",
        NO_FLAP,
        NO_LINK,
        "Client shut down by the Router owner",
        "Client 已被 Router 所有者关闭",
        "The Router owner shut down Client {clientLabel}.",
        "Router 所有者关闭了 Client {clientLabel}。",
        Some("Run `tokenswitch-client resume` on the host to start it again."),
        Some("在主机上运行 `tokenswitch-client resume` 重新启动。"),
    ),
    attention(
        "client_delisted_by_router_owner",
        NO_FLAP,
        NO_LINK,
        "Client removed by the Router owner",
        "Router 所有者已下架 Client",
        "{clientLabel} was removed. Its address has been released. Local files were left intact.",
        "{clientLabel} 已下架，子域名已释放，服务器本地文件已保留。",
        None,
        None,
    ),
    record(
        "client_removed",
        NO_FLAP,
        NO_LINK,
        "Client monitoring ended",
        "Client 监控已结束",
        "Monitoring for {clientLabel} has ended.",
        "对 {clientLabel} 的监控已结束。",
        None,
        None,
    ),
    // ---- Market Owner signals (fired from market_notifications.rs).
    attention(
        "market_share_termination_finance_pending",
        NO_FLAP,
        FINANCE,
        "Share revoked; financial settlement requires review",
        "Share 已回收，财务结算待处理",
        "{summary}",
        "{summary}",
        Some("Open the finance desk and settle the terminated rental."),
        Some("打开财务工作台完成该退租的结算。"),
    ),
    action(
        "market_finance_critical_case",
        NO_FLAP,
        FINANCE,
        "Market finance reconciliation required",
        "市场财务需要人工核对",
        "{summary}",
        "{summary}",
        Some("Review the open reconciliation case before further payouts."),
        Some("在继续结算前处理未决的核对案例。"),
    ),
    action(
        "market_finance_audit_mismatch",
        NO_FLAP,
        FINANCE,
        "Market finance audit found mismatches",
        "市场财务审计发现不一致",
        "{summary}. {recovered} matched on the latest check.",
        "{openCases} 条未处理，{heldAccounts} 个账户被冻结。本次抽查有 {recovered} 条已对上。",
        Some("Select Recheck in Finance to close matching cases."),
        Some("在财务页点“重新核对”，关闭已对上的案例。"),
    ),
    action(
        "market_payment_secret_unreadable",
        NO_FLAP,
        PAYMENTS,
        "Payment channel secret cannot be decrypted",
        "支付渠道密钥无法解密",
        "{summary}",
        "{summaryZh}",
        Some("Re-enter the channel credentials; top-ups are blocked until then."),
        Some("重新录入渠道凭据；在此之前充值无法处理。"),
    ),
    action(
        "market_payment_channel_auth_failed",
        NO_FLAP,
        PAYMENTS,
        "Payment channel credentials or permissions rejected",
        "支付渠道凭据或权限被拒绝",
        "{summary}",
        "{summaryZh}",
        Some(
            "Check the credentials and permissions in payment settings. Re-enable the channel manually if it was stopped.",
        ),
        Some("请在支付设置里检查凭据和权限。渠道停用后需手动开回。"),
    ),
    action(
        "market_payment_channel_stopped",
        NO_FLAP,
        PAYMENTS,
        "Alipay has stopped accepting payments",
        "支付宝已停止收款",
        "{summary}",
        "{summaryZh}",
        Some(
            "Fix the issue and turn the channel back on in payment settings. Router will not reopen it automatically.",
        ),
        Some("修好后请到支付设置里手动开回。Router 不会自动开启。"),
    ),
    attention(
        "market_payment_channel_failing",
        NO_FLAP,
        PAYMENTS,
        "Repeated payment channel failures",
        "收款渠道连续失败",
        "{summary}",
        "{summaryZh}",
        Some(
            "Check the network and proxy first, then check gateway availability and receiving capacity.",
        ),
        Some("请先检查网络和代理，再检查网关和收款额度。"),
    ),
    action(
        "market_payment_fx_stale",
        NO_FLAP,
        PAYMENTS,
        "The USD/CNY exchange rate hasn't updated",
        "人民币汇率没有更新",
        "{summary}",
        "{summaryZh}",
        Some(
            "Check the USD/CNY rate source and network. Quotes resume when a fresh rate is available.",
        ),
        Some("请检查美元兑人民币汇率源和网络。汇率更新后会恢复报价。"),
    ),
    attention(
        "market_topup_reconcile_failing",
        NO_FLAP,
        FINANCE,
        "Top-up reconciliation keeps failing",
        "充值核对持续失败",
        "{summary}",
        "{summary}",
        Some("Check gateway reachability and recent top-up orders."),
        Some("检查支付网关连通性与近期充值订单。"),
    ),
    attention(
        "market_topup_payment_reported",
        NO_FLAP,
        FINANCE,
        "Buyer reported a payment",
        "买家说已付款",
        "A buyer reported a {channel} payment of {amount}.",
        "买家说已通过 {channel} 付了 {amount}。",
        Some("Check the receipt against the order before crediting."),
        Some("先对照充值单核对收款记录。"),
    ),
    attention(
        "market_topup_review_stale",
        NO_FLAP,
        FINANCE,
        "Top-ups need owner review",
        "有充值等待人工核对",
        "{summary}",
        "{summary}",
        Some("Buyers are waiting; review the pending top-ups."),
        Some("买家正在等待，请核对挂起的充值。"),
    ),
    attention(
        "market_gateway_identity_conflict",
        NO_FLAP,
        PAYMENTS,
        "Payment gateway identity conflict",
        "支付网关身份冲突",
        "{summary}",
        "{summary}",
        Some("Verify the merchant account bound to this Router."),
        Some("确认绑定到本 Router 的商户账号。"),
    ),
    attention(
        "market_gateway_orphan_paid_order",
        NO_FLAP,
        FINANCE,
        "Paid gateway order without Router top-up",
        "网关已付款但无对应充值单",
        "{summary}",
        "{summary}",
        Some("Credit or refund the orphan order from the finance desk."),
        Some("在财务工作台为该订单补账或退款。"),
    ),
    attention(
        "market_binance_possible_refund",
        NO_FLAP,
        FINANCE,
        "Possible Binance Pay refund",
        "可能退了一笔币安充值",
        "Check the outgoing payment before reversing top-up {orderId}.",
        "请核对后冲正。充值单 {orderId}。",
        None,
        None,
    ),
    attention(
        "market_gateway_external_refund",
        NO_FLAP,
        FINANCE,
        "Merchant recorded a gateway refund",
        "商户侧记录了网关退款",
        "{summary}",
        "{summary}",
        Some("Confirm the refund matches a Router reversal."),
        Some("确认该退款与 Router 冲正记录一致。"),
    ),
    action(
        "market_duplicate_external_reference",
        NO_FLAP,
        FINANCE,
        "Duplicate external transfer reference",
        "外部转账流水号重复",
        "{summary}",
        "{summary}",
        Some("Possible double-credit; freeze the affected wallet entries."),
        Some("可能重复入账，请冻结相关钱包记录。"),
    ),
    record(
        "market_channel_promoted_live",
        NO_FLAP,
        PAYMENTS,
        "Payment channel promoted to live",
        "支付渠道已上线",
        "{summary}",
        "{summary}",
        None,
        None,
    ),
    record(
        "market_refund_requested",
        NO_FLAP,
        FINANCE,
        "Buyer balance refund requested",
        "买家申请余额退款",
        "{summary}",
        "{summary}",
        Some("Review the refund request in the finance desk."),
        Some("在财务工作台处理退款申请。"),
    ),
    record(
        "market_dispute_opened",
        NO_FLAP,
        DISPUTES,
        "Service dispute opened",
        "新服务争议",
        "{summary}",
        "{summary}",
        Some("Respond before the dispute deadline."),
        Some("请在争议截止前响应。"),
    ),
    attention(
        "market_voucher_dispute",
        NO_FLAP,
        VOUCHERS,
        "Voucher payment needs review",
        "卡密付款需要复核",
        "A voucher order needs a payment check.",
        "有一笔卡密订单需要核对付款。",
        Some("Review the order and payment evidence in the finance desk."),
        Some("请在财务工作台核对订单及付款凭证。"),
    ),
    action(
        "market_token_source_review_requested",
        NO_FLAP,
        TOKEN_SOURCES,
        "Custom source review requested",
        "有新的自定义来源核验申请",
        "{summary}",
        "{summary}",
        Some("Open Token Market settings and review the custom source queue."),
        Some("请打开 Token 市场设置，处理自定义来源核验队列。"),
    ),
    attention(
        "market_token_review_due",
        NO_FLAP,
        TOKEN_RISK,
        "Token Market review due",
        "Token 市场订单需复核",
        "An item in the Token Market risk queue needs review.",
        "Token 市场有一项风控记录待复核。",
        Some("Open Token Market risk management."),
        Some("请在 Token 市场风控队列中查看。"),
    ),
    attention(
        "market_token_dispute",
        NO_FLAP,
        TOKEN_CLAIMS,
        "Token Market order disputed by its buyer",
        "Token 市场买家申请复核订单",
        "A buyer's Token order claim needs your decision.",
        "有一笔 Token 订单申诉等你裁决。",
        Some(
            "Refund the order or dismiss the claim. The seller's payout stays on hold until then.",
        ),
        Some("请决定退款或驳回。裁决前这笔钱不会付给卖家。"),
    ),
    action(
        "market_token_usage_rejected",
        NO_FLAP,
        TOKEN_AUDIT,
        "Token Market seller reported impossible usage",
        "Token 市场卖家上报的用量超出合理范围",
        "Order {orderId} was not charged and its Share is suspended.",
        "订单 {orderId} 未扣款，对应 Share 已停止接单。",
        Some(
            "Open Token Market > Manage. Compare the reported usage in the audit, then unblock the Share under Risk if it is legitimate.",
        ),
        Some("请在 Token 市场「管理 → 审计」核对上报用量，确认无误后在「风控」中恢复。"),
    ),
    attention(
        "market_share_daily_claim",
        NO_FLAP,
        SHARE_CLAIMS,
        "Daily quota day disputed by its buyer",
        "买家对每日额度的某一天提出申诉",
        "A daily quota claim needs your decision.",
        "有一笔每日额度申诉等你裁决。",
        Some("Refund the day or reject the claim; its income stays locked until then."),
        Some("请决定退款或驳回，处理前该日收益不会发给卖家。"),
    ),
    attention(
        "market_share_daily_control_failed",
        NO_FLAP,
        NO_LINK,
        "A Client refused a daily quota change",
        "Client 拒绝了每日额度变更",
        "Share {shareId}: {purpose} ({error})",
        "Share {shareId}：{purpose}（{error}）",
        Some("The Router tries again every 10 minutes. Check the Client if this persists."),
        Some("Router 每 10 分钟自动重试；若持续出现，请检查该 Client。"),
    ),
    attention(
        "market_share_usage_high",
        NO_FLAP,
        SHARE,
        "High reported Share usage",
        "Share 上报用量偏高",
        "Share {source} · {model} reported {reported} tokens. Router estimated {counted}.",
        "Share {source} · {model} 上报 {reported} 个 Token，Router 估算约 {counted} 个。",
        Some("Check the upstream records. Estimates do not affect billing."),
        Some("请核对上游记录。估算不用于计费。"),
    ),
    attention(
        "market_share_daily_usage_conflict",
        NO_FLAP,
        SHARE,
        "Daily quota usage needs a look",
        "每日额度用量需要核对",
        "Share {shareId}, day {day}: {summary}",
        "Share {shareId}，第 {day} 天：{summary}",
        Some("Compare the Client's statement with its request logs before deciding any claim."),
        Some("处理申诉前，请对照该 Client 的请求日志核对用量。"),
    ),
    attention(
        "market_share_daily_private_use",
        NO_FLAP,
        SHARE,
        "A rented account may be used by its seller",
        "整租账号疑似被卖家私用",
        "Share {shareId}: {percent}% of the provider's window is not explained by metered requests",
        "Share {shareId}：官方已用比例中有 {percent}% 找不到对应的请求",
        Some(
            "Ask the seller, then confirm or ignore it under Share Market, Manage. A confirmation lets the buyer leave with a refund.",
        ),
        Some("请先问卖家，再到「Share 市场 → 管理」确认或忽略。确认后买家可以退出并退款。"),
    ),
    attention(
        "market_client_compensation_dispute",
        NO_FLAP,
        TERMINATIONS,
        "Client termination compensation needs review",
        "Client 退租补偿需要复核",
        "A Client rental compensation claim needs your decision.",
        "有一笔 Client 退租补偿等你裁决。",
        Some("Decide the compensation claim before it goes overdue."),
        Some("在逾期前裁决补偿申诉。"),
    ),
    attention(
        "market_client_compensation_dispute_overdue",
        NO_FLAP,
        TERMINATIONS,
        "Client termination compensation decision is overdue",
        "Client 退租补偿裁决已逾期",
        "A Client rental compensation claim is past its decision deadline.",
        "有一笔 Client 退租补偿已过裁决期限。",
        Some("Rule now; the renter's funds are frozen while undecided."),
        Some("请立即裁决；未决期间租用方资金处于冻结状态。"),
    ),
    action(
        "market_wallet_contract_reconcile_failed",
        NO_FLAP,
        FINANCE,
        "Rental billing is stuck and needs review",
        "租用计费卡住，需要人工核对",
        "{summary}",
        "{summary}",
        Some("The rental keeps serving unbilled until its contract is repaired."),
        Some("合约修复前该租用会继续免计费服务。"),
    ),
    attention(
        "market_client_cleanup_finalization_failed",
        NO_FLAP,
        FINANCE,
        "Client is clean but financial finalization needs review",
        "Client 已清理但财务收尾待复核",
        "{summary}",
        "{summary}",
        Some("Re-run finalization from the client market console."),
        Some("在 Client 市场控制台重试收尾。"),
    ),
    attention(
        "market_earning_hold_legacy",
        NO_FLAP,
        ACCOUNTS,
        "Earnings hold needs review",
        "收益冻结需要复核",
        "{summary}",
        "{summary}",
        Some("Release or escalate the held earning lot."),
        Some("解冻或升级处理该笔冻结收益。"),
    ),
    attention(
        "market_earning_unlock_failed",
        NO_FLAP,
        ACCOUNTS,
        "Provider earning lot failed to unlock",
        "Provider 收益解冻失败",
        "{summary}",
        "{summary}",
        Some("Retry the unlock; the Provider cannot spend these funds."),
        Some("重试解冻；该笔资金目前不可用。"),
    ),
    attention(
        "market_service_notice_circuit",
        NO_FLAP,
        NOTIFICATIONS,
        "Service notification safety policy activated",
        "服务通知安全策略已触发",
        "{summary}",
        "{summary}",
        Some("Outbound user notifications are paused; check the diagnostics panel."),
        Some("用户外发通知已暂停，请查看诊断面板。"),
    ),
    // ---- Share control plane (share_market.rs).
    action(
        "share_control_dead_letter",
        NO_FLAP,
        ROUTER,
        "Share control operation exhausted retries",
        "Share 控制操作重试耗尽",
        "Share {shareId} control operation failed repeatedly and was parked.",
        "Share {shareId} 的控制操作多次失败，已进入死信。",
        Some("Inspect the dead letter queue; renters may keep stale access until resolved."),
        Some("检查死信队列；处理前租用方可能保留过期权限。"),
    ),
    action(
        "share_grant_contract_violation",
        NO_FLAP,
        NO_LINK,
        "Share grant violated the rental contract",
        "Share 授权违反租约",
        "Share {shareId} applied an invalid entitlement; automatic revocation was queued.",
        "Share {shareId} 下发了非法授权，已自动排队回收。",
        Some("Review the Server's share descriptor sync for tampering or bugs."),
        Some("检查该 Server 的 descriptor 同步是否异常。"),
    ),
];

/// Look up a registered kind. Operator alert conditions and owner signals use
/// a `market_`-prefixed or bare kind string; both spellings resolve here.
pub fn describe(kind: &str) -> Option<&'static NoticeKind> {
    if let Some(entry) = KINDS.iter().find(|entry| entry.kind == kind) {
        return Some(entry);
    }
    KINDS
        .iter()
        .find(|entry| entry.kind.strip_prefix("market_") == Some(kind))
}

/// Only open market alerts bypass the incident page. Keep the destinations
/// and ID validation in the same registry used by Metrics.
pub(crate) fn market_alert_path(
    kind: &str,
    state: &str,
    entity: &str,
    id: Option<&str>,
    facts: &serde_json::Value,
) -> Option<String> {
    if state == "resolved" || !kind.starts_with("market_") {
        return None;
    }
    Some(describe(kind)?.alert_link(entity, id, facts)?.href)
}

/// The level of a kind; unregistered kinds default to `Record` for the
/// in-app center (never paged) so an oversight fails quiet, not loud — while
/// `severity_for` below is strict for the operator pipeline.
pub fn level_for(kind: &str) -> NoticeLevel {
    describe(kind)
        .map(|entry| entry.level)
        .unwrap_or(NoticeLevel::Record)
}

/// Service failures and resource pressure can escalate within one incident.
pub fn alert_level(kind: &str, severity: &str) -> NoticeLevel {
    if severity == "critical"
        && matches!(
            kind,
            "llm_error_rate"
                | "fd_pressure"
                | "host_disk_pressure"
                | "host_memory_pressure"
                | "router_unexpected_exit"
        )
    {
        NoticeLevel::Action
    } else {
        level_for(kind)
    }
}

/// A sustained outage during repeated disconnects needs attention even on
/// channels that only page for action. Subsequent observations stay quiet.
pub(crate) fn delivery_level(kind: &str, severity: &str, facts: &serde_json::Value) -> NoticeLevel {
    if kind == "client_offline" && facts["presenceEvent"] == "long" {
        NoticeLevel::Action
    } else {
        alert_level(kind, severity)
    }
}

pub fn flap_suppress_secs_for(kind: &str) -> i64 {
    describe(kind)
        .map(|entry| entry.flap_suppress_secs)
        .unwrap_or(NO_FLAP)
}

/// Replace `{field}` placeholders in a template from a fact bag. Unknown
/// fields render empty so a template never leaks raw braces to a phone.
pub fn fill(template: &str, facts: &serde_json::Value) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                out.push_str(&fact_string(facts, key));
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Read a fact as a display string. Numbers are formatted for humans:
/// ratios named `*Rate`/`*Percent` render as percents, large byte counts stay
/// raw (the producer formats those), everything else uses plain display.
fn fact_string(facts: &serde_json::Value, key: &str) -> String {
    let Some(value) = facts.get(key) else {
        return String::new();
    };
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => {
            if let Some(float) = number.as_f64() {
                if key.ends_with("Rate") && (0.0..=1.0).contains(&float) {
                    return format!("{:.0}%", float * 100.0);
                }
                if key.ends_with("Percent") {
                    return format!("{float:.0}");
                }
                if float.fract() == 0.0 {
                    return format!("{}", float as i64);
                }
                return format!("{float:.2}");
            }
            number.to_string()
        }
        serde_json::Value::Bool(flag) => flag.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_local_destination_or_an_explicit_exemption() {
        for entry in KINDS {
            let link = entry.alert_link(
                "topup",
                Some("//other.test"),
                &serde_json::json!({"orderId": "https://other.test"}),
            );
            if matches!(
                entry.kind,
                "topup_review_required"
                    | "topup_payment_not_found"
                    | "topup_credited_received"
                    | "topup_refunded"
                    | "topup_reversed"
                    | "topup_duplicate_payment"
                    | "client_offline"
                    | "client_recovered"
                    | "client_shutdown_by_router_owner"
                    | "client_delisted_by_router_owner"
                    | "client_removed"
                    | "market_share_daily_control_failed"
                    | "share_grant_contract_violation"
            ) {
                assert!(link.is_none(), "{}", entry.kind);
            } else {
                let link = link.unwrap_or_else(|| panic!("missing destination: {}", entry.kind));
                assert!(
                    link.href.starts_with('/')
                        && !link.href.contains("//")
                        && !link.href.contains("other.test")
                );
                assert!(link.label_key.starts_with("metrics.alerts.open"));
            }
        }
        let facts = serde_json::json!({});
        let topup = describe("topup_review_stale").unwrap();
        let path = |id| topup.alert_link("topup", Some(id), &facts).unwrap().href;
        assert_eq!(path("order-7"), format!("{CASES_PATH}&topup=order-7"));
        for id in ["x&view=accounts", "x#fragment", "x%2f", "x?y", ""] {
            assert_eq!(path(id), CASES_PATH);
        }
        let voucher = describe("voucher_dispute").unwrap();
        let path = |id| {
            voucher
                .alert_link("voucher_order", Some(id), &facts)
                .unwrap()
                .href
        };
        assert!(!path("../evil").contains("voucherOrder"));
        let id = "b".repeat(48);
        assert!(path(&id).ends_with(&format!("&voucherOrder={id}")));
        let reported = describe("topup_payment_reported").unwrap();
        for (gateway, href, label) in [
            (
                "perpay",
                "/settings/?section=payment_channels&perpayOrder=o-1#perpay",
                "metrics.alerts.openPayments",
            ),
            (
                "dujiaopay",
                "/operations/?section=finance&view=cases&topup=o-1#market-finance-topup-recovery",
                "metrics.alerts.openFinance",
            ),
        ] {
            let facts = serde_json::json!({"orderId": "o-1", "gatewayKind": gateway});
            let link = reported.alert_link("topup", Some("o-1"), &facts).unwrap();
            assert_eq!((link.href.as_str(), link.label_key), (href, label));
        }
    }

    #[test]
    fn kinds_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for entry in KINDS {
            assert!(seen.insert(entry.kind), "duplicate kind {}", entry.kind);
        }
    }

    #[test]
    fn legacy_severity_maps_onto_levels() {
        assert_eq!(NoticeLevel::parse("critical"), NoticeLevel::Action);
        assert_eq!(NoticeLevel::parse("warning"), NoticeLevel::Attention);
        assert_eq!(NoticeLevel::parse("info"), NoticeLevel::Record);
        assert_eq!(NoticeLevel::parse("action"), NoticeLevel::Action);
        assert_eq!(NoticeLevel::parse("garbage"), NoticeLevel::Action);
    }

    #[test]
    fn level_orders_record_below_action() {
        assert!(NoticeLevel::Action.meets(NoticeLevel::Attention));
        assert!(!NoticeLevel::Record.meets(NoticeLevel::Attention));
    }

    #[test]
    fn every_metrics_and_clock_kind_is_registered() {
        for kind in [
            "router_unexpected_exit",
            "router_task_stopped",
            "router_entry_unreachable",
            "client_entry_failing",
            "router_peer_down",
            "router_database_stuck",
            "database_backup_stale",
            "database_backup_offsite_stale",
            "fd_pressure",
            "host_cpu_pressure",
            "host_memory_pressure",
            "host_disk_pressure",
            "route_lifecycle",
            "route_failover",
            "db_error",
            "ssh_emfile",
            "ssh_bridge_write_stall",
            "ssh_channel_open_timeout",
            "ssh_channel_open_session_error",
            "ssh_forward_capacity",
            "share_request_watchdog_release",
            "proxy_downstream_stall",
            "llm_error_rate",
            "llm_target_failing",
            "llm_replies_held",
            "token_model_unavailable",
            "platform_email_failing",
            "llm_rate_limit",
            "client_metrics_unavailable",
            "router_clock_skew",
            "router_clock_assurance_lost",
            "router_ntp_unsynchronized",
        ] {
            assert!(describe(kind).is_some(), "unregistered metrics kind {kind}");
        }
    }

    #[test]
    fn every_market_owner_signal_is_registered() {
        for kind in [
            "share_termination_finance_pending",
            "finance_critical_case",
            "finance_audit_mismatch",
            "payment_secret_unreadable",
            "payment_channel_auth_failed",
            "payment_channel_stopped",
            "payment_channel_failing",
            "payment_fx_stale",
            "topup_reconcile_failing",
            "topup_review_stale",
            "topup_payment_reported",
            "gateway_identity_conflict",
            "gateway_orphan_paid_order",
            "gateway_external_refund",
            "binance_possible_refund",
            "duplicate_external_reference",
            "channel_promoted_live",
            "refund_requested",
            "dispute_opened",
            "voucher_dispute",
            "token_dispute",
            "token_usage_rejected",
            "share_usage_high",
            "client_compensation_dispute",
            "client_compensation_dispute_overdue",
            "client_cleanup_finalization_failed",
            "wallet_contract_reconcile_failed",
            "earning_hold_legacy",
            "earning_unlock_failed",
            "service_notice_circuit",
        ] {
            assert!(
                describe(&format!("market_{kind}")).is_some(),
                "unregistered owner signal {kind}"
            );
        }
    }

    #[test]
    fn fill_formats_rates_and_percents() {
        let facts = serde_json::json!({"errorRate": 0.32, "rpm": 18.0, "summary": "三笔订单"});
        assert_eq!(fill("rate {errorRate} at {rpm}", &facts), "rate 32% at 18");
        assert_eq!(fill("{summary}", &facts), "三笔订单");
        assert_eq!(fill("[{missing}]", &facts), "[]");
    }

    #[test]
    fn route_failover_copy_is_aggregated_bilingual_and_flap_suppressed() {
        let kind = describe("route_failover").unwrap();
        assert_eq!(kind.flap_suppress_secs, METRIC_FLAP_SECS);
        let facts = serde_json::json!({"count": 20, "windowSeconds": 600});
        for copy in [kind.copy.summary_en, kind.copy.summary_zh] {
            let rendered = fill(copy, &facts);
            assert!(rendered.contains("20"));
            assert!(!rendered.contains('{'));
        }
        assert!(kind.copy.action_en.unwrap().contains("does not prove"));
        assert!(kind.copy.action_zh.unwrap().contains("不代表"));
    }

    #[test]
    fn fill_leaves_unbalanced_braces_literal() {
        let facts = serde_json::json!({});
        assert_eq!(fill("a { b", &facts), "a { b");
    }
}
