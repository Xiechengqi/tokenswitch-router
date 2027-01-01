//! Consumer-only Share statistics, built while walking the existing log pages.
use super::*;
use crate::agent_detect::AgentKey;
use crate::models::UsageWait;
use misses::{Evidence, Misses, ModelMisses};
use serde::Serialize;

pub(super) fn conversation_id(session: &str) -> String {
    let id = session.trim();
    if id.is_empty() {
        return "none".into();
    }
    // session_id is supplied verbatim by the reporting installation. Keep
    // ordinary IDs copyable. Never put free text or key-like values in a URL.
    if id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:".contains(&c))
        && !id.starts_with("sk-")
        && !id.starts_with("sk_")
    {
        format!("s:{id}")
    } else {
        format!("s:~{}", crate::store::hash_token(id))
    }
}

impl Request {
    pub(super) fn start_ms(&self) -> i64 {
        self.started_at_ms
            .unwrap_or_else(|| self.at.saturating_mul(1000))
    }

    fn tool(&self) -> Option<&'static str> {
        let family = self.client_family.as_deref().and_then(AgentKey::parse);
        let agent = match self.agent_key.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(key) => {
                let key = AgentKey::parse(key)?;
                if family.is_some_and(|other| other != key) {
                    return None;
                }
                key
            }
            None => family?,
        };
        Some(agent.display_name())
    }

    pub(super) fn context(&self) -> u64 {
        self.tokens
            .input
            .saturating_add(self.tokens.cache_read)
            .saturating_add(self.tokens.cache_write)
    }
}

