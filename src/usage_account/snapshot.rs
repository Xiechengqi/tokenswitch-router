//! Private usage reads. A file open failure must not turn a large scan into
//! a writer lock. The only single-handle databases are in-memory tests.
use super::*;
use crate::model_price_catalog::PricingCatalog;

pub(super) struct ConsumerView {
    pub overview: AccountUsageResponse,
    pub list: conversations::List,
    pub evidence: misses::Evidence,
    pub ranges: conversations::Ranges,
}

impl AppStore {
    pub(super) async fn with_usage_snapshot<R, T: Send + 'static>(
        &self,
        window: AccountUsagePeriodWindow,
        read: impl FnOnce(
            &Connection,
            &Arc<PricingCatalog>,
            &AccountUsagePeriodWindow,
        ) -> Result<R, AppError>
        + Send
        + 'static,
        finish: impl FnOnce(R, &AccountUsagePeriodWindow) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let db = self.conn.clone();
        let catalog = self.pricing_catalog();
        let permit = db
            .readers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AppError::ServiceUnavailable("Usage is busy".into()))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let reader = db.open_read_only()?;
            let memory = reader.is_none().then(|| db.blocking_lock());
            let c = reader.as_ref().or(memory.as_deref()).unwrap();
            let tx = c.transaction_with_behavior(crate::db::TransactionBehavior::ReadOnly)?;
            let result = read(&tx, &catalog, &window)?;
            tx.commit()?;
            drop(memory);
            finish(result, &window)
        })
        .await
        .map_err(|_| AppError::Internal("Usage read failed".into()))?
    }

    async fn usage_snapshot<T: Send + 'static>(
        &self,
        email: String,
        window: AccountUsagePeriodWindow,
        detail: Option<(String, (i64, i64))>,
        finish: impl FnOnce(Usage, &AccountUsagePeriodWindow) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        self.with_usage_snapshot(
            window,
            move |tx, catalog, window| {
                let mut usage = Usage::new(window, true);
                usage.consumer_log = true;
                usage.conversations.rows = detail.as_ref().map(|_| detail::Rows::default());
                let (start, end) = detail
                    .as_ref()
                    .map(|d| d.1)
                    .unwrap_or((window.start_at.timestamp(), window.end.timestamp()));
                usage.scan(
                    tx,
                    catalog,
                    &email,
                    start,
                    end,
                    detail.as_ref().map(|d| d.0.as_str()),
                )?;
                if detail.is_none() {
                    usage.scan_orders(tx, catalog, &email, window)?;
                }
                Ok(usage)
            },
            finish,
        )
        .await
    }

    pub(crate) async fn usage_conversations(
        &self,
        email: &str,
        period: &str,
    ) -> Result<conversations::List, AppError> {
        Ok(self.consumer_view(email, period).await?.list.clone())
    }

    pub(crate) async fn usage_conversation(
        &self,
        email: &str,
        period: &str,
        id: &str,
    ) -> Result<detail::Detail, AppError> {
        let email = normalize_usage_email(email)?;
        let view = self.consumer_view(&email, period).await?;
        let missing = || AppError::NotFound("Conversation not found".into());
        let bounds = view.ranges.get(id).copied().ok_or_else(missing)?;
        let key = format!("{}:{id}", view.overview.period);
        self.account_usage
            .detail
            .get(&email, &key, async {
                let window = normalize_account_usage_period(&view.overview.period)?;
                self.usage_snapshot(
                    email.clone(),
                    window,
                    Some((id.to_owned(), bounds)),
                    move |usage, _| {
                        let mut conversations = usage.conversations;
                        conversations.resolve(&view.evidence);
                        let summary = conversations.list().0.items.pop().ok_or_else(missing)?;
                        Ok(conversations.rows.unwrap().finish(summary, &view.evidence))
                    },
                )
                .await
            })
            .await
    }

    pub(super) async fn consumer_view(
        &self,
        email: &str,
        period: &str,
    ) -> Result<Arc<ConsumerView>, AppError> {
        let email = normalize_usage_email(email)?;
        let window = normalize_account_usage_period(period)?;
        let period = window.period.clone();
        self.account_usage
            .consumer
            .get(
                &email,
                &period,
                self.usage_snapshot(email.clone(), window, None, |mut usage, window| {
                    let evidence = std::mem::take(&mut usage.conversations.evidence);
                    usage.conversations.resolve(&evidence);
                    let (list, ranges) = usage.conversations.list();
                    Ok(Arc::new(ConsumerView {
                        overview: usage.consumer(window),
                        list,
                        ranges,
                        evidence,
                    }))
                }),
            )
            .await
    }
}

impl Usage {
    pub(super) fn record_snapshot(
        &mut self,
        c: &Connection,
        catalog: &Arc<PricingCatalog>,
        r: Request,
    ) {
        let prices = self.prices.as_mut().unwrap();
        if !r.tokens.is_empty() || r.order.is_some() {
            if !prices.books.contains_key(&r.installation) {
                let book = PriceBook::read(c, &r.installation, catalog.clone()).ok();
                prices.books.insert(r.installation.clone(), book);
            }
            if r.supplier.is_none() && !r.app.is_empty() && !prices.bindings.contains_key(&r.share)
            {
                prices
                    .bindings
                    .insert(r.share.clone(), Bindings::share(c, &r.share).ok());
            }
        }
        self.record(r);
    }
}
