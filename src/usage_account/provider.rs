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
        self.account_usage
            .provider
            .get(&email, &window.period, self.provider_usage(&email, &window))
            .await
    }

    async fn provider_usage(
        &self,
        email: &str,
        window: &AccountUsagePeriodWindow,
    ) -> Result<ProviderUsageResponse, AppError> {
        let mut usage = Usage::new(window, true);
        usage.installations = Some(BTreeMap::new());
        let mut labels = BTreeMap::new();
        let mut cursor = 0i64;
        loop {
            let c = self.conn.lock().await;
            let mut statement = c.prepare(OWNED)?;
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
            drop(c);
            let mut count = 0;
            for row in rows {
                let (id, share, installation, detail, label) = row?;
                cursor = id;
                count += 1;
                labels.entry(installation.clone()).or_insert(label);
                usage.shares.insert((installation, share.clone()), detail);
                usage.read_share(self, &share, window).await?;
                tokio::task::yield_now().await;
            }
            if count < PAGE_SIZE {
                break;
            }
        }
        Ok(usage.provider(
            window,
            labels,
            email,
            &self.market_email.trim().to_ascii_lowercase(),
        ))
    }
}

impl Usage {
    fn provider(
        self,
        window: &AccountUsagePeriodWindow,
        mut labels: BTreeMap<String, String>,
        owner: &str,
        market: &str,
    ) -> ProviderUsageResponse {
        let daily = self.buckets(window);
        let unpriced_models = self.unpriced();
        let mut totals = self.installations.unwrap_or_default();
        let mut grouped = BTreeMap::<String, Vec<ProviderShareUsage>>::new();
        for ((installation, share_id), share) in self.shares {
            let mut callers = share
                .callers
                .into_iter()
                .map(|(email, c)| {
                    let kind = if email == market {
                        Some("tokenMarket".into())
                    } else if email == owner {
                        Some("owner".into())
                    } else {
                        None
                    };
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
            daily,
        }
    }
}
