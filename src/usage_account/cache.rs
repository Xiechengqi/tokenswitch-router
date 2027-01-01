use super::*;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};

pub(super) const CACHE_LIMIT: usize = 64;
type Slot<T> = Arc<Mutex<Option<(Instant, T)>>>;

pub(super) struct ViewCache<T>(pub(super) Mutex<HashMap<(String, String), Slot<T>>>);
impl<T> Default for ViewCache<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> ViewCache<T> {
    pub async fn get(
        &self,
        email: &str,
        period: &str,
        compute: impl Future<Output = Result<T, AppError>>,
    ) -> Result<T, AppError> {
        let key = (email.to_owned(), period.to_owned());
        let slot = {
            let mut cache = self.0.lock().await;
            if cache.len() >= CACHE_LIMIT && !cache.contains_key(&key) {
                // Never evict a running computation or any of its waiters.
                let oldest = cache
                    .iter()
                    .filter(|(_, s)| Arc::strong_count(s) == 1)
                    .min_by_key(|(_, s)| s.try_lock().ok()?.as_ref().map(|(at, _)| *at))
                    .map(|(k, _)| k.clone())
                    .ok_or_else(|| AppError::ServiceUnavailable("Usage is busy".into()))?;
                cache.remove(&oldest);
            }
            cache.entry(key).or_default().clone()
        };
        let mut result = slot.lock().await;
        if let Some((at, data)) = result.as_ref()
            && at.elapsed() < Duration::from_secs(60)
        {
            return Ok(data.clone());
        }
        let data = compute.await?;
        *result = Some((Instant::now(), data.clone()));
        Ok(data)
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    pub(super) card: ViewCache<PublicUsageResponse>,
    pub(super) global: ViewCache<GlobalUsageResponse>,
    pub(super) site_users: ViewCache<site_users::SiteUsers>,
    pub(super) provider: ViewCache<ProviderUsageResponse>,
    pub(super) detail: ViewCache<detail::Detail>,
    pub(super) consumer: ViewCache<Arc<ConsumerView>>,
}
