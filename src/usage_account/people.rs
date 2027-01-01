//! Private provider totals. Retain only a fixed reason, never a request's error text.
use super::*;
use crate::metrics::models::ServiceEvidence;
use crate::models::{
    ProviderPersonBucket, ProviderPersonShare, ProviderUsageGroup, ProviderUsagePerson,
    ProviderUsageSplit, ProviderUsageTotals,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Cancelled,
    Reason(&'static str),
}

fn code_reason(code: &str) -> Option<Failure> {
    if code.is_empty() {
        return None;
    }
    if matches!(code, "concurrency_limited" | "value_quota_busy")
        || code.ends_with("_concurrency_limit_exceeded")
        || code.ends_with("_capacity_shed")
    {
        return Some(Failure::Reason("busy"));
    }
    let evidence = ServiceEvidence {
        failure_kind: Some(code.to_owned()),
        ..Default::default()
    };
    Some(match evidence.failure_reason()? {
        "cancelled" => Failure::Cancelled,
        "quota_used" => Failure::Reason("quota"),
        "feature_disabled" => Failure::Reason("denied"),
        "timeout" => Failure::Reason("timeout"),
        _ => return None,
    })
}

pub(super) fn failure(status: i64, kind: &str, stream: &str, message: &str) -> Option<Failure> {
    use Failure::{Cancelled, Reason};
    if status < 400 {
        return None;
    }
    if status == 499 {
        return Some(Cancelled);
    }
    let codes = [kind.trim(), stream.trim()];
    let reasons = codes.map(code_reason);
    if reasons.contains(&Some(Cancelled)) {
        return Some(Cancelled);
    }
    if let Some(reason) = reasons.into_iter().flatten().next() {
        return Some(reason);
    }
    // A parameter like read_timeout in prose is not a machine code.
    if codes.iter().any(|code| code.ends_with("_timeout")) {
        return Some(Reason("timeout"));
    }
    // Older reports can supply a bare code or embed known codes in the message.
    let message = message.trim();
    for word in message.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        if word == message && word.ends_with("_timeout") {
            return Some(Reason("timeout"));
        }
        if word.contains('_')
            && let Some(reason) = code_reason(word)
        {
            return Some(reason);
        }
    }
    if matches!(status, 408 | 500..=599) && status != 520 {
        let text = message.to_ascii_lowercase();
        if text.contains("timeout") || text.contains("timed out") || text.contains("超时") {
            return Some(Reason("timeout"));
        }
    }
    Some(Reason(match status {
        429 => "limited",
        401 | 403 | 404 => "denied",
        400..=499 => "request",
        504 => "timeout",
        500..=599 => "upstream",
        _ => "other",
    }))
}

#[derive(Default)]
struct ShareTotals {
    usage: Counts,
    failed: u64,
}

#[derive(Default)]
struct Person {
    totals: Counts,
    failed: u64,
    cancelled: u64,
    reasons: BTreeMap<&'static str, u64>,
    last_ms: i64,
    daily: BTreeMap<usize, Counts>,
    shares: BTreeMap<String, ShareTotals>,
    models: Breakdown,
}

#[derive(Default)]
pub(super) struct People {
    rows: BTreeMap<String, Person>,
    pub failed: u64,
    pub cancelled: u64,
}

impl People {
    pub(super) fn record(&mut self, r: &Request, price: Option<Amounts>, bucket: usize) {
        if r.tokens.is_empty() && r.failure.is_none() {
            return;
        }
        let p = self.rows.entry(r.caller.trim().to_owned()).or_default();
        p.last_ms = p.last_ms.max(r.start_ms());
        let share = p.shares.entry(r.share.clone()).or_default();
        match r.failure {
            Some(Failure::Reason(reason)) => {
                self.failed += 1;
                p.failed += 1;
                share.failed += 1;
                *p.reasons.entry(reason).or_default() += 1;
            }
            Some(Failure::Cancelled) => {
                self.cancelled += 1;
                p.cancelled += 1;
            }
            None => {}
        }
        if !r.tokens.is_empty() {
            p.totals.add(&r.tokens, price);
            share.usage.add(&r.tokens, price);
            p.daily.entry(bucket).or_default().add(&r.tokens, price);
            p.models
                .entry(r.model.clone())
                .or_default()
                .add(&r.tokens, price);
        }
    }
}

pub(super) fn kind(email: &str, owner: &str, market: &str) -> Option<&'static str> {
    if email.is_empty() {
        Some("unnamed")
    } else if email == market {
        Some("tokenMarket")
    } else if email == owner {
        Some("owner")
    } else {
        None
    }
}

