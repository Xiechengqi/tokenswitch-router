//! Page only after personalized eligibility, service health and all filters
//! have been evaluated. The original unpaged API remains available.
use super::*;
use serde_json::json;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Search {
    page: usize,
    limit: usize,
    q: String,
    families: String,
    owners: String,
    sort: String,
    rentable: bool,
    provider: String,
}

fn matches(l: &ListingView, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let includes = |v: &str| v.to_lowercase().contains(needle);
    [
        l.share_name.as_str(),
        &l.subdomain,
        &l.owner_email,
        &l.provider_identity.display_name,
    ]
    .into_iter()
    .any(includes)
        || l.app_capabilities.iter().any(|a| {
            includes(&a.app)
                || a.models.iter().any(|v| includes(v))
                || [
                    &a.provider_name,
                    &a.provider_type,
                    &a.subscription_level,
                    &a.upstream_model,
                ]
                .into_iter()
                .flatten()
                .any(|v| includes(v))
        })
}
fn order(l: &ListingView, sort: &str, viewer: bool, ranked: bool) -> (i64, i64, i64) {
    let available = || {
        l.seats.iter().filter(|s| {
            if viewer {
                s.can_rent
            } else {
                s.publicly_available
            }
        })
    };
    let price = |s: &SeatView| {
        s.cycle_price_minor
            .or_else(|| s.daily_rate_minor.map(|n| n.saturating_mul(30)))
            .unwrap_or(0)
    };
    let a = &l.availability_24h;
    let service = if !l.share_online || l.service_state == "unavailable" {
        3
    } else if !a.sufficient_coverage {
        2
    } else if l.service_state == "degraded" {
        1
    } else {
        0
    };
    let rate = -(a.verified_rate.unwrap_or(-1.) * 10000.) as i64;
    match sort {
        "idle" => (-(available().count() as i64), 0, 0),
        "price" => (available().map(price).min().unwrap_or(i64::MAX), 0, 0),
        "discount" => {
            let best = available()
                .filter_map(|s| {
                    let limit = s
                        .value_quota
                        .as_ref()?
                        .limit_usd_micros
                        .parse::<i128>()
                        .ok()?;
                    let (n, d) = match s.token_period {
                        ShareTokenPeriod::Day => (30, 1),
                        ShareTokenPeriod::Week | ShareTokenPeriod::SevenDays => (30, 7),
                        ShareTokenPeriod::CalendarMonth
                        | ShareTokenPeriod::BillingMonth
                        | ShareTokenPeriod::ThirtyDays => (1, 1),
                        _ => return None,
                    };
                    if price(s) <= 0 || limit <= 0 {
                        return None;
                    }
                    i64::try_from(i128::from(price(s)) * 100_000_000 * d / (limit * n)).ok()
                })
                .min()
                .unwrap_or(i64::MAX);
            (best, 0, 0)
        }
        "uptime" => (service, rate, -i64::from(a.observed_checks)),
        _ => {
            // Sparse request samples never outrank a measured service.
            let rank = if ranked && l.rank_state == "ranked" {
                l.rank_position.unwrap_or(i64::MAX)
            } else {
                i64::MAX
            };
            let success = if l.performance.outcome_count >= 20 {
                -(i64::from(l.performance.success_count) * 10000
                    / i64::from(l.performance.outcome_count))
            } else {
                0
            };
            (service, rank, success)
        }
    }
}
pub(super) fn page(
    c: &mut ShareMarketCatalog,
    search: Search,
    viewer: bool,
) -> Result<(), AppError> {
    if search.page == 0 {
        return Ok(());
    }
    if search.q.len() > 512 || search.owners.len() > 8192 || search.families.len() > 1024 {
        return Err(AppError::BadRequest("Share filters too long".into()));
    }
    let needle = search.q.trim().to_lowercase();
    let limit = if search.limit == 0 {
        12
    } else {
        search.limit.min(100)
    };
    let mut owners = BTreeSet::new();
    let mut counts = BTreeMap::<String, usize>::new();
    let mut matches_before_family = 0;
    c.listings.retain(|l| {
        if l.viewer_subscription_id.is_some()
            || (!search.provider.is_empty()
                && l.market_provider_id.as_deref() != Some(&search.provider))
        {
            return false;
        }
        owners.insert(l.owner_email.clone());
        let family = &l.provider_identity.category;
        let count = counts.entry(family.clone()).or_default();
        if !matches(l, &needle)
            || (search.rentable
                && !l.seats.iter().any(|s| {
                    if viewer {
                        s.can_rent
                    } else {
                        s.publicly_available
                    }
                }))
            || (!search.owners.is_empty()
                && !search
                    .owners
                    .split(',')
                    .any(|v| v.eq_ignore_ascii_case(&l.owner_email)))
        {
            return false;
        }
        *count += 1;
        matches_before_family += 1;
        search.families.is_empty() || search.families.split(',').any(|v| v == family)
    });
    let ranked = c.recommendation_mode == "on";
    c.listings.sort_by_cached_key(|l| {
        (
            order(l, &search.sort, viewer, ranked),
            std::cmp::Reverse(l.created_at.clone()),
            std::cmp::Reverse(l.id.clone()),
        )
    });
    let total = c.listings.len();
    let page = search.page.min(total.div_ceil(limit).max(1));
    c.listings = c
        .listings
        .drain(..)
        .skip((page - 1) * limit)
        .take(limit)
        .collect();
    c.directory = Some(
        json!({"page":page,"total":total,"beforeFamily":matches_before_family,"limit":limit,"families":counts,"owners":owners}),
    );
    Ok(())
}
