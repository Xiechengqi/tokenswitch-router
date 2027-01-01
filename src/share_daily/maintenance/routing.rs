use super::*;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, LazyLock, Mutex, RwLock},
};

#[derive(Default)]
pub(crate) struct Snapshot {
    clients: HashMap<String, Window>,
    shares: HashMap<String, String>,
}

struct Window {
    id: String,
    start: i64,
    end: i64,
    switched: Arc<Mutex<HashSet<String>>>,
}

static PLANS: LazyLock<RwLock<Arc<Snapshot>>> = LazyLock::new(Default::default);

pub(crate) fn snapshot() -> Arc<Snapshot> {
    PLANS.read().unwrap_or_else(|p| p.into_inner()).clone()
}

impl Snapshot {
    pub(super) fn load(c: &Connection, ts: i64, previous: &Self) -> Result<Self> {
        let mut out = Self::default();
        for (client,id,start,end,share) in rows(c,
            "SELECT m.installation_id,m.id,m.start_ms,m.end_ms,s.share_id FROM market_maintenance m
             LEFT JOIN shares s ON s.installation_id=m.installation_id WHERE m.status='open' AND m.end_ms>?1",
            params![ts],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get(2)?,r.get(3)?,r.get::<_,Option<String>>(4)?)))?{
            if let Some(share)=share {out.shares.insert(share,client.clone());}
            out.clients.entry(client.clone()).or_insert_with(|| Window{
                switched:previous.clients.get(&client).filter(|p|p.id==id)
                    .map(|p|p.switched.clone()).unwrap_or_default(),
                id,start,end
            });
        }
        Ok(out)
    }

    pub(crate) fn active(&self, client: &str, ts: i64) -> bool {
        self.clients
            .get(client)
            .is_some_and(|w| (w.start..w.end).contains(&ts))
    }

    fn window(&self, share: &str, ts: i64) -> Option<&Window> {
        let client = self.shares.get(share)?;
        self.clients
            .get(client)
            .filter(|w| (w.start..w.end).contains(&ts))
    }

    pub(crate) fn holds_share(&self, share: &str, ts: i64) -> bool {
        self.window(share, ts).is_some()
    }

    /// Stable partition after normal affinity and balancing. The maintained
    /// target is still present if the alternate fails or is not usable.
    pub(crate) fn defer<'a>(
        &self,
        order: &mut VecDeque<usize>,
        sticky: &mut Option<usize>,
        share: impl Fn(usize) -> &'a str,
        ts: i64,
    ) -> Option<usize> {
        if order.len() < 2 || self.shares.is_empty() {
            return None;
        }
        let original = order[0];
        order
            .make_contiguous()
            .sort_by_key(|i| self.holds_share(share(*i), ts));
        if order[0] == original {
            return None;
        }
        *sticky = None;
        Some(original)
    }

    pub(crate) fn redirected(&self, from: &str, to: &str, user: &str, ts: i64) {
        if self.window(to, ts).is_none()
            && let Some(w) = self.window(from, ts)
        {
            w.switched
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(user.to_owned());
        }
    }

    pub(super) fn switched(&self, client: &str, user: &str) -> bool {
        self.clients.get(client).is_some_and(|w| {
            w.switched
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(user)
        })
    }
}

// Called with the store connection held, after commit. A request takes one
// immutable snapshot and one timestamp, never a database read or a timer.
pub(crate) fn refresh(c: &Connection, ts: i64) -> Result<()> {
    let next = Snapshot::load(c, ts, &snapshot())?;
    *PLANS.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(next);
    Ok(())
}
