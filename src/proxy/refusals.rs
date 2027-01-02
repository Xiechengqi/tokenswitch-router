//! Buyer-facing Share errors. Keep the original responses through capture,
//! failover and overflow. Only the final refusal gets a market link.
use super::*;
use crate::share_daily::usage::{Account, AccountReason};
use axum::http::{Method, request::Parts};
use serde_json::json;

mod lookup;
mod market;
mod upstream;
use lookup::Facts;
pub(crate) use upstream::LimitCache;
pub(super) use upstream::busy_limit;

pub(super) const RETRY_SOON: Duration = Duration::from_secs(60);
/// Most tunnels return within a minute. After this long without one, a tool
/// that retries every five seconds only hides the reason from its user.
const GONE: Duration = Duration::from_secs(120);

const MARKET: &str = "/share-market/";
const MINE: &str = "/share-market/?view=mine";
const LIMITS: &str = "/?limits=";
const TIMEOUT: &str = "share_response_timeout";
const UNCONFIGURED: &str = "user_model_route_not_configured";

#[derive(Default)]
enum QuotaUser {
    Owner,
    Invited,
    Subscriber,
    #[default]
    Other,
}

impl QuotaUser {
    fn copy(&self, en: &str, zh: &str, reset: Option<i64>, now: i64) -> (String, String) {
        let mut en = format!("{en} has reached its quota.");
        let mut zh = format!("{zh} 的额度已用完");
        if let Some(at) = reset.and_then(DateTime::from_timestamp_millis) {
            let time = at.format("%Y-%m-%d %H:%M UTC");
            en.push_str(&format!(" It resets on {time}"));
            zh.push_str(&format!("，{time} 重置"));
            let left = at.timestamp_millis() - now;
            if left >= lookup::DAY {
                let (days, hours) = (left / lookup::DAY, left / 3_600_000 % 24);
                en.push_str(&format!(" (in {days}d {hours}h)"));
                zh.push_str(&format!("（还有 {days} 天 {hours} 小时）"));
            } else if left > 0 {
                let minutes = (left + 59_999) / 60_000;
                let (hours, mins) = (minutes / 60, minutes % 60);
                en.push_str(&format!(" (in {hours}h {mins}m)"));
                zh.push_str(&format!("（还有 {hours} 小时 {mins} 分）"));
            }
            en.push('.');
        }
        let (action, next) = match self {
            Self::Owner => (
                "You set this limit and can raise it.",
                "这是你给自己设的上限，可以调高",
            ),
            Self::Invited => (
                "Ask the owner if you need more.",
                "需要更多额度，请联系主人",
            ),
            _ => ("View status.", "查看状态"),
        };
        (format!("{en} {action}"), format!("{zh}。{next}"))
    }
}

#[derive(Default)]
enum Refusal {
    Ended(i64),
    TrialEnded,
    Mismatch(String),
    Rented,
    #[default]
    NotPurchased,
    Quota(Option<i64>),
    Account(Account),
    Offline(bool),
    Timeout(Duration),
    Unknown,
    NoRoute(usize),
    Tools,
    Limited(Option<i64>),
    Unavailable,
}

/// Every Codex request offers web search unless its config turns it off, so a
/// buyer who set Codex up by hand meets this on the first call.
const TOOLS: &str = "SHARE_CAPABILITY_DISABLED";

fn label(app: &str) -> &'static str {
    match app {
        "claude" => "Claude",
        "gemini" => "Gemini",
        _ => "Codex",
    }
}

fn encoded(id: &str) -> String {
    url::form_urlencoded::byte_serialize(id.as_bytes()).collect()
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Language {
    English,
    Chinese,
    #[default]
    Both,
}

impl Language {
    pub(crate) fn from(value: Option<&HeaderValue>) -> Self {
        if chinese(value) {
            Self::Chinese
        } else if value
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.get(..2))
            .is_some_and(|s| s.eq_ignore_ascii_case("en"))
        {
            Self::English
        } else {
            Self::Both
        }
    }

    fn message(self, en: String, zh: String, url: &str) -> String {
        match self {
            Self::English => format!("{en} {url}"),
            Self::Chinese => format!("{zh}：{url}"),
            Self::Both => format!("{en} {zh}：{url}"),
        }
    }

    pub(crate) fn text(self, en: String, zh: String) -> String {
        match self {
            Self::English => en,
            Self::Chinese => zh,
            Self::Both => format!("{en} {zh}"),
        }
    }
}

fn unsupported_path_text(parts: &Parts, entry: String, en_owner: &str, zh_owner: &str) -> String {
    let path: String = parts.uri.path().chars().take(80).collect();
    Language::from(parts.headers.get(header::ACCEPT_LANGUAGE)).text(
        format!("{en_owner} has no address {path}. Set your tool's base URL to {entry}, or {entry}/v1 if the tool doesn't add /v1 itself."),
        format!("{zh_owner}没有 {path} 这个地址。工具里的地址填 {entry}，工具不会自己加 /v1 的，填 {entry}/v1"),
    )
}

pub(super) fn unsupported_path(config: &Config, parts: &Parts) -> String {
    unsupported_path_text(parts, config.tunnel_url("api"), "The gateway", "网关")
}

pub(super) fn direct_share_unsupported_path(
    config: &Config,
    parts: &Parts,
    subdomain: &str,
) -> String {
    unsupported_path_text(
        parts,
        config.tunnel_url(subdomain),
        "This Share",
        // The trailing space separates “Share” from “没有” while “网关没有” stays unspaced.
        "这份 Share ",
    )
}

fn status_link(id: &str, facts: &Facts, multiple: bool) -> String {
    if facts.subscription.is_none()
        && matches!(facts.quota_user, QuotaUser::Owner | QuotaUser::Invited)
        && crate::market_notifications::safe_share_id(id)
    {
        if multiple {
            return "/".into();
        }
        return format!("/?focusKind=share&focusId={}", encoded(id));
    }
    MINE.into()
}

