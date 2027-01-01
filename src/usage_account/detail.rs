use super::*;
use conversations::{Conversation, Source, top_indices};
use misses::{Evidence, RequestMiss};
use serde::Serialize;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub at_ms: i64,
    model: String,
    source: Source,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_creation_tokens: u64,
    usd_micros: Option<String>,
    latency_ms: u64,
    pub first_token_ms: Option<u64>,
    pub status_code: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_miss: Option<RequestMiss>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Detail {
    pub summary: Conversation,
    pub total: usize,
    pub items: Vec<Item>,
}

#[derive(Default)]
pub(super) struct Rows {
    total: usize,
    rows: Vec<(Request, Option<i128>, Option<RequestMiss>)>,
}

impl Rows {
    pub(super) fn add(&mut self, r: Request, amounts: Option<Amounts>, miss: Option<RequestMiss>) {
        self.total += 1;
        self.rows
            .push((r, amounts.map(|a| a.into_iter().sum()), miss));
        // Once outside all three tops, a request cannot re-enter any of them.
        if self.rows.len() >= 1024 {
            self.trim();
        }
    }
    fn trim(&mut self) {
        let keys = self
            .rows
            .iter()
            .map(|(r, value, _)| (*value, r.start_ms(), r.latency_ms))
            .collect::<Vec<_>>();
        let mut keep = top_indices(&keys).into_iter();
        self.rows.retain(|_| keep.next().unwrap());
    }
    pub(super) fn finish(mut self, summary: Conversation, evidence: &Evidence) -> Detail {
        self.trim();
        self.rows
            .sort_by_key(|(r, _, _)| std::cmp::Reverse(r.start_ms()));
        let items = self
            .rows
            .into_iter()
            .map(|(r, value, miss)| Item {
                at_ms: r.start_ms(),
                source: Source::from(&r),
                cache_miss: miss.filter(|_| evidence.contains(&(r.share.clone(), r.model.clone()))),
                model: r.model,
                input_tokens: r.tokens.input,
                output_tokens: r.tokens.output,
                cache_read_tokens: r.tokens.cache_read,
                cache_creation_tokens: r.tokens.cache_write,
                usd_micros: value.map(|n| n.to_string()),
                latency_ms: r.latency_ms,
                first_token_ms: r.first_token_ms,
                status_code: r.status_code,
            })
            .collect();
        Detail {
            summary,
            total: self.total,
            items,
        }
    }
}
