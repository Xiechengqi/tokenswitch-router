//! The order someone set by hand for one model. The Router owner's order covers
//! every Share. Without one, a seller may order their own Shares, which can
//! only make a Share wait longer: never may it overtake another seller's.
use super::*;
use std::collections::HashMap;

/// The owner of the order that covers every seller.
pub(in crate::token_market) const SITE: &str = "";

#[derive(Default)]
pub(in crate::token_market) struct Manual {
    site: HashMap<String, usize>,
    sellers: HashMap<String, HashMap<String, usize>>,
    /// What the listed Shares count as in the price comparison.
    lifted: HashMap<String, i128>,
}

impl Manual {
    pub fn read(c: &Connection, model: &str) -> Result<Self> {
        let rows = c
            .prepare("SELECT owner,shares_json FROM token_market_route_orders WHERE model=?1")?
            .query_map(params![model], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        let mut out = Self::default();
        for (owner, shares) in rows {
            let places: HashMap<_, _> = decode::<Vec<String>>(&shares)?
                .into_iter()
                .enumerate()
                .map(|(i, share)| (share, i))
                .collect();
            if places.is_empty() {
                continue;
            }
            if owner == SITE {
                out.site = places;
            } else {
                out.sellers.insert(owner, places);
            }
        }
        if !out.site.is_empty() {
            out.sellers.clear();
        }
        Ok(out)
    }
    pub fn active(&self) -> bool {
        !self.site.is_empty() || !self.sellers.is_empty()
    }
    /// Going down the owner's list the comparison price never falls, so the
    /// listed Shares keep their order and the others still go by price. It takes
    /// list prices: a usage finding does not move a Share out of this order.
    pub fn compare<'a>(&mut self, costs: impl Iterator<Item = (&'a str, i128)>) {
        let mut listed: Vec<_> = costs
            .filter_map(|(share, cost)| Some((*self.site.get(share)?, share, cost)))
            .collect();
        listed.sort();
        let mut top = i128::MIN;
        for (_, share, cost) in listed {
            top = top.max(cost);
            self.lifted.insert(share.to_owned(), top);
        }
    }
    pub fn cost(&self, share: &str, cost: i128) -> i128 {
        self.lifted.get(share).copied().unwrap_or(cost)
    }
    /// Place in the owner's list. The Shares outside of it follow.
    pub(super) fn place(&self, share: &str) -> usize {
        self.site.get(share).copied().unwrap_or(usize::MAX)
    }
    fn own_place(&self, o: &Offer) -> Option<usize> {
        self.sellers.get(&o.seller)?.get(&o.share).copied()
    }
}

/// `choices` by index, in the order to try them.
pub(super) fn ranking(
    choices: &[Choice<'_>],
    manual: &Manual,
    now: i64,
    pressure: bool,
    quality: bool,
    oldest: i64,
) -> Vec<usize> {
    let maintenance = crate::share_daily::maintenance::snapshot();
    let mut keys: Vec<_> = choices
        .iter()
        .map(|x| {
            let deferred = maintenance.active(&x.offer.binding.installation, now);
            ((deferred, x.rank(manual, pressure, quality, oldest)), 0)
        })
        .collect();
    // One conversation and one circle of accounts stay as they are. Within
    // those, a Share waits for the ones its seller put before it.
    let mut groups = HashMap::<_, Vec<_>>::new();
    for (i, x) in choices.iter().enumerate() {
        if let Some(place) = manual.own_place(x.offer) {
            let group = (&x.offer.seller, keys[i].0.0, x.distance, x.tier);
            groups.entry(group).or_default().push((place, i));
        }
    }
    for mut list in groups.into_values() {
        list.sort_unstable();
        let mut top = keys[list[0].1].0;
        for (place, i) in list {
            top = top.max(keys[i].0);
            keys[i] = (top, place);
        }
    }
    let mut order: Vec<_> = (0..choices.len()).collect();
    order.sort_by_key(|i| keys[*i]);
    order
}

pub(super) fn sorted<'a>(choices: Vec<Choice<'a>>, order: &[usize]) -> Vec<Choice<'a>> {
    let mut slots: Vec<_> = choices.into_iter().map(Some).collect();
    order.iter().filter_map(|i| slots[*i].take()).collect()
}