impl Refusal {
    fn code(&self) -> &'static str {
        match self {
            Self::Ended(_) => "share_subscription_ended",
            Self::TrialEnded => "share_trial_ended",
            Self::Mismatch(_) => "share_app_mismatch",
            Self::Rented => crate::share_daily::whole::RENTED,
            Self::NotPurchased => "share_not_purchased",
            Self::Quota(_) => overflow::CODE,
            Self::Account(a) if a.reason == AccountReason::Login => overflow::ACCOUNT_UNAVAILABLE,
            Self::Account(_) => overflow::ACCOUNT,
            Self::Offline(_) => overflow::OFFLINE,
            Self::Timeout(_) => TIMEOUT,
            Self::Unknown => "share_address_unknown",
            Self::NoRoute(_) => UNCONFIGURED,
            Self::Tools => TOOLS,
            Self::Limited(_) | Self::Unavailable => "user_model_route_target_unavailable",
        }
    }

    fn link(&self, id: &str, facts: &Facts) -> String {
        match self {
            Self::Ended(_) | Self::TrialEnded | Self::NotPurchased if facts.listed => {
                format!("{MARKET}?focus={}", encoded(id))
            }
            Self::Unknown => MINE.into(),
            Self::Mismatch(_)
            | Self::Tools
            | Self::Timeout(_)
            | Self::Limited(_)
            | Self::Unavailable => status_link(id, facts, false),
            Self::Account(_) => match (&facts.subscription, facts.daily) {
                (Some(id), Some(_)) => format!("{MINE}&daily={}&adjust=overflow", encoded(id)),
                _ => status_link(id, facts, false),
            },
            Self::Quota(_)
                if facts.daily.is_none()
                    && matches!(facts.quota_user, QuotaUser::Owner | QuotaUser::Invited)
                    && crate::market_notifications::safe_share_id(id) =>
            {
                format!("{LIMITS}{}", encoded(id))
            }
            Self::Offline(_) if facts.own => status_link(id, facts, false),
            Self::Offline(true) | Self::Quota(_) => facts.subscription.as_deref().map_or_else(
                || status_link(id, facts, false),
                |id| format!("{MINE}&daily={}", encoded(id)),
            ),
            Self::NoRoute(count) if *count > 0 => "/gateway/".into(),
            _ => MARKET.into(),
        }
    }

    fn copy(&self, facts: &Facts, app: &str, now: i64, replacing: bool) -> (String, String) {
        let (en, zh) = facts
            .name
            .as_deref()
            .map(|s| (s, s))
            .unwrap_or(("This Share", "这份 Share"));
        let app = if app.is_empty() { "" } else { label(app) };
        match self {
            Self::Ended(ms) => {
                let date = DateTime::from_timestamp_millis(*ms).unwrap_or_default().format("%Y-%m-%d UTC").to_string();
                (format!("Your subscription to {en} ended on {date}. Renew or choose another Share."),format!("{zh} 的订阅已于 {date} 结束。续订或换一份"))
            }
            Self::TrialEnded => (format!("Your trial of {en} has ended. Buy a subscription."),format!("{zh} 的试用已结束。购买")),
            Self::Mismatch(supported) if app.is_empty() => (format!("{en} only supports the {supported} API, not this address. Check the setup instructions."),format!("{zh} 只支持 {supported} 接口，不支持这个请求地址。查看接入方法")),
            Self::Mismatch(supported) => (format!("{en} only supports the {supported} API. This request uses {app}. Check the setup instructions."),format!("{zh} 只支持 {supported} 接口，这次请求用的是 {app} 接口。查看接入方法")),
            Self::Rented => (format!("{en} is rented out exclusively. Choose another Share."),format!("{zh} 目前被整租，暂时不能使用。其他 Share")),
            Self::NotPurchased if facts.listed => (format!("You don't have access to {en}. View and buy this Share."),format!("你没有 {zh} 的使用权。查看并购买")),
            Self::NotPurchased => ("You don't have access to this Share. Browse Shares.".into(),"你没有这份 Share 的使用权。查看其他 Share".into()),
            Self::Quota(reset) => {
                let Some(q) = facts.daily else {
                    return facts.quota_user.copy(en, zh, *reset, now);
                };
                let mut en = format!("You've used today's ${q} quota for {en}.");
                let mut zh = format!("{zh} 今天的 ${q} 额度已用完");
                if let Some(at) = reset.and_then(DateTime::from_timestamp_millis) {
                    let minutes = ((at.timestamp_millis() - now).max(0) + 59_999) / 60_000;
                    let (hours, mins) = (minutes / 60, minutes % 60);
                    let time = at.format("%H:%M UTC");
                    en.push_str(&format!(" It resets at {time} (in {hours}h {mins}m)."));
                    zh.push_str(&format!("，{time} 重置（还有 {hours} 小时 {mins} 分）"));
                }
                en.push_str(" Increase your quota now.");
                zh.push_str("。立即扩容");
                (en, zh)
            }
            Self::Account(limit) => {
                let (mut en, mut zh) = match limit.reason {
                    AccountReason::Login => (
                        format!("The seller's account for {en} is temporarily unavailable. Your key and settings are fine."),
                        format!("{zh} 的卖家账号暂时不可用，你的 Key 和设置没问题"),
                    ),
                    AccountReason::Limit => (format!("The seller's account for {en} hit its official limit."), format!("{zh} 的卖家账号官方限额用完")),
                };
                if let Some(at) = limit.reset.and_then(DateTime::from_timestamp_millis) {
                    let time = at.format("%Y-%m-%d %H:%M UTC");
                    en.push_str(&format!(" Service should resume at {time}."));
                    zh.push_str(&format!("，预计 {time} 恢复"));
                } else if limit.reason == AccountReason::Limit {
                    en.push_str(" The upstream gave no reset time.");
                    zh.push_str("。上游没说什么时候恢复");
                }
                if facts.daily.is_some() {
                    en.push_str(" You'll be refunded for downtime.");
                    zh.push_str("。停用期间按时长退款");
                    if limit.offer {
                        en.push_str(" Turn on pay-as-you-go to keep your program running.");
                        zh.push_str("。打开「按量继续」，程序就不会停");
                    }
                }
                if replacing {
                    zh.push('。');
                }
                (en, zh)
            }
            Self::Limited(at) => {
                let mut en = format!("The account for {en} hit its official limit.");
                let mut zh = format!("{zh} 的账号官方限额用完");
                if let Some(at) = at.and_then(DateTime::from_timestamp_millis) {
                    let time = at.format("%Y-%m-%d %H:%M UTC");
                    en.push_str(&format!(" Service should resume at {time}."));
                    zh.push_str(&format!("，预计 {time} 恢复"));
                }
                zh.push('。');
                if !replacing {
                    en.push_str(" Check its status.");
                    zh.push_str("查看状态");
                }
                (en, zh)
            }
            Self::Timeout(wait) => {
                let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() != 0);
                let (n, unit, zh_unit) = if seconds > 0 && *wait == Duration::from_secs(seconds / 60 * 60) {
                    (seconds / 60, "minute", "分钟")
                } else {
                    (seconds, "second", "秒")
                };
                let plural = if n == 1 { "" } else { "s" };
                (format!("{en} didn't respond within {n} {unit}{plural}. This request may still use quota. Try again later or use another Share."),
                 format!("{zh} 等了 {n} {zh_unit}没有回应，这次可能已经产生用量。稍后再试或换一份"))
            }
            Self::Offline(_) if facts.own => {
                let (mut en, mut zh) = ("Your own device running this Share is offline.".to_string(), "你自己的设备断线了，这份 Share 连不上。".to_string());
                if !replacing {
                    en.push_str(" Start TokenSwitch Client on it, or check its status.");
                    zh.push_str("请在那台机器上启动 TokenSwitch Client，或查看状态");
                }
                (en, zh)
            }
            Self::Offline(refund) => {
                let (en,zh) = if *refund {(" You'll be refunded by the minute during the outage.", "，断线期间按分钟退款")} else {("","")};
                let (mut en, mut zh) = (format!("The seller's device is offline.{en}"), format!("卖家的设备断线了{zh}。"));
                if !replacing {
                    en.push_str(" Choose another Share or check its status.");
                    zh.push_str("换一份或查看状态");
                }
                (en, zh)
            }
            Self::Unknown => ("The address may be wrong or the seller may have deleted this Share. View your Shares.".into(),"这个地址没有对应的 Share，可能写错了，或卖家已删除。你的 Share".into()),
            Self::NoRoute(0) => (format!("You have no available {app} Share. Buy one."),format!("你没有可用的 {app} Share。购买")),
            Self::NoRoute(count) => (format!("No matching rule. Set up a gateway rule for your eligible Shares ({count}) at"),format!("没有匹配的规则。你有 {count} 份可用的 Share，请到统一网关配置规则")),
            Self::Tools if facts.search => (format!("{en} includes web search but no image generation or other built-in tools. Turn those off. Check the setup instructions."),format!("{zh} 只提供联网搜索，不提供生图等其他内置工具。请关掉这些工具。查看接入方法")),
            Self::Tools => {
                let (off,close) = if app == "Codex" {
                    (" Add web_search = \"disabled\" at the top of config.toml.","用 Codex 请在 config.toml 最上面加一行 web_search = \"disabled\"。")
                } else {
                    (" Turn these tools off.","请关掉这些工具。")
                };
                (format!("{en} doesn't include built-in tools such as web search and image generation.{off} Check the setup instructions."),format!("{zh} 不提供网页搜索、生图等内置工具。{close}查看接入方法"))
            }
            Self::Unavailable => (format!("{en} is temporarily unavailable. Check its status."),format!("{zh} 暂时不可用。查看状态")),
        }
    }

    fn short(&self) -> (&'static str, &'static str) {
        match self {
            Self::Ended(_) => ("subscription ended", "订阅已结束"),
            Self::TrialEnded => ("trial ended", "试用已结束"),
            Self::Mismatch(_) => ("wrong API", "接口不匹配"),
            Self::Rented => ("rented out", "被整租"),
            Self::NotPurchased => ("no access", "没有使用权"),
            Self::Quota(_) => ("quota exhausted", "额度用完"),
            Self::Offline(_) => ("offline", "断线"),
            Self::Unknown => ("unknown address", "地址不存在"),
            Self::Tools => ("no built-in tools", "不提供内置工具"),
            _ => ("unavailable", "暂时不可用"),
        }
    }
}

