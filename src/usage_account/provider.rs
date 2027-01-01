use super::*;
use pages::PAGE_SIZE;

// Keep idle Shares too. The Share table has no owner index.
const OWNED: &str = "
    SELECT s.rowid,s.share_id,s.installation_id,coalesce(s.share_name,''),
           nullif(trim(s.subdomain),''),coalesce(i.platform,''),coalesce(i.app_version,''),t.subdomain
    FROM shares s
    LEFT JOIN installations i ON i.id=s.installation_id
    LEFT JOIN installation_client_tunnels t ON t.installation_id=s.installation_id
    WHERE s.rowid>?1 AND lower(trim(s.owner_email))=?2 ORDER BY s.rowid LIMIT ?3";

impl AppStore {
    pub async fn usage_provider(
        &self,
        email: &str,
        period: &str,
    ) -> Result<ProviderUsageResponse, AppError> {
        let email = normalize_usage_email(email)?;
        let window = normalize_account_usage_period(period)?;
        let period = window.period.clone();
        let owner = email.clone();
        let market = self.market_email.trim().to_ascii_lowercase();
        let read = self.with_usage_snapshot(
            window,
            move |c, catalog, window| {
                let mut usage = Usage::new(window, true);
                usage.installations = Some(BTreeMap::new());
                usage.people = Some(people::People::default());
                let mut labels = BTreeMap::new();
                let shares = usage.owned(c, &owner, &mut labels)?;
                usage.scan_shares(c, catalog, &shares, window)?;
                Ok((usage, labels, owner))
            },
            move |(usage, labels, owner), window| {
                Ok(usage.provider(window, labels, &owner, &market))
            },
        );
        self.account_usage.provider.get(&email, &period, read).await
    }
}

impl Usage {
    fn owned(
        &mut self,
        c: &Connection,
        email: &str,
        labels: &mut BTreeMap<String, String>,
    ) -> Result<Vec<String>, AppError> {
        let mut shares = Vec::new();
        let mut statement = c.prepare(OWNED)?;
        let mut cursor = 0i64;
        loop {
            let rows = statement.query_map(params![cursor, email, PAGE_SIZE as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    Share {
                        name: r.get(3)?,
                        subdomain: r.get(4)?,
                        ..Default::default()
                    },
                    installation_label(
                        &r.get::<_, String>(5)?,
                        &r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?.as_deref(),
                    ),
                ))
            })?;
            let mut count = 0;
            for row in rows {
                let (id, share, installation, detail, label) = row?;
                cursor = id;
                count += 1;
                labels.entry(installation.clone()).or_insert(label);
                self.shares.insert((installation, share.clone()), detail);
                shares.push(share);
            }
            if count < PAGE_SIZE {
                break;
            }
        }
        Ok(shares)
    }

    fn provider(
        self,
        window: &AccountUsagePeriodWindow,
        mut labels: BTreeMap<String, String>,
        owner: &str,
        market: &str,
    ) -> ProviderUsageResponse {
        let daily = self.buckets(window);
        let unpriced_models = self.unpriced();
        let people = self.people.unwrap_or_default();
        let (failed_requests, cancelled_requests) = (people.failed, people.cancelled);
        let (split, people, people_rest) = people.finish(window, owner, market, &self.shares);
        let mut totals = self.installations.unwrap_or_default();
        let mut grouped = BTreeMap::<String, Vec<ProviderShareUsage>>::new();
        for ((installation, share_id), share) in self.shares {
            let mut callers = share
                .callers
                .into_iter()
                .map(|(email, c)| {
                    let kind = people::kind(&email, owner, market).map(str::to_owned);
                    let t = c.tokens;
                    UsageCallerRow {
                        email,
                        kind,
                        input_tokens: t.input,
                        output_tokens: t.output,
                        cache_read_tokens: t.cache_read,
                        cache_creation_tokens: t.cache_write,
                        total_tokens: t.total(),
                        value: c.value(),
                    }
                })
                .collect::<Vec<_>>();
            callers.sort_by_key(|c| std::cmp::Reverse(c.total_tokens));
            let t = share.totals.tokens;
            grouped
                .entry(installation)
                .or_default()
                .push(ProviderShareUsage {
                    share_id,
                    share_name: share.name,
                    subdomain: share.subdomain,
                    input_tokens: t.input,
                    output_tokens: t.output,
                    cache_read_tokens: t.cache_read,
                    cache_creation_tokens: t.cache_write,
                    total_tokens: t.total(),
                    value: share.totals.value(),
                    models: models(share.models),
                    callers,
                });
        }
        let mut installations = grouped
            .into_iter()
            .map(|(installation_id, mut shares)| {
                shares.sort_by_key(|s| std::cmp::Reverse(s.total_tokens));
                let c = totals.remove(&installation_id).unwrap_or_default();
                let t = c.tokens;
                ProviderInstallationUsage {
                    label: labels
                        .remove(&installation_id)
                        .unwrap_or_else(|| installation_id.clone()),
                    installation_id,
                    input_tokens: t.input,
                    output_tokens: t.output,
                    cache_read_tokens: t.cache_read,
                    cache_creation_tokens: t.cache_write,
                    total_tokens: t.total(),
                    value: c.value(),
                    shares,
                }
            })
            .collect::<Vec<_>>();
        installations.sort_by_key(|i| std::cmp::Reverse(i.total_tokens));
        let t = self.totals.tokens;
        ProviderUsageResponse {
            period: window.period.clone(),
            bucket_granularity: window.bucket_granularity.clone(),
            days: window.days,
            input_tokens: t.input,
            output_tokens: t.output,
            cache_read_tokens: t.cache_read,
            cache_creation_tokens: t.cache_write,
            total_tokens: t.total(),
            value: self.totals.value(),
            amounts: self.totals.amounts(),
            empty_requests: self.empty,
            unpriced_models,
            installations,
            failed_requests,
            cancelled_requests,
            split,
            people_total: people.len() + people_rest.count,
            people,
            people_rest,
            daily,
        }
    }
}
