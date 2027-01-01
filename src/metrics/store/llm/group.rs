use super::*;

// SQLite AVG on real values uses compensated summation.
#[derive(Default)]
struct Mean {
    count: u64,
    sum: f64,
    correction: f64,
}

impl Mean {
    fn add(&mut self, x: f64) {
        let sum = self.sum + x;
        self.correction += if self.sum.abs() > x.abs() {
            (self.sum - sum) + x
        } else {
            (x - sum) + self.sum
        };
        self.sum = sum;
    }

    fn value(&self) -> Option<f64> {
        (self.count != 0).then(|| (self.sum + self.correction) / self.count as f64)
    }
}

fn p95(samples: &mut [u64]) -> Option<u64> {
    let rank = samples.len() * 95;
    (rank > 0).then(|| *samples.select_nth_unstable((rank - 1) / 100).1)
}

fn sum(total: &mut Option<u64>, amount: Option<u64>) {
    if let Some(n) = amount {
        *total.get_or_insert(0) += n;
    }
}

#[derive(Default)]
pub(super) struct Group {
    pub requests: u64,
    pub last_start: Option<i64>,
    service: ServiceWindow,
    usage: UsageCoverage,
    input: Option<u64>,
    output: Option<u64>,
    rate: u64,
    concurrency: u64,
    latency: Vec<u64>,
    ttft: Vec<u64>,
    speed: Mean,
}

impl Group {
    pub fn start(&mut self, at: i64) {
        self.requests += 1;
        self.last_start = self.last_start.max(Some(at));
    }

    pub fn observe(&mut self, row: &Observation) {
        let w = &mut self.service;
        match row.ok {
            Some(true) => {
                w.succeeded += 1;
                w.last_success_at = w.last_success_at.max(Some(row.at));
            }
            Some(false) => {
                w.failed += 1;
                w.last_failure_at = w.last_failure_at.max(Some(row.at));
                if let Some(n) = w.reasons.get_mut(row.reason) {
                    *n += 1;
                } else {
                    w.reasons.insert(row.reason.into(), 1);
                }
            }
            None => match row.reason {
                "cancelled" => w.cancelled += 1,
                "pending" => w.pending += 1,
                "unknown" => w.unknown += 1,
                _ => w.rejected += 1,
            },
        }
        let u = &mut self.usage;
        match row.coverage {
            "confirmed" => {
                u.confirmed += 1;
                u.breakdown += u64::from(row.input.is_some());
                sum(&mut u.total_tokens, row.tokens);
                sum(&mut self.input, row.input);
                sum(&mut self.output, row.output);
            }
            "pending" => u.pending += 1,
            "estimated" => u.estimated += 1,
            "missing" => u.missing += 1,
            _ => u.unknown += 1,
        }
        self.rate += u64::from(row.limit == Some("rate"));
        self.concurrency += u64::from(row.limit == Some("concurrency"));
        if let Some(latency) = row.latency {
            self.latency.push(latency);
        }
        if let Some(ttft) = row.ttft {
            self.ttft.push(ttft);
        }
        if let Some(tps) = row.tps {
            self.speed.add(tps);
            self.speed.count += 1;
        }
    }

    // Only used for IDs sharing a display name. Combine samples before p95.
    pub fn merge_share(&mut self, other: Self) {
        self.requests += other.requests;
        self.last_start = self.last_start.max(other.last_start);
        let (a, b) = (&mut self.service, other.service);
        a.succeeded += b.succeeded;
        a.failed += b.failed;
        a.pending += b.pending;
        a.cancelled += b.cancelled;
        a.unknown += b.unknown;
        a.rejected += b.rejected;
        a.last_success_at = a.last_success_at.max(b.last_success_at);
        a.last_failure_at = a.last_failure_at.max(b.last_failure_at);
        for (reason, count) in b.reasons {
            *a.reasons.entry(reason).or_default() += count;
        }
        let (u, v) = (&mut self.usage, other.usage);
        u.confirmed += v.confirmed;
        u.estimated += v.estimated;
        u.pending += v.pending;
        u.unknown += v.unknown;
        u.missing += v.missing;
        u.breakdown += v.breakdown;
        sum(&mut u.total_tokens, v.total_tokens);
        self.latency.extend(other.latency);
        self.ttft.extend(other.ttft);
        self.speed.count += other.speed.count;
        self.speed.add(other.speed.sum);
        self.speed.add(other.speed.correction);
    }