// A model catalog can use the same URL for all three APIs.
fn protocol_path(app: &str) -> &'static str {
    match app {
        "claude" => "/v1/messages",
        "gemini" => "/v1beta/models",
        _ => "/v1/responses",
    }
}

// Never put transport details or an unrecognised upstream body in the SDK error.
pub(super) fn late_error(app: &str, status: StatusCode, language: Option<&HeaderValue>) -> Bytes {
    let status = if status.is_success() {
        StatusCode::BAD_GATEWAY
    } else {
        status
    };
    let en = format!(
        "This Share couldn't complete the request (HTTP {status}). This request may still use quota."
    );
    let zh = format!(
        "这份 Share 未能完成请求（HTTP {}），这次可能已经产生用量。",
        status.as_u16()
    );
    let message = Language::from(language).text(en, zh);
    crate::key_errors::protocol_body(
        protocol_path(app),
        status,
        json!({"code":"share_response_error", "message":message}),
    )
    .to_string()
    .into()
}

// Public headers can also arrive verbatim from a Share.
#[derive(Clone, Copy)]
pub(super) struct RouterRefusal;

/// No Share in the rule can answer soon, and at least one has no tunnel.
/// Only the Router sets this, just before the final refusal.
#[derive(Clone, Copy)]
pub(super) struct Settled {
    /// At least one Share is at an upstream limit.
    limited: bool,
}

#[derive(Clone)]
struct OriginalError(Value);

/// A failed probe can omit Retry-After while the last explicit wait still runs.
#[derive(Clone, Copy)]
pub(super) struct ProbeReset(pub i64);

pub(super) fn response(
    mut r: Response,
    app: &str,
    code: &'static str,
    message: String,
    details: Value,
) -> Response {
    let mut body = crate::key_errors::protocol_body(
        protocol_path(app),
        r.status(),
        json!({"code":code,"message":message,"details":details}),
    );
    if let Some(OriginalError(mut error)) = r.extensions_mut().remove() {
        error["message"] = body["message"].clone();
        if error["code"].is_null() {
            error["code"] = body["error"]["code"].take();
        }
        body["error"] = error;
    }
    limit_reply::replace(&mut r, body);
    r.extensions_mut().insert(RouterRefusal);
    let headers = r.headers_mut();
    headers.insert("x-share-router-error", HeaderValue::from_static("true"));
    headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
    headers.insert(
        "x-tokenswitch-error-scope",
        HeaderValue::from_static("share"),
    );
    if !matches!(
        code,
        overflow::OFFLINE
            | overflow::ACCOUNT
            | overflow::ACCOUNT_UNAVAILABLE
            | TIMEOUT
            | "user_model_route_target_unavailable"
    ) {
        headers.insert("x-should-retry", HeaderValue::from_static("false"));
    }
    r
}

#[derive(Clone, Copy)]
pub(super) enum Cause {
    Access,
    Quota,
    Account(Account),
    /// The official limit of the caller's own or invited Share, and when the
    /// gateway can use that Share again, if known.
    Limited(Option<i64>),
    /// Only a 429 received by this caller. Never use a seller's account report.
    Upstream(Option<i64>),
    Offline(bool),
    Timeout(Duration),
    Tools,
    Unavailable,
    Busy,
    Blocked,
    History,
    Http(u16),
}

impl Cause {
    fn suggests_alternative(self) -> bool {
        match self {
            Self::Upstream(_) | Self::Limited(_) | Self::Offline(_) | Self::Quota => true,
            Self::Account(a) => a.reason == AccountReason::Limit,
            _ => false,
        }
    }
}

pub(super) fn retry_soon(r: &Response, wait: Option<Duration>, cause: Option<&Cause>) -> bool {
    let status = r.status();
    model_route_status_is_failoverable(status)
        && !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        && !r
            .headers()
            .get_all("x-should-retry")
            .iter()
            .any(|v| v.as_bytes().eq_ignore_ascii_case(b"false"))
        && !r
            .headers()
            .get_all("x-tokenswitch-upstream-sent")
            .iter()
            .any(|v| v == "0")
        && wait.is_none_or(|duration| duration <= RETRY_SOON)
        && match cause {
            Some(Cause::Account(a)) => {
                a.reason == AccountReason::Limit
                    && a.reset.is_some_and(|at| {
                        at - Utc::now().timestamp_millis() <= RETRY_SOON.as_millis() as i64
                    })
            }
            None | Some(Cause::Http(_)) => true,
            _ => false,
        }
}

#[derive(Clone)]
struct Gateway {
    name: Option<String>,
    agent: Option<crate::agent_detect::AgentKey>,
    // Exclude the whole rule, but match suppliers only for failed targets.
    // An empty map disables suggestions for the entire reply.
    shares: BTreeMap<String, bool>,
}

#[derive(Clone)]
struct Hint {
    share: String,
    buyer: String,
    email: String,
    app: String,
    gateway: Option<Gateway>,
    responses: bool,
    lang: Language,
    cause: Cause,
    late_stream: bool,
    // A completed gateway JSON peek can also settle the final 400 hint.
    needs_history_hint: Option<bool>,
    attempts: Vec<(String, Cause, Option<String>)>,
    total: usize,
    original: Option<(&'static str, Value)>,
    // Every Share in the rule is limited or gone for a while, and at least one is gone.
    settled: Option<Settled>,
}

impl Hint {
    fn suggests_alternative(&self) -> bool {
        self.gateway.as_ref().is_some_and(|g| !g.shares.is_empty())
            && self.cause.suggests_alternative()
    }

    fn suggestion(&self, other: &str, status: &str) -> (String, String, String) {
        let Some(gateway) = &self.gateway else {
            return (
                format!(
                    "Your Share {other} is available now. You can switch to its address. Check your Shares:"
                ),
                format!("你的 {other} 现在可用，可以改用它的地址。查看你的 Share"),
                status.to_owned(),
            );
        };
        let mut link = format!("/gateway/?protocol={}", self.app);
        if let Some(agent) = gateway.agent {
            link.push_str("&tool=");
            link.push_str(agent.as_str());
        }
        link.push_str("&add=");
        link.push_str(other);
        (
            format!("Your Share {other} is available now. Add it to the rule:"),
            format!("你的 {other} 现在可用，打开链接加到规则里"),
            link,
        )
    }

