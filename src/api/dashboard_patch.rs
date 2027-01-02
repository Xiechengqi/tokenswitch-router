use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::{Arc, LazyLock};

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;

use super::{AppError, DashboardSnapshot, HeaderMap, dashboard_body_and_etag, etag_matches};

pub(super) const HEADER: &str = "x-dashboard-patch";
static HASH: LazyLock<RandomState> = LazyLock::new(RandomState::new);

pub(crate) struct EncodedPatch {
    base: String,
    body: Bytes,
    gzip: Bytes,
}

pub(crate) struct Fingerprint {
    pub(crate) base: String,
    fields: BTreeMap<String, u64>,
    lists: BTreeMap<String, Vec<Row>>,
}

struct Row {
    id: Option<u64>,
    hash: u64,
    fields: Vec<(u64, u64)>,
}

fn value_hash(value: &Value) -> u64 {
    fn feed(value: &Value, h: &mut impl Hasher) {
        std::mem::discriminant(value).hash(h);
        match value {
            Value::Object(fields) => {
                fields.len().hash(h);
                for (k, v) in fields {
                    k.hash(h);
                    feed(v, h);
                }
            }
            Value::Array(items) => {
                items.len().hash(h);
                for item in items {
                    feed(item, h);
                }
            }
            // Number::hash collapses 0, 0.0 and -0.0 despite distinct JSON bytes.
            Value::Number(n) => {
                n.as_i128().hash(h);
                if n.is_f64() {
                    n.as_f64().unwrap().to_bits().hash(h);
                }
            }
            _ => value.hash(h),
        }
    }
    let mut h = HASH.build_hasher();
    feed(value, &mut h);
    h.finish()
}

fn rows(items: &[Value], path: &str) -> Vec<Row> {
    let mut seen = HashMap::new();
    let mut rows: Vec<Row> = Vec::with_capacity(items.len());
    for item in items {
        let mut id = item
            .pointer(path)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| HASH.hash_one(s));
        if let Some(key) = id
            && let Some(previous) = seen.insert(key, rows.len())
        {
            rows[previous].id = None;
            id = None;
        }
        let fields = item
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (HASH.hash_one(k), value_hash(v)))
            .collect();
        rows.push(Row {
            id,
            hash: HASH.hash_one(&fields),
            fields,
        });
    }
    rows
}

impl Fingerprint {
    fn new(value: &Value, etag: &str) -> Self {
        let mut fields = BTreeMap::new();
        let mut lists = BTreeMap::new();
        for (key, value) in value.as_object().unwrap() {
            let path = match key.as_str() {
                "shares" | "tickerShares" => Some("/shareId"),
                "clients" => Some("/installation/id"),
                "recentRequestEvents" => Some("/requestId"),
                _ => None,
            };
            let digest = if let (Some(path), Some(items)) = (path, value.as_array())
                && items.iter().all(Value::is_object)
            {
                let rows = rows(items, path);
                let digest = HASH.hash_one((key, rows.iter().map(|r| r.hash).collect::<Vec<_>>()));
                lists.insert(key.clone(), rows);
                digest
            } else {
                value_hash(value)
            };
            fields.insert(key.clone(), digest);
        }
        Self {
            base: etag.trim_matches('"').into(),
            fields,
            lists,
        }
    }
}

type Fields<'a> = BTreeMap<&'a str, &'a Value>;

#[derive(Serialize)]
#[serde(untagged)]
enum Item<'a> {
    Reuse(usize),
    Update(usize, Fields<'a>),
    Full(&'a Value),
}

fn list_diff<'a>(old: &[Row], new: &[Row], items: &'a [Value]) -> Vec<Item<'a>> {
    let by_id: HashMap<_, _> = old
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((row.id?, (i, row))))
        .collect();
    new.iter()
        .zip(items)
        .map(|(row, item)| {
            let Some(&(i, prior)) = row.id.and_then(|id| by_id.get(&id)) else {
                return Item::Full(item);
            };
            if row.hash == prior.hash {
                return Item::Reuse(i);
            }
            // Both field sequences follow canonical key order. Any leftover old key was deleted.
            let mut prior = prior.fields.iter().peekable();
            let mut changes = Fields::new();
            for ((key, value), (name, digest)) in item.as_object().unwrap().iter().zip(&row.fields)
            {
                if let Some((_, old)) = prior.next_if(|(k, _)| k == name)
                    && old == digest
                {
                    continue;
                }
                changes.insert(key.as_str(), value);
            }
            if prior.next().is_some() {
                Item::Full(item)
            } else {
                Item::Update(i, changes)
            }
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Patch<'a> {
    base: &'a str,
    generated_at: &'a Value,
    set: Fields<'a>,
    unset: Vec<&'a str>,
    lists: BTreeMap<&'a str, Vec<Item<'a>>>,
}

fn diff<'a>(old: &'a Fingerprint, new: &Fingerprint, value: &'a Value) -> Patch<'a> {
    let mut patch = Patch {
        base: &old.base,
        generated_at: &value["generatedAt"],
        set: BTreeMap::new(),
        unset: old
            .fields
            .keys()
            .filter(|k| !new.fields.contains_key(*k))
            .map(String::as_str)
            .collect(),
        lists: BTreeMap::new(),
    };
    for (key, field) in value.as_object().unwrap() {
        if key == "generatedAt" || old.fields.get(key) == new.fields.get(key) {
            continue;
        }
        if let (Some(before), Some(after)) = (old.lists.get(key), new.lists.get(key)) {
            patch
                .lists
                .insert(key, list_diff(before, after, field.as_array().unwrap()));
        } else {
            patch.set.insert(key, field);
        }
    }
    patch
}

pub(super) fn snapshot(
    response: impl Serialize,
    history: Vec<Arc<Fingerprint>>,
) -> Result<DashboardSnapshot, AppError> {
    let (body, etag, value) = dashboard_body_and_etag(response)?;
    let current = Fingerprint::new(&value, &etag);
    let mut snapshot = DashboardSnapshot::new(body, etag);
    if let Some(full) = &snapshot.gzip {
        snapshot.patches = history
            .iter()
            .filter(|old| old.base != current.base)
            .filter_map(|old| {
                let body = serde_json::to_vec(&diff(old, &current, &value)).ok()?;
                let gzip = DashboardSnapshot::compress(&body)?;
                (gzip.len() * 2 < full.len()).then(|| EncodedPatch {
                    base: old.base.clone(),
                    body: body.into(),
                    gzip,
                })
            })
            .collect();
    }
    snapshot.fingerprint = Some(Arc::new(current));
    Ok(snapshot)
}

pub(super) fn select(headers: &HeaderMap, snapshot: &mut DashboardSnapshot) -> bool {
    if headers.get(HEADER).is_some_and(|v| v == "1")
        && let Some(patch) = snapshot
            .patches
            .iter()
            .find(|p| etag_matches(headers, &p.base))
    {
        snapshot.body = patch.body.clone();
        snapshot.gzip = Some(patch.gzip.clone());
        return true;
    }
    false
}

#[cfg(test)]
mod tests;