    pub fn point(mut self, timestamp: i64, bucket_secs: i64) -> LlmMetricsPoint {
        let per_minute = |n: u64| n as f64 * 60.0 / bucket_secs as f64;
        let w = &mut self.service;
        let eligible = w.succeeded + w.failed;
        w.error_rate = (eligible > 0).then(|| w.failed as f64 / eligible as f64);
        let n = self.ttft.len() as u64;
        LlmMetricsPoint {
            timestamp,
            bucket_secs,
            rpm: per_minute(self.requests),
            tpm: self.usage.total_tokens.map(per_minute),
            input_tpm: self.input.map(per_minute),
            output_tpm: self.output.map(per_minute),
            error_rate: w.error_rate,
            rate_limited: self.rate,
            concurrency_limited: self.concurrency,
            rate_limit_per_minute: per_minute(self.rate),
            concurrency_per_minute: per_minute(self.concurrency),
            p95_latency_ms: p95(&mut self.latency),
            p95_ttft_ms: p95(&mut self.ttft),
            average_ttft_ms: (n > 0).then(|| self.ttft.iter().sum::<u64>() as f64 / n as f64),
            average_tps: self.speed.value(),
            ttft_sample_count: n,
            tps_sample_count: self.speed.count,
            usage: self.usage,
            service: self.service,
        }
    }
}

pub(super) fn ranking(groups: HashMap<String, Group>) -> Vec<LlmTopItem> {
    groups
        .into_iter()
        .map(|(key, g)| {
            let requests = g.requests;
            let last_request_at = g.last_start;
            let p = g.point(0, 60);
            LlmTopItem {
                key,
                requests,
                last_request_at,
                total_tokens: p.usage.total_tokens,
                errors: p.service.failed,
                error_rate: p.error_rate,
                p95_latency_ms: p.p95_latency_ms,
                average_ttft_ms: p.average_ttft_ms,
                average_tps: p.average_tps,
                ttft_sample_count: p.ttft_sample_count,
                tps_sample_count: p.tps_sample_count,
                usage: p.usage,
                service: p.service,
            }
        })
        .collect()
}

pub(super) fn top(items: &[LlmTopItem], by: &str, limit: usize) -> Vec<LlmTopItem> {
    // SQL LEFT JOIN leaves the completion columns NULL on start-only keys.
    let completed = |i: &LlmTopItem| {
        let u = &i.usage;
        u.confirmed + u.missing + u.estimated + u.unknown + u.pending > 0
    };
    let compare = |a: &&LlmTopItem, b: &&LlmTopItem| {
        match by {
            "errors" => completed(b)
                .then_some(b.errors)
                .cmp(&completed(a).then_some(a.errors)),
            "latency" => b.p95_latency_ms.cmp(&a.p95_latency_ms),
            "requests" => b.requests.cmp(&a.requests),
            "share-performance" => completed(b)
                .then_some(b.ttft_sample_count > 0)
                .cmp(&completed(a).then_some(a.ttft_sample_count > 0))
                .then_with(|| b.average_ttft_ms.partial_cmp(&a.average_ttft_ms).unwrap())
                .then_with(|| b.requests.cmp(&a.requests)),
            _ => b
                .total_tokens
                .cmp(&a.total_tokens)
                .then_with(|| b.requests.cmp(&a.requests)),
        }
        .then_with(|| a.key.cmp(&b.key))
    };
    let mut rows: Vec<_> = items
        .iter()
        .filter(|row| by != "latency" || row.p95_latency_ms.is_some())
        .collect();
    if rows.len() > limit {
        rows.select_nth_unstable_by(limit, compare);
        rows.truncate(limit);
    }
    rows.sort_unstable_by(compare);
    rows.into_iter().cloned().collect()
}