    fn display_name<'a>(&'a self, name: Option<&'a str>) -> &'a str {
        name.filter(|s| upstream::safe_name(s))
            .or_else(|| self.gateway.as_ref()?.name.as_deref())
            .unwrap_or("Share")
    }
}

fn app(parts: &Parts) -> String {
    share_request_app(parts).unwrap_or_default()
}

pub(super) fn tag(
    mut r: Response,
    parts: &Parts,
    (share, buyer, email): (&str, &str, &str),
    cause: Cause,
) -> Response {
    if !matches!(parts.method, Method::HEAD | Method::OPTIONS)
        && parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_none()
    {
        r.extensions_mut().insert(Hint {
            share: share.into(),
            buyer: buyer.into(),
            email: email.into(),
            app: app(parts),
            gateway: None,
            responses: ProxyStreamProtocol::from_path(parts.uri.path())
                == Some(ProxyStreamProtocol::OpenAiResponses),
            lang: Language::from(parts.headers.get(header::ACCEPT_LANGUAGE)),
            cause,
            late_stream: long_answer::wait(parts).is_some_and(long_answer::Wait::stream_open),
            needs_history_hint: None,
            attempts: Vec::new(),
            total: 0,
            original: None,
            settled: None,
        });
    }
    r
}

/// The Client refused the request's built-in tools: a fact about the request and
/// the buyer's grant, never a fault of the Share.
pub(super) fn tools(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::FORBIDDEN
        && headers
            .get("x-tokenswitch-error-code")
            .is_some_and(|v| v == TOOLS)
}

fn model_error_status(status: u16) -> bool {
    matches!(status, 400 | 403 | 404 | 422)
}

pub(super) fn model_denied(status: u16, header: Option<&str>, body: &Value) -> bool {
    use crate::models::{is_codex_model_denied, is_devin_request_rejection, is_model_denied_code};
    use crate::request_moderation::feedback::Signal;

    let error = &body["error"];
    let codes = [
        header,
        error["code"].as_str(),
        body["code"].as_str(),
        error["subreason"].as_str(),
    ];
    if !model_error_status(status)
        || Signal::event(body, None).is_some()
        || codes.into_iter().flatten().any(|code| {
            matches!(code, TOOLS | overflow::CODE | "request_rejected")
                || is_devin_request_rejection(code)
                || Signal::code(code).is_some()
        })
    {
        return false;
    }
    // OpenAI sends `"param": null` with model_not_found.
    if (error["param"].is_null() || error["param"] == "model")
        && codes.into_iter().flatten().any(is_model_denied_code)
    {
        return true;
    }
    let message = error["message"].as_str().unwrap_or_default();
    is_codex_model_denied(status, body)
        || status == 404 && error["type"] == "not_found_error" && message.starts_with("model:")
        || status == 404
            && error["status"] == "NOT_FOUND"
            && message.starts_with("models/")
            && message.contains("is not found for API version")
}

/// Older Clients may forward a request-specific 403 only in the body.
/// Peek through the observers and replay it unchanged on any doubt.
pub(super) fn account_forbidden(r: &mut Response) -> futures_util::future::BoxFuture<'_, bool> {
    use crate::request_moderation::feedback::Signal;
    Box::pin(async move {
        if r.headers().contains_key(header::CONTENT_ENCODING) {
            return false;
        }
        let Some(body) = peek_json(r.body_mut(), 64 * 1024).await else {
            return false;
        };
        let header = share_error_code(r.status(), r.headers());
        !model_denied(403, header, &body)
            && Signal::event(&body, None).is_none()
            && [body["error"]["code"].as_str(), body["code"].as_str()]
                .into_iter()
                .flatten()
                .all(|code| {
                    matches!(
                        code,
                        "invalid_api_key" | "authentication_error" | "tokenswitch_auth_error"
                    ) || (Signal::code(code).is_none()
                        && crate::share_daily::outage::account_refusal(403, Some(code)))
                })
    })
}

pub(super) async fn queue_refusal(parts: &Parts, r: &mut Response) -> Option<&'static str> {
    const LIMIT: usize = 64 * 1024;
    let status = r.status();
    let headers = r.headers();
    if !model_error_status(status.as_u16())
        || !is_llm_inference_request(&parts.method, parts.uri.path())
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|len| len > LIMIT as u64)
    {
        return None;
    }
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|mime| {
            let mime = mime.trim().to_ascii_lowercase();
            mime == "application/json"
                || mime.starts_with("application/") && mime.ends_with("+json")
        });
    let body = if json {
        peek_json(r.body_mut(), LIMIT).await?
    } else {
        Value::Null
    };
    if status == StatusCode::BAD_REQUEST {
        let codes = [
            share_error_code(status, r.headers()),
            body["error"]["code"].as_str(),
            body["code"].as_str(),
        ];
        let encrypted = codes.contains(&Some(ENCRYPTED));
        let history = encrypted || codes.contains(&Some("conversation_history_unreadable"));
        if json && let Some(hint) = r.extensions_mut().get_mut::<Hint>() {
            hint.needs_history_hint = Some(encrypted);
        }
        if history {
            return Some("history");
        }
    }
    model_denied(
        status.as_u16(),
        share_error_code(status, r.headers()),
        &body,
    )
    .then_some("no_model")
}

/// Keep the prefix and the stream outside the timeout. The first frame we
/// cannot inspect (including a read error) still belongs to the caller.
async fn peek_json(body: &mut Body, limit: usize) -> Option<Value> {
    let bytes = peek_body(body, limit, Duration::from_secs(1)).await?;
    Some(serde_json::from_slice(&bytes).unwrap_or_default())
}

pub(super) async fn peek_body(body: &mut Body, limit: usize, timeout: Duration) -> Option<Bytes> {
    use http_body_util::{BodyStream, StreamBody};

    let mut stream = BodyStream::new(std::mem::take(body)).fuse();
    let mut bytes = Vec::new();
    let read = async {
        while let Some(frame) = stream.next().await {
            if let Ok(f) = &frame
                && let Some(data) = f.data_ref()
                && data.len() <= limit - bytes.len()
            {
                bytes.extend_from_slice(data);
            } else {
                return Some(frame);
            }
        }
        None
    };
    let stop = if timeout.is_zero() {
        futures_util::FutureExt::now_or_never(read)
    } else {
        tokio::time::timeout(timeout, read).await.ok()
    };
    let bytes = Bytes::from(bytes);
    let complete = matches!(stop, Some(None)).then(|| bytes.clone());
    let prefix = (!bytes.is_empty()).then(|| Ok(http_body::Frame::data(bytes)));
    let replay = futures_util::stream::iter(prefix.into_iter().chain(stop.flatten()));
    *body = Body::new(StreamBody::new(replay.chain(stream)));
    complete
}

