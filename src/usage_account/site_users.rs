//! Administrator-only user counts. This view never consults the metrics database.
use super::*;
use crate::config::Config;
use serde::Serialize;
use std::collections::HashSet;

pub(crate) mod queries;
#[cfg(test)]
mod tests;

const DAY: i64 = 86_400;
// Key usage is written before the receipt and throttled to once a minute.
const KEY_GRACE_SECS: i64 = 5 * 60;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SiteUsers {
    period: String,
    sampled_at: i64,
    logs_since: i64,
    total_users: usize,
    active_users: usize,
    unknown_callers: usize,
    daily: Vec<Daily>,
    steps: Steps,
    lists: Lists,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Daily {
    date: String,
    new_users: usize,
    active_users: usize,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Steps {
    registered: usize,
    tried: usize,
    succeeded: usize,
    came_back: usize,
    too_early: usize,
    too_old: usize,
    spent: usize,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Lists {
    not_tried: List,
    not_working: List,
    gone: List,
}

#[derive(Clone, Serialize, Default)]
struct List {
    total: usize,
    items: Vec<Person>,
}

impl List {
    fn finish(&mut self, time: impl Fn(&Person) -> i64) {
        self.total = self.items.len();
        self.items
            .sort_unstable_by(|a, b| time(b).cmp(&time(a)).then_with(|| a.email.cmp(&b.email)));
        self.items.truncate(100);
    }
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Person {
    email: String,
    registered_at: i64,
    last_login_at: Option<i64>,
    last_tried_at: Option<i64>,
    last_success_at: Option<i64>,
    success_count: u64,
    spent: bool,
    failed_count: u64,
    last_failure: Option<&'static str>,
}

enum Outcome {
    Success,
    Pending,
    Interrupted,
    Cancelled,
    Failed(&'static str),
}

#[derive(Default)]
struct Account {
    active: bool,
    person: Person,
    key_used_at: Option<i64>,
    first_success: Option<i64>,
    last_success_ms: Option<i64>,
    failures_at_success: u64,
    last_incomplete: Option<(i64, &'static str)>,
    // At most 30 UTC days. A bit counts a user once across both sources.
    days: u32,
}

impl Account {
    fn record(&mut self, ms: i64, result: Outcome, start: i64) {
        let at = ms / 1000;
        let p = &mut self.person;
        p.last_tried_at = Some(at);
        match result {
            Outcome::Success => {
                p.success_count += 1;
                self.first_success.get_or_insert(at);
                self.last_success_ms = Some(ms);
                if at >= start {
                    self.days |= 1 << ((at - start) / DAY);
                }
            }
            Outcome::Failed(reason) => {
                p.failed_count += 1;
                p.last_failure = Some(reason);
            }
            Outcome::Cancelled => self.last_incomplete = Some((ms, "cancelled")),
            Outcome::Pending => self.last_incomplete = Some((ms, "pending")),
            Outcome::Interrupted => self.last_incomplete = Some((ms, "interrupted")),
        }
        // Include ties in the baseline regardless of which source came first.
        if self.last_success_ms == Some(ms) {
            self.failures_at_success = p.failed_count;
        }
    }
}

struct Snapshot {
    accounts: Vec<Account>,
    logs_since: i64,
    unknown: usize,
}

fn read(
    c: &Connection,
    window: &AccountUsagePeriodWindow,
    retention: u32,
) -> Result<Snapshot, AppError> {
    let now = window.end.timestamp();
    let mut accounts = Vec::new();
    let mut emails = HashMap::new();
    let mut ids = HashMap::new();
    for row in c.prepare(queries::USERS)?.query_map(params![now], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Account {
                active: r.get(2)?,
                key_used_at: r.get(5)?,
                person: Person {
                    email: r.get::<_, String>(1)?.trim().to_ascii_lowercase(),
                    registered_at: r.get(3)?,
                    last_login_at: r.get(4)?,
                    spent: r.get(6)?,
                    ..Default::default()
                },
                ..Default::default()
            },
        ))
    })? {
        let (id, account) = row?;
        ids.insert(id, accounts.len());
        emails.insert(account.person.email.clone(), accounts.len());
        accounts.push(account);
    }
    let mut unknown = HashSet::new();
    let start = window.start_at.timestamp();
    queries::requests(c, window, |market, ms, mut caller, result| {
        let index = if market {
            ids.get(&caller)
        } else if let Some(i) = emails.get(caller.trim()) {
            Some(i)
        } else {
            caller.make_ascii_lowercase();
            emails.get(caller.trim())
        };
        if let Some(&i) = index {
            accounts[i].record(ms, result, start);
        } else {
            if !market && caller.trim().len() != caller.len() {
                caller = caller.trim().to_owned();
            }
            unknown.insert((market, caller));
        }
    })?;
    Ok(Snapshot {
        accounts,
        logs_since: now - i64::from(retention) * DAY,
        unknown: unknown.len(),
    })
}

impl Snapshot {
    fn finish(self, window: &AccountUsagePeriodWindow, config: &Config) -> SiteUsers {
        let now = window.end.timestamp();
        let start = window.start_at.timestamp();
        let week_ago = now - 7 * DAY;
        let mut view = SiteUsers {
            period: window.period.clone(),
            sampled_at: now,
            logs_since: self.logs_since,
            total_users: self.accounts.len(),
            active_users: 0,
            unknown_callers: self.unknown,
            daily: window
                .bucket_keys
                .iter()
                .map(|date| Daily {
                    date: date.clone(),
                    ..Default::default()
                })
                .collect(),
            steps: Steps::default(),
            lists: Lists::default(),
        };
        for account in self.accounts {
            let mut p = account.person;
            p.last_success_at = account.last_success_ms.map(|ms| ms / 1000);
            let key = account.key_used_at.filter(|&used| {
                p.last_success_at
                    .is_none_or(|last| used > last + KEY_GRACE_SECS)
            });
            p.last_tried_at = p.last_tried_at.max(key);
            let mut days = account.days;
            view.active_users += usize::from(days != 0);
            while days != 0 {
                view.daily[days.trailing_zeros() as usize].active_users += 1;
                days &= days - 1;
            }
            let covered = p.registered_at >= self.logs_since;
            if (start..=now).contains(&p.registered_at) {
                view.daily[((p.registered_at - start) / DAY) as usize].new_users += 1;
                let steps = &mut view.steps;
                if !covered {
                    steps.too_old += 1;
                } else {
                    steps.registered += 1;
                    steps.spent += usize::from(p.spent);
                    steps.tried += usize::from(p.last_tried_at.is_some());
                    if let (Some(first), Some(last)) = (account.first_success, p.last_success_at) {
                        steps.succeeded += 1;
                        steps.too_early += usize::from(now - first < DAY);
                        steps.came_back += usize::from(last - first >= DAY);
                    }
                }
            }
            if !account.active
                || p.last_success_at.is_some_and(|last| last >= week_ago)
                || config.is_admin(&p.email)
            {
                continue;
            }
            match p.last_tried_at {
                Some(last) if p.last_success_at.is_some() && last < week_ago => {
                    p.last_failure = p.last_failure.or(account.last_incomplete.map(|(_, r)| r));
                    view.lists.gone.items.push(p)
                }
                Some(last) if last >= now - 30 * DAY => {
                    p.failed_count -= account.failures_at_success;
                    if p.failed_count == 0 {
                        p.last_failure = Some(match account.last_incomplete {
                            Some((ms, reason)) if Some(ms) > account.last_success_ms => reason,
                            _ => "noRecord",
                        });
                    }
                    view.lists.not_working.items.push(p);
                }
                None if covered && now - p.registered_at >= DAY => {
                    view.lists.not_tried.items.push(p)
                }
                _ => {}
            }
        }
        view.lists.not_tried.finish(|p| p.registered_at);
        view.lists
            .not_working
            .finish(|p| p.last_tried_at.unwrap_or_default());
        view.lists
            .gone
            .finish(|p| p.last_success_at.unwrap_or_default());
        view
    }
}

impl AppStore {
    pub(crate) async fn site_users(
        &self,
        period: &str,
        config: Config,
    ) -> Result<SiteUsers, AppError> {
        if !matches!(period, "7d" | "30d") {
            return Err(AppError::BadRequest("period must be 7d or 30d".into()));
        }
        let window = normalize_account_usage_period(period)?;
        let retention = config.request_log_retention_days;
        // Admins can change at runtime. Keep the key stable across set iteration orders.
        let mut admins: Vec<_> = config.admin_emails.iter().map(String::as_str).collect();
        admins.sort_unstable();
        let key = format!(
            "{retention}/{}/{}",
            window.start_at.timestamp(),
            crate::store::hash_token(&admins.join(","))
        );
        let snapshot = self.with_usage_snapshot(
            window,
            move |c, _, window| read(c, window, retention),
            move |snapshot, window| Ok(snapshot.finish(window, &config)),
        );
        self.account_usage
            .site_users
            .get(&key, period, snapshot)
            .await
    }
}
