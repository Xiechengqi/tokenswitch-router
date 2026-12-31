//! Owner alerts use the Client drawer, independent of the physical tunnel URL.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum ClientDeadline {
    Unlist(DateTime<Utc>),
    Remove(DateTime<Utc>),
}

#[derive(Clone, Default)]
pub(crate) struct ClientStatusData {
    pub installation_id: String,
    pub tunnel_subdomain: Option<String>,
    pub version: Option<String>,
    pub client_url: Option<String>,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    pub recovered_at: Option<DateTime<Utc>>,
    pub deadline: Option<ClientDeadline>,
}

fn clean(value: &str) -> String {
    sanitize_subject(value)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn drawer(base: &str, id: &str) -> String {
    let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    format!("{base}/?focusKind=client&focusId={id}&drawerKind=client&drawerId={id}")
}

fn title(names: &[String], recovered: bool) -> String {
    let n = names.len();
    let zh = if recovered { "已恢复" } else { "已离线" };
    let en = if recovered { "back online" } else { "offline" };
    let heading = |labels: &[String]| {
        if n == 1 {
            return format!("Client {zh}：{0} / Client {en}: {0}", labels[0]);
        }
        let more = n - labels.len();
        let (suffix_zh, suffix_en) = if more > 0 {
            (" 等", format!(" and {more} more"))
        } else {
            ("", String::new())
        };
        format!(
            "{n} 台 Client {zh}：{}{suffix_zh} / {n} Clients {en}: {}{suffix_en}",
            labels.join("、"),
            labels.join(", ")
        )
    };
    let full = heading(names);
    if full.len() <= 200 && full.chars().count() <= 150 {
        return full;
    }
    // The frozen email and Bark contracts both cap the title at 200 bytes.
    let mut short = names[..n.min(2)].to_vec();
    loop {
        let subject = heading(&short);
        if subject.len() <= 200 && subject.chars().count() <= 150 {
            return subject;
        }
        let longest = short.iter_mut().max_by_key(|v| v.len()).unwrap();
        longest.pop();
    }
}

fn utc(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn elapsed(start: DateTime<Utc>, end: DateTime<Utc>) -> (String, String) {
    let minutes = (end - start).num_minutes().max(1);
    let (h, m) = (minutes / 60, minutes % 60);
    if m == 0 {
        (format!("约 {h} 小时"), format!("about {h} h"))
    } else if h > 0 {
        (
            format!("约 {h} 小时 {m} 分钟"),
            format!("about {h} h {m} min"),
        )
    } else {
        (format!("约 {m} 分钟"), format!("about {m} minutes"))
    }
}

fn recovery(name: &str, start: Option<DateTime<Utc>>, end: DateTime<Utc>) -> String {
    let Some(start) = start.filter(|t| *t < end) else {
        return format!("{name} 已重新连上 Router。\n\n{name} is connected to the Router again.");
    };
    let (zh, en) = elapsed(start, end);
    let fmt = if start.date_naive() == end.date_naive() {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    let (from, to) = (start.format(fmt), end.format(fmt));
    format!(
        "{name} 已重新连上 Router，这次断开{zh}（{from} 至 {to} UTC）。\n\n{name} is connected to the Router again after {en} ({from} to {to} UTC)."
    )
}

fn outage(name: &str, last: Option<DateTime<Utc>>, deadline: Option<ClientDeadline>) -> String {
    let (mut zh, mut en) = match last {
        Some(t) => (
            format!("从 {} 起，{name} 一直没有连上 Router。", utc(t)),
            format!("{name} has not reached the Router since {}.", utc(t)),
        ),
        None => (
            format!("{name} 没有连上 Router。"),
            format!("{name} is offline."),
        ),
    };
    zh.push_str("它上面的 Share 和租用现在都用不了。先看机器是否开机、能否上网，再看 tokenswitch-client 是否在运行。");
    en.push_str(" Shares and rentals on it do not work right now. Check that the machine is on and online, then that tokenswitch-client is running.");
    match deadline {
        Some(ClientDeadline::Unlist(t)) => {
            zh.push_str(&format!(
                "到 {} 还没恢复，会从 Client 市场自动下架，恢复后要重新挂售。",
                utc(t)
            ));
            en.push_str(&format!(" If it is still offline at {}, it is taken off the Client Market and you will need to list it again.",utc(t)));
        }
        Some(ClientDeadline::Remove(t)) => {
            zh.push_str(&format!(
                "到 {} 还没恢复，Router 会移除这台 Client。",
                utc(t)
            ));
            en.push_str(&format!(
                " If it is still offline at {}, the Router removes this Client.",
                utc(t)
            ));
        }
        None => (),
    }
    format!("{zh}恢复后会再通知你一次。\n\n{en} You will get one more message when it is back.")
}

pub(crate) fn render_client_status_email(
    clients: &[ClientStatusData],
    incident: bool,
    dashboard_url: &str,
) -> RenderedNotificationEmail {
    let first = &clients[0];
    let base = dashboard_url.trim_end_matches('/');
    let names: Vec<_> = clients
        .iter()
        .map(|c| {
            c.tunnel_subdomain
                .as_deref()
                .map(clean)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| clean(&short_installation_id(&c.installation_id)))
        })
        .collect();
    let recovered = first.recovered_at.is_some();
    let subject = title(&names, recovered);
    let severity = if recovered {
        NotificationSeverity::Success
    } else if incident {
        NotificationSeverity::Incident
    } else {
        NotificationSeverity::Critical
    };
    let mut rows = Vec::new();
    let mut extra_html = String::new();
    let mut extra_text = String::new();
    let mut extra_telegram = String::new();
    let (action_label, action_url, introduction) = if clients.len() == 1 {
        let intro = if let Some(end) = first.recovered_at {
            recovery(&names[0], first.last_heartbeat_at, end)
        } else {
            if let Some(last) = first.last_heartbeat_at {
                rows.push(("最后联系 / Last contact", utc(last)));
            }
            if let Some(version) = first
                .version
                .as_deref()
                .map(clean)
                .filter(|s| !s.is_empty())
            {
                rows.push(("版本 / Version", version));
            }
            if let Some(url) = first.client_url.as_deref() {
                rows.push(("Client 地址 / Client URL", url.to_owned()));
            }
            outage(&names[0], first.last_heartbeat_at, first.deadline)
        };
        (
            "查看这台 Client / View this Client",
            drawer(base, &first.installation_id),
            intro,
        )
    } else {
        extra_html.push_str("<ul>");
        for (client, name) in clients.iter().zip(&names).take(MAX_DIGEST_CLIENTS) {
            let url = drawer(base, &client.installation_id);
            let detail = match (client.last_heartbeat_at, client.recovered_at) {
                (Some(start), Some(end)) if start < end => {
                    let (zh, en) = elapsed(start, end);
                    format!("{zh} / {en}")
                }
                (_, Some(_)) => "已恢复 / Back online".into(),
                (Some(t), None) => format!("最后联系 / Last contact {}", utc(t)),
                _ => "已离线 / Offline".into(),
            };
            extra_html.push_str(&format!(
                "<li><a href=\"{}\">{}</a> · {detail}</li>",
                html_escape(&url),
                html_escape(name)
            ));
            extra_text.push_str(&format!("{name} · {detail} · {url}\n"));
            extra_telegram.push_str(&format!(
                "• <a href=\"{}\">{}</a> · {detail}\n",
                crate::telegram::escape_html(&url),
                crate::telegram::escape_html(name)
            ));
        }
        if clients.len() > MAX_DIGEST_CLIENTS {
            let count = clients.len() - MAX_DIGEST_CLIENTS;
            let more = format!("另有 {count} 台 / +{count} more");
            extra_html.push_str(&format!("<li>{more}</li>"));
            extra_text.push_str(&more);
            extra_telegram.push_str(&more);
        }
        extra_html.push_str("</ul>");
        let intro = if recovered {
            "这些 Client 已重新连上 Router。\n\nThese Clients are connected to the Router again."
        } else {
            "先看机器是否开机、能否上网，再看 tokenswitch-client 是否在运行。恢复后会再通知你一次。\n\nCheck that each machine is on and online, then that tokenswitch-client is running. We will let you know when it is back."
        };
        (
            "查看我的 Client / View my Clients",
            format!("{base}/?tab=mine&view=client"),
            intro.into(),
        )
    };
    let (html, text, telegram) = render_email_document(EmailDocument {
        severity,
        title: &subject,
        preheader: &subject,
        introduction: &introduction,
        rows: &rows,
        action_label,
        action_url: &action_url,
        dashboard_url,
        note: None,
        extra_html: &extra_html,
        extra_text: &extra_text,
        extra_telegram: &extra_telegram,
    });
    RenderedNotificationEmail {
        subject,
        html,
        text,
        telegram,
        action_url,
    }
}