pub(super) fn client(
    r: Response,
    parts: &Parts,
    share: Option<&str>,
    buyer: Option<&str>,
    email: Option<&str>,
) -> Response {
    let cause = if r.status() == StatusCode::BAD_REQUEST
        && is_text_metric_request(&parts.method, parts.uri.path())
    {
        Cause::Http(400)
    } else if overflow::refused(r.status(), r.headers()) {
        Cause::Quota
    } else if tools(r.status(), r.headers()) {
        Cause::Tools
    } else if r.status() == StatusCode::TOO_MANY_REQUESTS
        && (is_text_metric_request(&parts.method, parts.uri.path())
            || (parts.method == Method::POST && is_token_count_path(parts.uri.path())))
        && !long_answer::committed(parts)
        && upstream::candidate(&r)
    {
        Cause::Http(429)
    } else {
        return r;
    };
    match (share, buyer, email) {
        (Some(s), Some(b), Some(e)) => tag(r, parts, (s, b, e), cause),
        _ => r,
    }
}

pub(super) fn unknown(config: &Config, parts: &Parts, r: Response) -> Response {
    if matches!(parts.method, Method::HEAD | Method::OPTIONS)
        || !is_allowed_direct_share_api_path(parts.uri.path())
        || is_internal_share_router_path(parts.uri.path())
        || parts
            .extensions
            .get::<crate::token_market::Dispatch>()
            .is_some()
    {
        return r;
    }
    let url = format!("{}{MINE}", config.web_origin());
    let (en, zh) = Refusal::Unknown.copy(&Facts::default(), "", 0, false);
    let message = Language::from(parts.headers.get(header::ACCEPT_LANGUAGE)).message(en, zh, &url);
    response(
        r,
        &app(parts),
        Refusal::Unknown.code(),
        message,
        json!({"url":url}),
    )
}

pub(super) fn note(reasons: &mut HashMap<String, Cause>, share: &str, r: &Response) {
    if let Some(hint) = r.extensions().get::<Hint>() {
        reasons.insert(share.into(), hint.cause);
    }
}

/// Why rate-limited Shares are skipped, for people who use them without buying.
/// `waits` holds online Shares only, with what is left of the gateway's pause.
pub(super) async fn note_limits(
    state: &ServerState,
    parts: &Parts,
    reasons: &mut HashMap<String, Cause>,
    waits: &[(&str, u64)],
) {
    let Some(identity) = parts.extensions.get::<UnifiedIdentity>() else {
        return;
    };
    if waits.is_empty() {
        return;
    }
    let app = app(parts);
    let now = Utc::now().timestamp_millis();
    let c = state.store.conn.lock().await;
    for &(id, secs) in waits {
        match crate::share_daily::usage::unbought_limit_tx(&c, id, &identity.actor.email, &app, now)
        {
            Ok(Some(reset)) => {
                // Until the pause ends too, the gateway would only refuse again.
                let at = reset.map(|at| at.max(now + secs as i64 * 1000));
                reasons.insert(id.into(), Cause::Limited(at));
            }
            Ok(None) => {}
            Err(e) => warn!(error=%e, "Share account limit unavailable"),
        }
    }
}

/// Whether no Share in this rule can answer soon and at least one has had no
/// tunnel for `GONE`. Every other one is at a long upstream limit or gone too.
/// Limits alone do not settle the rule. Anything else, or anything unknown,
/// keeps the ordinary retry advice.
pub(super) async fn settle(
    state: &ServerState,
    r: &mut Response,
    targets: impl Iterator<Item = (&str, &str)>,
    trace: &[crate::models::ModelRouteAttempt],
    inactive: &[&str],
    cooldown: impl Fn(&str) -> Option<crate::route_breaker::Cooldown>,
) {
    if r.status() != StatusCode::SERVICE_UNAVAILABLE || r.extensions().get::<Hint>().is_none() {
        return;
    }
    let soon = Utc::now().timestamp_millis() + RETRY_SOON.as_millis() as i64;
    let (mut limited, mut gone) = (false, false);
    for (id, subdomain) in targets {
        if !trace
            .iter()
            .any(|a| a.target_share_id == id && matches!(a.outcome, "offline" | "breaker_open"))
        {
            return;
        }
        if inactive.contains(&id) {
            if !state
                .proxy
                .route_availability(subdomain, GONE)
                .await
                .is_some_and(|route| route.state == RouteAvailability::Offline)
            {
                return;
            }
            gone = true;
            continue;
        }
        if !cooldown(id).is_some_and(|c| {
            c.rate_limited()
                && c.resets_at_ms
                    .map_or(c.remaining_secs > RETRY_SOON.as_secs(), |at| at > soon)
        }) {
            return;
        }
        limited = true;
    }
    if gone && let Some(hint) = r.extensions_mut().get_mut::<Hint>() {
        hint.settled = Some(Settled { limited });
    }
}

pub(super) fn summarize(
    r: &mut Response,
    trace: &[crate::models::ModelRouteAttempt],
    reasons: &HashMap<String, Cause>,
    route: Option<&UserModelRouteResolution>,
) {
    let Some(hint) = r.extensions_mut().get_mut::<Hint>() else {
        return;
    };
    // Only use the resolved name of this target, even if a backup answered.
    let name = |id: &str| {
        let route = route?;
        let subdomain = if route.target_share_id == id {
            &route.subdomain
        } else {
            &route
                .candidates
                .iter()
                .find(|c| c.target_share_id == id)?
                .subdomain
        };
        upstream::safe_name(subdomain).then(|| subdomain.clone())
    };
    hint.gateway = route.map(|r| Gateway {
        name: name(&hint.share),
        agent: r.agent_key,
        shares: std::iter::once(&r.target_share_id)
            .chain(r.candidates.iter().map(|c| &c.target_share_id))
            .map(|id| (id.clone(), id == &hint.share))
            .collect(),
    });
    // Keep the specific reset and increase link if every Share ran out.
    let summarize = !matches!(hint.cause, Cause::Account(_))
        && trace.len() >= 2
        && !trace.iter().all(|a| a.reason == Some("quota"));
    for a in trace.iter().filter(|a| a.outcome != "budget_exhausted") {
        let noted = reasons.get(&a.target_share_id).copied();
        let cause = match a.reason {
            Some("no_model") => Some(Cause::Blocked),
            Some("history") => Some(Cause::History),
            Some("busy" | "own_limit") if a.status_code == Some(429) => Some(Cause::Busy),
            // Only client() tags upstream candidates. A local 429 is
            // insufficient evidence even when another Share hit a limit.
            None if matches!(noted, Some(Cause::Http(429))) => Some(Cause::Upstream(None)),
            _ => noted,
        }
        .unwrap_or_else(|| match a.outcome {
            "offline" => Cause::Offline(false),
            "unauthorized" | "app_unavailable" => Cause::Access,
            "busy" => Cause::Busy,
            "model_blocked" => Cause::Blocked,
            "breaker_open" if a.reason == Some("rate_limited") => Cause::Upstream(None),
            "response" => Cause::Http(a.status_code.unwrap_or(503)),
            _ => Cause::Unavailable,
        });
        if let Some(g) = &mut hint.gateway {
            // Some quota refusals are only recorded on the attempt itself.
            let quota = noted.is_none() && a.reason == Some("quota");
            if !(quota || cause.suggests_alternative()) {
                g.shares.clear();
            } else if let Some(failed) = g.shares.get_mut(&a.target_share_id) {
                *failed = true;
            }
        }
        if !summarize {
            continue;
        }
        hint.total += 1;
        if hint.total <= 3 {
            hint.attempts
                .push((a.target_share_id.clone(), cause, name(&a.target_share_id)));
        }
    }
}