impl UsageWait {
    fn add(&mut self, r: &Request) {
        let ms = r.latency_ms;
        if ms == 0 {
            return;
        }
        self.total_ms = self.total_ms.saturating_add(ms);
        let slow = ms >= 30_000;
        if let Some(first) = r.first_token_ms {
            self.first_ms = self.first_ms.saturating_add(first);
            self.output_ms = self.output_ms.saturating_add(ms - first);
            self.slow_first += u64::from(slow && first >= ms - first);
            self.slow_output += u64::from(slow && first < ms - first);
        } else {
            self.unknown_ms = self.unknown_ms.saturating_add(ms);
            self.slow_unknown += u64::from(slow);
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Source {
    share_id: String,
    share_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subdomain: Option<String>,
}

impl From<&Request> for Source {
    fn from(r: &Request) -> Self {
        Self {
            share_id: r.share.clone(),
            share_name: r.name.clone(),
            subdomain: r.subdomain.clone(),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Conversation {
    pub wait: UsageWait,
    pub id: String,
    pub first_ms: i64,
    pub last_ms: i64,
    pub failed: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub total_tokens: u64,
    #[serde(flatten)]
    pub value: UsageValue,
    #[serde(flatten)]
    pub amounts: UsageAmounts,
    pub models: Vec<String>,
    pub model_count: usize,
    pub tool: Option<&'static str>,
    pub shares: Vec<Source>,
    pub share_count: usize,
    pub average_context: u64,
    pub max_context: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_miss: Option<crate::models::UsageCacheMiss>,
}

#[derive(Default)]
struct Model {
    misses: ModelMisses,
    totals: Counts,
}

struct Group {
    wait: UsageWait,
    misses: Option<Misses>,
    first: i64,
    last: i64,
    first_ms: i64,
    last_ms: i64,
    tool: Option<&'static str>,
    totals: Counts,
    failed: u64,
    max_context: u64,
    models: BTreeMap<String, Model>,
    sources: BTreeMap<String, (Counts, Source)>,
}

impl Group {
    fn new(r: &Request) -> Self {
        Self {
            wait: UsageWait::default(),
            misses: None,
            first: r.at,
            last: r.at,
            first_ms: r.start_ms(),
            last_ms: r.start_ms(),
            tool: r.tool(),
            totals: Counts::default(),
            failed: 0,
            max_context: 0,
            models: BTreeMap::new(),
            sources: BTreeMap::new(),
        }
    }

    fn summary(self, id: String) -> Conversation {
        let t = self.totals.tokens;
        let mut models = self.models.into_iter().collect::<Vec<_>>();
        models.sort_by_key(|(_, m)| m.totals.value_order());
        let mut sources = self.sources.into_values().collect::<Vec<_>>();
        sources.sort_by_key(|(c, _)| c.value_order());
        Conversation {
            wait: self.wait,
            cache_miss: self.misses.as_ref().map(Misses::summary),
            id,
            first_ms: self.first_ms,
            last_ms: self.last_ms,
            failed: self.failed,
            input_tokens: t.input,
            output_tokens: t.output,
            cache_read_tokens: t.cache_read,
            cache_creation_tokens: t.cache_write,
            total_tokens: t.total(),
            value: self.totals.value(),
            amounts: self.totals.amounts(),
            model_count: models.len(),
            models: models.into_iter().take(3).map(|(name, _)| name).collect(),
            tool: self.tool,
            share_count: sources.len(),
            shares: sources
                .into_iter()
                .take(3)
                .map(|(_, source)| source)
                .collect(),
            average_context: t
                .input
                .saturating_add(t.cache_read)
                .saturating_add(t.cache_write)
                .checked_div(self.totals.requests)
                .unwrap_or_default(),
            max_context: self.max_context,
        }
    }
}

#[derive(Default)]
pub(super) struct Conversations {
    pub rows: Option<detail::Rows>,
    pub wait: UsageWait,
    groups: HashMap<String, Group>,
    pub evidence: Evidence,
    pub total_misses: Option<Misses>,
}

impl Conversations {
    pub(super) fn record(&mut self, r: Request, price: Option<Amounts>, prices: &Prices, now: i64) {
        let id = conversation_id(&r.session);
        let g = self.groups.entry(id).or_insert_with(|| Group::new(&r));
        g.first = g.first.min(r.at);
        g.last = g.last.max(r.at);
        g.first_ms = g.first_ms.min(r.start_ms());
        g.last_ms = g.last_ms.max(r.start_ms());
        if r.tool() != g.tool {
            g.tool = None;
        }
        g.failed += u64::from(r.failed);
        let model = g.models.entry(r.model.clone()).or_default();
        let (source, _) = g
            .sources
            .entry(r.share.clone())
            .or_insert_with(|| (Counts::default(), Source::from(&r)));
        if r.tokens.is_empty() {
            if let Some(rows) = &mut self.rows {
                rows.add(r, price, None);
            }
            return;
        }
        g.wait.add(&r);
        self.wait.add(&r);
        g.totals.add(&r.tokens, price);
        source.add(&r.tokens, price);
        model.totals.add(&r.tokens, price);
        g.max_context = g.max_context.max(r.context());
        if r.tokens.cache_read > 0 {
            self.evidence.insert((r.share.clone(), r.model.clone()));
        }
        if !r.session.trim().is_empty() {
            model.misses.observe(r, price, prices, now, &mut self.rows);
        } else if let Some(rows) = &mut self.rows {
            rows.add(r, price, None);
        }
    }

    pub(super) fn resolve(&mut self, evidence: &Evidence) {
        for g in self.groups.values_mut() {
            for (name, model) in &mut g.models {
                std::mem::take(&mut model.misses).resolve(
                    name.clone(),
                    evidence,
                    &mut g.misses,
                    &mut self.total_misses,
                    &mut self.rows,
                );
            }
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Rest {
    pub count: usize,
    pub total_tokens: u64,
    #[serde(flatten)]
    pub value: UsageValue,
}

#[derive(Clone, Serialize)]
pub(crate) struct List {
    pub items: Vec<Conversation>,
    pub total: usize,
    pub rest: Rest,
}

pub(super) type Ranges = HashMap<String, (i64, i64)>;

// Ties retain recency, then the original stable order. Return a union, so
// the same conversation never contributes twice to the displayed total.
pub(super) fn top_indices(keys: &[(Option<i128>, i64, u64)]) -> Vec<bool> {
    let mut included = vec![false; keys.len()];
    let mut indices = (0..keys.len()).collect::<Vec<_>>();
    for dimension in 0..3 {
        if dimension == 2 {
            indices.retain(|&i| keys[i].2 > 0);
        }
        let rank = |i: &usize| {
            let (value, at, wait) = keys[*i];
            let key = match dimension {
                0 => value,
                1 => Some(i128::from(at)),
                _ => Some(i128::from(wait)),
            };
            (std::cmp::Reverse((key, at)), *i)
        };
        if indices.len() > 100 {
            indices.select_nth_unstable_by_key(100, rank);
        }
        for &index in indices.iter().take(100) {
            included[index] = true;
        }
    }
    included
}

impl Conversations {
    pub(super) fn list(&mut self) -> (List, Ranges) {
        let mut groups = std::mem::take(&mut self.groups)
            .into_iter()
            .collect::<Vec<_>>();
        groups.sort_unstable_by(|(a, x), (b, y)| y.last_ms.cmp(&x.last_ms).then_with(|| a.cmp(b)));
        let total = groups.len();
        let keys = groups
            .iter()
            .map(|(_, g)| (g.totals.micros(), g.last_ms, g.wait.total_ms))
            .collect::<Vec<_>>();
        let mut ranges = Ranges::with_capacity(total);
        let mut items = Vec::new();
        let mut rest = Counts::default();
        for ((id, g), show) in groups.into_iter().zip(top_indices(&keys)) {
            ranges.insert(id.clone(), (g.first, g.last));
            if show {
                items.push(g.summary(id));
            } else if g.totals.requests > 0 {
                rest.accumulate(&g.totals.tokens, g.totals.priced, g.totals.requests);
                rest.unpriced |= g.totals.unpriced;
            }
        }
        let rest = Rest {
            count: total - items.len(),
            total_tokens: rest.tokens.total(),
            value: rest.value(),
        };
        (List { items, total, rest }, ranges)
    }
}
