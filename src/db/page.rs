//! Request-scoped inputs to the existing single-item checks. Only a page reader
//! installs a Page. A write or a standalone check always reads fresh rows.
use super::*;
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum By {
    Share,
    Client,
    Seller,
    Counterparty,
    Offer,
    Subscription,
    Pool,
    Key,
    Listing,
    Stop,
    Email,
    Endpoint,
    Price,
    Comparison,
    Block,
    Observation,
    Claim,
}

type Rows = Arc<Vec<Row<'static>>>;
type Groups = HashMap<String, Rows>;

#[derive(Default)]
pub(super) struct Page {
    now: Option<chrono::DateTime<chrono::Utc>>,
    keys: HashMap<By, HashSet<String>>,
    parsed: HashMap<(TypeId, String), Box<dyn Any + Send>>,
    results: HashMap<String, Vec<(Vec<types::Value>, Groups)>>,
}

impl Connection {
    pub(crate) fn page(&self) -> Self {
        Self {
            page: Some(Arc::default()),
            ..self.clone()
        }
    }

    pub(crate) fn is_page(&self) -> bool {
        self.page.is_some()
    }

    pub(crate) fn page_time(&self) -> chrono::DateTime<chrono::Utc> {
        self.page.as_ref().map_or_else(chrono::Utc::now, |page| {
            *page
                .lock()
                .unwrap()
                .now
                .get_or_insert_with(chrono::Utc::now)
        })
    }

    /// Reuse parsed objects across different checks on this snapshot. The
    /// concrete result type and its ID together must identify one object.
    pub(crate) fn page_value<T: Clone + Send + 'static, E>(
        &self,
        id: &str,
        load: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let Some(page) = &self.page else {
            return load();
        };
        let key = (TypeId::of::<T>(), id.to_owned());
        if let Some(value) = page
            .lock()
            .unwrap()
            .parsed
            .get(&key)
            .and_then(|v| v.downcast_ref::<T>())
        {
            return Ok(value.clone());
        }
        let value = load()?;
        page.lock()
            .unwrap()
            .parsed
            .insert(key, Box::new(value.clone()));
        Ok(value)
    }

    pub(crate) fn page_keys<'a>(&self, by: By, keys: impl IntoIterator<Item = &'a str>) {
        if let Some(page) = &self.page {
            let mut page = page.lock().unwrap();
            page.keys
                .entry(by)
                .or_default()
                .extend(keys.into_iter().map(str::to_owned));
        }
    }

    // In a grouped query ?1 is the JSON array of IDs and the last column
    // identifies the group. All other parameters belong to the cache key.
    // Preserve the query's row order within each group, including LIMIT-one
    // lookups where the caller takes just the first row.
    fn page_result(&self, by: Option<By>, sql: &str, params: impl Params) -> Result<Rows> {
        let mut args = params.into_values()?;
        let id = if by.is_some() {
            let types::Value::Text(id) = &args[0] else {
                return Err(Error::InvalidColumnType(0));
            };
            id.clone()
        } else {
            String::new()
        };
        let common = &args[usize::from(by.is_some())..];
        let mut ids = None;
        if let Some(page) = &self.page {
            let page = page.lock().unwrap();
            if let Some(entries) = page.results.get(sql)
                && let Some(rows) = entries.iter().find_map(|(values, groups)| {
                    (values == common).then(|| groups.get(&id)).flatten()
                })
            {
                return Ok(rows.clone());
            }
            if let Some(by) = by
                && let Some(keys) = page.keys.get(&by)
                && keys.contains(&id)
            {
                ids = Some(keys.clone());
            }
        }
        let mut groups = Groups::new();
        let values = common.to_vec();
        if by.is_some() {
            let keys = ids.unwrap_or_else(|| HashSet::from([id.clone()]));
            args[0] = types::Value::Text(serde_json::to_string(&keys).expect("string IDs"));
            groups.extend(keys.into_iter().map(|key| (key, Rows::default())));
        }
        for mut row in self.query_owned(sql, args)? {
            let key = if by.is_some() {
                let Some(types::Value::Text(key)) = row.values.pop() else {
                    return Err(Error::InvalidColumnType(row.values.len()));
                };
                key
            } else {
                String::new()
            };
            Arc::get_mut(groups.entry(key).or_default())
                .unwrap()
                .push(row);
        }
        let rows = groups.get(&id).cloned().unwrap_or_default();
        if let Some(page) = &self.page {
            groups.entry(id).or_default();
            page.lock()
                .unwrap()
                .results
                .entry(sql.to_owned())
                .or_default()
                .push((values, groups));
        }
        Ok(rows)
    }

    pub(crate) fn batch_rows<T>(
        &self,
        by: By,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        self.page_result(Some(by), sql, params)?
            .iter()
            .map(map)
            .collect()
    }

    pub(crate) fn batch_row<T>(
        &self,
        by: By,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> Result<T>,
    ) -> Result<T> {
        if self.page.is_none() {
            // No prefetch on standalone checks. Stop at the first row, even
            // when the grouped query orders an entire history.
            let mut args = params.into_values()?;
            let types::Value::Text(id) = &args[0] else {
                return Err(Error::InvalidColumnType(0));
            };
            args[0] = types::Value::Text(serde_json::json!([id]).to_string());
            return self.query_row(sql, args, map);
        }
        let rows = self.page_result(Some(by), sql, params)?;
        map(rows.first().ok_or(Error::QueryReturnedNoRows)?)
    }

    /// A scalar subquery for each ID, including aggregates over an empty set.
    pub(crate) fn batch_scalar<T: FromSql>(
        &self,
        by: By,
        sql: &str,
        params: impl Params,
    ) -> Result<T> {
        if self.page.is_none() {
            return self.query_row(sql, params, |row| row.get(0));
        }
        // These are fixed statements with positional arguments ?1 through ?9.
        debug_assert!(
            !sql.split("?1")
                .skip(1)
                .any(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        );
        let sql = format!(
            "SELECT ({}),ids.value FROM json_each(?1) ids",
            sql.replace("?1", "ids.value")
        );
        self.batch_row(by, &sql, params, |r| r.get(0))
    }

    pub(crate) fn cached_row<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> Result<T>,
    ) -> Result<T> {
        if self.page.is_none() {
            return self.query_row(sql, params, map);
        }
        let rows = self.page_result(None, sql, params)?;
        map(rows.first().ok_or(Error::QueryReturnedNoRows)?)
    }
}