fn totals(c: &Counts, failed: u64, cancelled: u64) -> ProviderUsageTotals {
    let t = c.tokens;
    ProviderUsageTotals {
        input_tokens: t.input,
        output_tokens: t.output,
        cache_read_tokens: t.cache_read,
        cache_creation_tokens: t.cache_write,
        total_tokens: t.total(),
        value: c.value(),
        failed_requests: failed,
        cancelled_requests: cancelled,
    }
}

#[derive(Default)]
struct Group {
    count: usize,
    usage: Counts,
    failed: u64,
    cancelled: u64,
}

impl Group {
    fn add(&mut self, p: &Person) {
        self.count += 1;
        self.failed += p.failed;
        self.cancelled += p.cancelled;
        let c = &p.totals;
        // Failure-only callers have no price to look up. They never make
        // an otherwise fully priced group a lower bound.
        if c.requests > 0 {
            self.usage.accumulate(&c.tokens, c.priced, c.requests);
            self.usage.unpriced |= c.unpriced;
        }
    }

    fn finish(self) -> ProviderUsageGroup {
        ProviderUsageGroup {
            count: self.count,
            totals: totals(&self.usage, self.failed, self.cancelled),
        }
    }
}

impl Person {
    fn finish(
        self,
        email: String,
        kind: Option<&str>,
        window: &AccountUsagePeriodWindow,
        names: &HashMap<&str, &Share>,
    ) -> ProviderUsagePerson {
        let mut shares = self.shares.into_iter().collect::<Vec<_>>();
        shares.sort_by_key(|(_, s)| (s.usage.value_order(), std::cmp::Reverse(s.failed)));
        let shares_rest = shares.len().saturating_sub(10);
        let shares = shares
            .into_iter()
            .take(10)
            .map(|(share_id, s)| {
                let share = names[share_id.as_str()];
                ProviderPersonShare {
                    share_id,
                    share_name: share.name.clone(),
                    subdomain: share.subdomain.clone(),
                    total_tokens: s.usage.tokens.total(),
                    value: s.usage.value(),
                    failed_requests: s.failed,
                }
            })
            .collect();
        let mut models = models(self.models);
        let models_rest = models.len().saturating_sub(5);
        models.truncate(5);
        let zero = Counts::default();
        let daily = window
            .bucket_keys
            .iter()
            .enumerate()
            .map(|(i, date)| {
                let c = self.daily.get(&i).unwrap_or(&zero);
                ProviderPersonBucket {
                    date: date.clone(),
                    total_tokens: c.tokens.total(),
                    value: c.value(),
                }
            })
            .collect();
        ProviderUsagePerson {
            email,
            kind: kind.map(str::to_owned),
            last_ms: self.last_ms,
            totals: totals(&self.totals, self.failed, self.cancelled),
            failure_reasons: self
                .reasons
                .into_iter()
                .map(|(k, n)| (k.to_owned(), n))
                .collect(),
            daily,
            shares,
            shares_rest,
            models,
            models_rest,
        }
    }
}

impl People {
    pub(super) fn finish(
        self,
        window: &AccountUsagePeriodWindow,
        owner: &str,
        market: &str,
        shares: &BTreeMap<(String, String), Share>,
    ) -> (
        ProviderUsageSplit,
        Vec<ProviderUsagePerson>,
        ProviderUsageGroup,
    ) {
        let names = shares.iter().map(|((_, id), s)| (id.as_str(), s)).collect();
        let keys = self
            .rows
            .values()
            .map(|p| (p.totals.micros(), p.last_ms, p.failed))
            .collect::<Vec<_>>();
        let mut people = Vec::new();
        let mut own = Group::default();
        let mut others = Group::default();
        let mut token_market = Group::default();
        let mut unnamed = Group::default();
        let mut rest = Group::default();
        for ((email, person), show) in self.rows.into_iter().zip(conversations::top_indices(&keys))
        {
            let kind = kind(&email, owner, market);
            let group = match kind {
                Some("owner") => &mut own,
                Some("tokenMarket") => &mut token_market,
                Some("unnamed") => &mut unnamed,
                _ => &mut others,
            };
            group.add(&person);
            if show {
                people.push(person.finish(email, kind, window, &names));
            } else {
                rest.add(&person);
            }
        }
        let split = ProviderUsageSplit {
            owner: own.finish(),
            others: others.finish(),
            token_market: token_market.finish(),
            unnamed: unnamed.finish(),
        };
        (split, people, rest.finish())
    }
}