fn summary(
    hint: &Hint,
    c: Option<&crate::db::Connection>,
    chosen: &Facts,
    now: i64,
    replacing: bool,
) -> (String, String) {
    let (mut en, mut zh) = (Vec::new(), Vec::new());
    for (id, cause, fallback) in &hint.attempts {
        let facts = if id == &hint.share {
            chosen
        } else {
            &c.and_then(|c| lookup::facts(c, hint, id, *cause, now).ok())
                .unwrap_or_default()
        };
        let name = facts
            .name
            .as_deref()
            .filter(|s| upstream::safe_name(s))
            .or(fallback.as_deref())
            .unwrap_or("Share");
        let (e, z) = match cause {
            Cause::Access => facts.access.short(),
            Cause::Quota => Refusal::Quota(None).short(),
            Cause::Account(a) if a.reason == AccountReason::Login => {
                ("seller's account unavailable", "卖家账号不可用")
            }
            Cause::Account(_) => ("account limit reached", "卖家账号限额用完"),
            Cause::Limited(_) => ("account limit reached", "账号限额用完"),
            Cause::Upstream(_) => ("upstream limit reached", "达到上游限额"),
            Cause::Offline(_) => Refusal::Offline(false).short(),
            Cause::Timeout(wait) if hint.late_stream => {
                let n = wait.as_secs_f64().ceil() as u64;
                en.push(format!("{name} no response after {n}s"));
                zh.push(format!("{name} 没有回应（等了{n}秒）"));
                continue;
            }
            Cause::Timeout(_) => ("no response", "没有回应"),
            Cause::Tools => Refusal::Tools.short(),
            Cause::Unavailable => Refusal::Unavailable.short(),
            Cause::Busy => ("busy", "繁忙"),
            Cause::Blocked => ("model unavailable", "模型不可用"),
            Cause::History => ("can't open this conversation", "打不开这段对话"),
            Cause::Http(status) => {
                en.push(format!("{name} HTTP {status}"));
                zh.push(format!("{name} 返回 {status}"));
                continue;
            }
        };
        en.push(format!("{name} {e}"));
        zh.push(format!("{name} {z}"));
    }
    let (mut en, mut zh) = (en.join(", "), zh.join("；"));
    if hint.total > 3 {
        en.push_str(&format!(" ({} Shares in total)", hint.total));
        zh.push_str(&format!("等 {} 份", hint.total));
    }
    if let Cause::Limited(Some(at)) | Cause::Upstream(Some(at)) = hint.cause
        && let Some(at) = DateTime::from_timestamp_millis(at)
    {
        let name = hint.display_name(chosen.name.as_deref());
        let time = at.format("%Y-%m-%d %H:%M UTC");
        en.push_str(&format!(". {name} should resume at {time}"));
        zh.push_str(&format!("。{name} 预计 {time} 恢复"));
    }
    if replacing {
        (format!("{en}."), format!("{zh}。"))
    } else {
        (
            format!("{en}. Check your Shares."),
            format!("{zh}。查看你的 Share"),
        )
    }
}

async fn quota_reset(r: &mut Response) -> Option<Value> {
    // Drain the original stream through the existing metrics and snapshot
    // observers before replacing the body. Never read an unrelated response.
    let bytes = axum::body::to_bytes(
        std::mem::take(r.body_mut()),
        MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
    )
    .await
    .ok()?;
    // A routing hint can be read before we know which response will be returned.
    *r.body_mut() = Body::from(bytes.clone());
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    for path in [
        "/details/resetsAt",
        "/error/details/resetsAt",
        "/resetsAt",
        "/error/resetsAt",
    ] {
        if let Some(value) = body.pointer(path) {
            return Some(value.clone());
        }
    }
    // Older Clients give the same RFC 3339 instant only in the message.
    let text = std::str::from_utf8(&bytes).ok()?;
    let at = text.split_once("resets at ")?.1.split_once('Z')?.0;
    DateTime::parse_from_rfc3339(&format!("{at}Z")).ok()?;
    Some(json!(format!("{at}Z")))
}

pub(super) fn reset_ms(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        DateTime::parse_from_rfc3339(value.as_str()?)
            .ok()
            .map(|d| d.timestamp_millis())
    })
}

pub(super) async fn quota_reset_ms(r: &mut Response) -> Option<i64> {
    reset_ms(&quota_reset(r).await?)
}

const ENCRYPTED: &str = "invalid_encrypted_content";

pub(super) fn rejected_history(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|v| {
        v.pointer("/error/code")
            .or_else(|| v.get("code"))
            .and_then(Value::as_str)
            == Some(ENCRYPTED)
    })
}

// Old Clients can pass through a plain upstream 400 with no error header.
// Preserve unrelated bodies byte for byte, including oversized or broken streams.
async fn history_hint(mut r: Response, app: &str, lang: Language) -> Response {
    let known = share_error_code(r.status(), r.headers()) == Some(ENCRYPTED);
    let mut stream = std::mem::take(r.body_mut()).into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(data) if bytes.len() + data.len() <= MAX_PROXY_ERROR_RESPONSE_BODY_BYTES => {
                bytes.extend_from_slice(&data)
            }
            other if !known => {
                *r.body_mut() = Body::from_stream(
                    futures_util::stream::iter([Ok(Bytes::from(bytes)), other]).chain(stream),
                );
                return r;
            }
            _ => break,
        }
    }
    if !known && !rejected_history(&bytes) {
        *r.body_mut() = Body::from(bytes);
        return r;
    }
    history_message(r, app, lang)
}

fn history_message(r: Response, app: &str, lang: Language) -> Response {
    let en = "Another account wrote part of this conversation. This Share can't open it. Start a new conversation. The seller can prevent this by updating Client.";
    let zh = "这段对话有一部分是另一个账号写的，这份 Share 打不开。请新开一段对话。卖家升级 Client 后不会再出现。";
    let message = match lang {
        Language::Chinese => zh.into(),
        Language::English => en.into(),
        Language::Both => format!("{en} {zh}"),
    };
    response(r, app, ENCRYPTED, message, json!({}))
}

pub(super) async fn finish(state: &ServerState, peer: SocketAddr, mut r: Response) -> Response {
    let hint = r.extensions_mut().remove::<Hint>();
    let original = r.extensions_mut().remove::<limit_reply::Original>();
    let mut r = Box::pin(overflow::finish(state, peer, r)).await;
    let stopped = r.extensions_mut().remove::<overflow::Stopped>();
    let Some(mut hint) = hint else { return r };
    if stopped.is_some() {
        // The Token Market was asked, and may well answer the next try.
        hint.settled = None;
    }
    if matches!(hint.cause, Cause::Http(400)) && r.status() == StatusCode::BAD_REQUEST {
        return match hint.needs_history_hint {
            Some(true) => history_message(r, &hint.app, hint.lang),
            Some(false) => r,
            None => history_hint(r, &hint.app, hint.lang).await,
        };
    }
    let local_summary = matches!(hint.cause, Cause::Busy | Cause::Blocked);
    if r.status().is_success()
        || (local_summary && hint.total < 2)
        || r.extensions()
            .get::<crate::proxy_request_body::LocalIngressFailure>()
            .is_some()
    {
        return r;
    }
    let upstream = if matches!(hint.cause, Cause::Http(429) | Cause::Upstream(_)) {
        let Some(explanation) = Box::pin(upstream::explain(state, &hint, &mut r)).await else {
            return r;
        };
        hint.cause = Cause::Upstream(explanation.reset);
        Some(explanation)
    } else {
        None
    };
    let (override_code, mut details) = match hint.original.take() {
        Some((code, v)) => (Some(code), v),
        None => (None, json!({})),
    };
    let reset = if overflow::refused(r.status(), r.headers()) {
        hint.cause = Cause::Quota;
        let reset = quota_reset(&mut r).await;
        if let Some(value) = reset {
            details["resetsAt"] = value;
        }
        reset_ms(&details["resetsAt"])
    } else {
        if matches!(hint.cause, Cause::Tools) {
            // Drain it through the observers, as quota_reset does.
            let _ = axum::body::to_bytes(
                std::mem::take(r.body_mut()),
                MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
            )
            .await;
        }
        None
    };
    let now = Utc::now().timestamp_millis();
    let mut provider_error = None;
    if let Cause::Account(ref mut account) = hint.cause
        && account.reason == AccountReason::Limit
    {
        let body = original.and_then(|v| serde_json::from_slice::<Value>(&v.0).ok());
        account.reset = body
            .as_ref()
            .and_then(|v| limit_reply::reset_ms(v, now))
            .or_else(|| {
                limit_reply::after_ms(r.headers(), now)
                    .filter(|t| !limit_reply::short(Some(*t), now))
            })
            .or(account.reset);
        if let Some(mut v) = body
            && v["error"].is_object()
        {
            provider_error = Some(v["error"].take());
        }
    }
    // The cache takes the same connection as facts(). Finish its one bounded
    // lookup first, including when redacting a seller's original error.
    let suggest = upstream.is_some() || hint.suggests_alternative();
    let raw = provider_error.as_ref().and_then(|v| v["message"].as_str());
    let info = match &upstream {
        Some(limit) => limit.info.clone(),
        None if suggest || raw.is_some() => {
            state
                .store
                .model_route_runtime
                .limit_hints
                .get(state, &hint)
                .await
        }
        None => None,
    };
    if let (Some(raw), Some(info)) = (raw, &info) {
        details["upstreamMessage"] = json!(info.redacted(raw));
    }
    if let Some(error) = provider_error {
        r.extensions_mut().insert(OriginalError(error));
    }
    let other = info
        .as_ref()
        .filter(|_| suggest)
        .and_then(|i| i.other.as_deref());
    let append = hint.total <= 1
        && matches!(
            hint.cause,
            Cause::Quota | Cause::Account(Account { offer: true, .. })
        );
    let replacing = other.is_some() && !append;
    // Only upstream limits can skip waiting for the original reply's facts.
    let c = match &upstream {
        Some(limit) if hint.total <= 1 || limit.lookup_failed() => None,
        Some(_) => state.store.conn.try_lock().ok(),
        None => Some(state.store.conn.lock().await),
    };
    let facts = c
        .as_deref()
        .and_then(|c| lookup::facts(c, &hint, &hint.share, hint.cause, now).ok())
        .unwrap_or_default();
    if matches!(hint.cause, Cause::Access) && facts.name.is_none() {
        details = json!({});
    }
    let refusal = match hint.cause {
        Cause::Access => &facts.access,
        Cause::Account(a) if a.reason == AccountReason::Login => {
            // Only now, after recording the original response and trying
            // backups, discard every upstream header (including challenges).
            // Keep the Router's own references for support.
            *r.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            let old = std::mem::take(r.headers_mut());
            for name in ["x-tokenswitch-request-id", "x-tokenswitch-order-id"] {
                if let Some(value) = old.get(name) {
                    r.headers_mut().insert(name, value.clone());
                }
            }
            if a.interrupted {
                r.headers_mut()
                    .insert("x-should-retry", HeaderValue::from_static("false"));
            } else {
                r.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            }
            &Refusal::Account(a)
        }
        Cause::Account(limit) => {
            *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
            if let Some(at) = limit.reset {
                details["resetsAt"] = json!(at);
                let remaining = at - now;
                let long_wait = remaining > RETRY_SOON.as_millis() as i64;
                if long_wait {
                    r.headers_mut()
                        .insert("x-should-retry", HeaderValue::from_static("false"));
                }
                // A Share in cooldown was not asked, so it gave no advice of its own.
                if long_wait || !r.headers().contains_key(header::RETRY_AFTER) {
                    r.headers_mut().insert(
                        header::RETRY_AFTER,
                        HeaderValue::from((remaining.max(1) + 999) / 1000),
                    );
                }
            }
            &Refusal::Account(limit)
        }
        Cause::Quota => &Refusal::Quota(reset.or_else(|| {
            facts
                .daily
                .as_ref()
                .map(|_| (now / lookup::DAY + 1) * lookup::DAY)
        })),
        Cause::Offline(subscribed) => &Refusal::Offline(subscribed || facts.subscription.is_some()),
        Cause::Timeout(wait) => &Refusal::Timeout(wait),
        Cause::Tools => &Refusal::Tools,
        Cause::Limited(at) => &Refusal::Limited(at),
        _ => &Refusal::Unavailable,
    };
    let code = override_code.unwrap_or_else(|| refusal.code());
    let (mut en, mut zh, mut link) = if hint.total > 1 {
        let (en, zh) = summary(&hint, c.as_deref(), &facts, now, replacing);
        (en, zh, status_link(&hint.share, &facts, true))
    } else if let Some(limit) = &upstream {
        limit.single(&hint, &mut details)
    } else {
        if let Some(name) = &facts.name {
            details["shareName"] = json!(name);
        }
        let (en, zh) = if let Refusal::Timeout(wait) = refusal
            && hint.late_stream
        {
            let name = facts.name.as_deref().unwrap_or("Share");
            let en = crate::proxy_stream::no_answer(*wait, Language::English);
            let zh = crate::proxy_stream::no_answer(*wait, Language::Chinese);
            (
                format!("{name}. {en} This request may still use quota."),
                format!("{name} {zh}这次可能已经产生用量。查看你的 Share"),
            )
        } else {
            refusal.copy(&facts, &hint.app, now, replacing)
        };
        (en, zh, refusal.link(&hint.share, &facts))
    };
    drop(c);
    let origin = state.config.web_origin();
    let mut extra = None;
    if let Some(other) = other {
        details["alternative"] = json!(other);
        let (action, next, path) = hint.suggestion(other, &link);
        if append {
            let url = format!("{origin}{path}");
            details["alternativeUrl"] = json!(url);
            extra = Some(hint.lang.message(action, next, &url));
        } else {
            en.push(' ');
            en.push_str(&action);
            zh.push_str(&next);
            link = path;
        }
    }
    let (en, zh) = match stopped {
        Some(overflow::Stopped(why)) => (
            format!("{why} {en}"),
            format!("{}。{zh}", overflow::chinese_reason(why)),
        ),
        None => (en, zh),
    };
    let url = format!("{origin}{link}");
    if hint.responses {
        let limit = match hint.cause {
            Cause::Account(a) if a.reason == AccountReason::Limit => Some(a.reset),
            Cause::Limited(at) | Cause::Upstream(at) => Some(at),
            _ => None,
        };
        if let Some(at) = limit {
            r.extensions_mut()
                .insert(limit_reply::Limit::new(at, &en, &url));
        } else if hint.settled.is_some_and(|s| s.limited) {
            r.extensions_mut()
                .insert(limit_reply::Limit::settled(&en, &url));
        }
    }
    if let Some(settled) = hint.settled {
        r.extensions_mut().insert(settled);
    }
    details["url"] = json!(url);
    let mut message = if link.starts_with(LIMITS) {
        format!("{}\n{url}", hint.lang.text(en, format!("{zh}：")))
    } else {
        hint.lang.message(en, zh, &url)
    };
    if let Some(extra) = extra {
        message.push('\n');
        message.push_str(&extra);
    }
    if let Some(body) = upstream.and_then(|limit| limit.body) {
        return upstream::reply(r, body, message, url, other);
    }
    if local_summary {
        // These Router responses already have protocol-specific concurrency
        // metadata, request IDs and retry advice. Only update the message.
        let raw = axum::body::to_bytes(
            std::mem::take(r.body_mut()),
            MAX_PROXY_ERROR_RESPONSE_BODY_BYTES,
        )
        .await
        .unwrap_or_default();
        if let Ok(mut v) = serde_json::from_slice::<Value>(&raw) {
            v["message"] = json!(message);
            v["error"]["message"] = json!(message);
            v["details"]["url"] = json!(url);
            *r.body_mut() = Body::from(v.to_string());
            r.headers_mut().remove(header::CONTENT_LENGTH);
        } else {
            *r.body_mut() = Body::from(raw);
        }
        return r;
    }
    response(r, &hint.app, code, message, details)
}

pub(super) fn target(
    parts: &Parts,
    status: StatusCode,
    code: &'static str,
    message: &str,
    details: Value,
    cause: Cause,
) -> Response {
    if matches!(
        code,
        "user_model_route_unauthorized"
            | "user_model_route_app_unavailable"
            | "user_model_route_target_unavailable"
    ) && let Some(identity) = parts.extensions.get::<UnifiedIdentity>()
        && let Some(id) = details["targetShareId"].as_str()
    {
        let actor = &identity.actor;
        let cause =
            if code == "user_model_route_target_unavailable" && matches!(cause, Cause::Access) {
                Cause::Unavailable
            } else {
                cause
            };
        let mut r = tag(
            status.into_response(),
            parts,
            (id, &actor.user_id, &actor.email),
            cause,
        );
        if let Some(h) = r.extensions_mut().get_mut::<Hint>() {
            h.original = Some((code, details));
        }
        r
    } else {
        unified_api_error_response(status, code, message, details)
    }
}

pub(super) async fn no_route(
    state: &ServerState,
    c: crate::database_lock::DatabaseGuard<'_>,
    user: &str,
    app: &str,
    count: usize,
    language: Option<&HeaderValue>,
    mut details: Value,
) -> AppError {
    let now = Utc::now().timestamp_millis();
    let mut facts = Facts::default();
    let refusal = if count > 0 {
        details["eligibleShares"] = json!(count);
        Refusal::NoRoute(count)
    } else if let Some((name, end)) = lookup::recent(&c, user, app, now) {
        details["shareName"] = json!(name);
        facts.name = Some(name);
        Refusal::Ended(end)
    } else {
        Refusal::NoRoute(0)
    };
    drop(c);
    let mut path = refusal.link("", &facts);
    if count > 0 {
        path.push_str(&format!("?protocol={app}"));
    }
    let (en, zh) = if count > 0
        && details["strict"] == true
        && let Some(agent) = details["agentKey"]
            .as_str()
            .and_then(crate::agent_detect::AgentKey::parse)
    {
        path.push_str("&tool=");
        path.push_str(agent.as_str());
        let name = agent.display_name();
        (
            format!(
                "{name} has its own rules, but they don't cover this model. Add it in the gateway or switch to the default rules."
            ),
            format!(
                "{name} 有单独的规则，但没有包含这个模型。请到统一网关加上，或改为沿用默认规则"
            ),
        )
    } else if matches!(refusal, Refusal::NoRoute(0))
        && let Some((link, text)) = market::alternative(state, app).await
    {
        path = link.into();
        text
    } else {
        refusal.copy(&facts, app, now, false)
    };
    let url = format!("{}{path}", state.config.web_origin());
    details["url"] = json!(url);
    AppError::Coded {
        status: StatusCode::NOT_FOUND,
        code: UNCONFIGURED,
        message: Language::from(language).message(en, zh, &url),
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_reset_includes_the_utc_day_and_switches_units_at_one_day() {
        let at = reset_ms(&json!("2027-01-06T01:39:00Z")).unwrap();
        for (quota_user, action, next) in [
            (
                QuotaUser::Owner,
                "You set this limit and can raise it.",
                "这是你给自己设的上限，可以调高",
            ),
            (QuotaUser::Subscriber, "View status.", "查看状态"),
        ] {
            let facts = Facts {
                name: Some("demo".into()),
                quota_user,
                ..Default::default()
            };
            for (minutes, en, zh) in [
                (59, " (in 0h 59m)", "（还有 0 小时 59 分）"),
                (1439, " (in 23h 59m)", "（还有 23 小时 59 分）"),
                (1440, " (in 1d 0h)", "（还有 1 天 0 小时）"),
                (7320, " (in 5d 2h)", "（还有 5 天 2 小时）"),
                (0, "", ""),
                (-1, "", ""),
            ] {
                assert_eq!(
                    Refusal::Quota(Some(at)).copy(&facts, "", at - minutes * 60_000, false),
                    (
                        format!(
                            "demo has reached its quota. It resets on 2027-01-06 01:39 UTC{en}. {action}"
                        ),
                        format!("demo 的额度已用完，2027-01-06 01:39 UTC 重置{zh}。{next}")
                    )
                );
            }
        }
    }

    #[test]
    fn status_links_require_a_safe_id_and_a_personal_grant_without_a_subscription() {
        for quota_user in [QuotaUser::Owner, QuotaUser::Invited] {
            let mut facts = Facts {
                quota_user,
                ..Default::default()
            };
            for refusal in [
                Refusal::Timeout(Duration::from_secs(1)),
                Refusal::Limited(None),
                Refusal::Unavailable,
                Refusal::Tools,
                Refusal::Mismatch("app".into()),
                Refusal::Offline(true),
            ] {
                assert_eq!(
                    refusal.link("s/a+b", &facts),
                    "/?focusKind=share&focusId=s%2Fa%2Bb"
                );
                assert_eq!(refusal.link("private@example.org", &facts), MINE);
            }
            assert_eq!(status_link("demo", &facts, true), "/");
            assert_eq!(status_link("a@example.org", &facts, true), MINE);
            assert_eq!(Refusal::Quota(None).link("demo", &facts), "/?limits=demo");
            assert_eq!(Refusal::Unknown.link("demo", &facts), MINE);
            facts.subscription = Some("sub".into());
            assert_eq!(Refusal::Tools.link("demo", &facts), MINE);
            assert_eq!(status_link("demo", &facts, true), MINE);
        }
        for quota_user in [QuotaUser::Subscriber, QuotaUser::Other] {
            let facts = Facts {
                quota_user,
                ..Default::default()
            };
            assert_eq!(Refusal::Unavailable.link("demo", &facts), MINE);
            assert_eq!(status_link("demo", &facts, true), MINE);
            assert_eq!(Refusal::NotPurchased.link("demo", &facts), MARKET);
        }
    }

    #[test]
    fn quota_links_encode_share_ids_and_never_publish_unsafe_ids() {
        let facts = Facts {
            quota_user: QuotaUser::Invited,
            ..Default::default()
        };
        let quota = Refusal::Quota(None);
        assert_eq!(quota.link("s/a+b", &facts), "/?limits=s%2Fa%2Bb");
        for id in ["", "a@example.org", "127.0.0.1", "a\nb"] {
            assert_eq!(quota.link(id, &facts), MINE);
        }
    }
}
