//! The log row is also the idempotency record. Correct a bucket only after
//! the existing receipt/usage-revision checks have accepted the update.
use super::*;
use crate::db::TransactionBehavior;
use crate::models::ShareRequestLogEntry;
use crate::store::AppStore;
use chrono::Utc;
use std::collections::HashMap;

const DAY: i64 = 86400;
#[derive(PartialEq)]
pub(crate) struct Counted {
    supplier: String,
    model: String,
    day: i64,
}
pub(crate) fn previous(c: &Connection, id: &str) -> Result<Option<Counted>> {
    Ok(c.query_row("SELECT price_supplier, lower(coalesce(nullif(trim(actual_model),''),trim(model))), created_at/86400
        FROM share_request_logs WHERE request_id=?1 AND price_supplier IS NOT NULL",params![id],|r|Ok(Counted{supplier:r.get(0)?,model:r.get(1)?,day:r.get(2)?})).optional()?)
}
fn adjust(c: &Connection, row: &Counted, delta: i64) -> Result<()> {
    if row.day < Utc::now().timestamp() / DAY - 29 {
        return Ok(());
    }
    c.execute(
        "INSERT INTO supplier_model_usage VALUES(?1,?2,?3,?4)
        ON CONFLICT(supplier,model,day) DO UPDATE SET requests=requests+excluded.requests",
        params![row.supplier, row.model, row.day, delta],
    )?;
    if delta < 0 {
        c.execute(
            "DELETE FROM supplier_model_usage WHERE supplier=?1 AND model=?2 AND day=?3 AND requests<=0",
            params![row.supplier, row.model, row.day],
        )?;
    }
    Ok(())
}
fn bound(bindings: &Bindings, app: &str, provider: &str) -> Option<String> {
    bindings
        .apps
        .get(app)
        .filter(|(_, p)| provider.is_empty() || provider == p.id)
        .map(|(s, _)| s.clone())
}
pub(crate) fn record(
    c: &Connection,
    log: &ShareRequestLogEntry,
    old: Option<Counted>,
) -> Result<()> {
    let raw = if log.actual_model.trim().is_empty() {
        &log.model
    } else {
        &log.actual_model
    };
    let mut new = None;
    if !log.is_health_check
        && log.request_kind == "text"
        && let Some(model) = model_key(raw)
    {
        let supplier = if let Some(previous) = &old {
            Some(previous.supplier.clone())
        } else {
            bound(
                &Bindings::share(c, &log.share_id)?,
                &log.app_type,
                &log.provider_id,
            )
        };
        new = supplier.map(|supplier| Counted {
            supplier,
            model,
            day: log.created_at / DAY,
        });
    }
    if old == new {
        return Ok(());
    }
    if let Some(row) = old {
        adjust(c, &row, -1)?;
    }
    if let Some(row) = &new {
        adjust(c, row, 1)?;
    }
    c.execute(
        "UPDATE share_request_logs SET price_supplier=?2 WHERE request_id=?1",
        params![log.request_id, new.map(|v| v.supplier)],
    )?;
    Ok(())
}
pub(crate) fn recent(c: &Connection, at: i64) -> Result<Vec<(String, String, i64)>> {
    Ok(c.prepare("SELECT supplier,model,sum(requests) FROM supplier_model_usage WHERE day BETWEEN ?1-6 AND ?1 GROUP BY supplier,model HAVING sum(requests)>0")?.query_map(params![at/DAY],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<crate::db::Result<_>>()?)
}
pub(crate) async fn maintain(store: &AppStore) -> Result<()> {
    let now = Utc::now().timestamp();
    {
        let c = store.conn.lock().await;
        c.execute(
            "DELETE FROM supplier_model_usage WHERE day<?1 OR requests<=0",
            params![now / DAY - 29],
        )?;
        if c.query_row("SELECT backfilled FROM supplier_price_state", [], |r| {
            r.get::<_, bool>(0)
        })? {
            return Ok(());
        }
    }
    let mut cursor = (now - 7 * DAY, 0_i64);
    loop {
        {
            let c = store.conn.lock().await;
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let rows=tx.prepare("SELECT created_at,rowid,share_id,app_type,provider_id,coalesce(nullif(trim(actual_model),''),model),
                is_health_check=0 AND request_kind='text' AND price_supplier IS NULL
                FROM share_request_logs INDEXED BY idx_share_request_logs_created_at
                WHERE created_at>=?1 AND (created_at,rowid)>(?1,?2) AND created_at<=?3 ORDER BY created_at,rowid LIMIT 128")?
                .query_map(params![cursor.0,cursor.1,now],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,bool>(6)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
            if rows.is_empty() {
                tx.execute("UPDATE supplier_price_state SET backfilled=1", [])?;
                tx.commit()?;
                break;
            }
            let mut cache = HashMap::new();
            for (at, id, share, app, provider, raw, eligible) in rows {
                cursor = (at, id);
                if !eligible {
                    continue;
                }
                if !cache.contains_key(&share) {
                    cache.insert(share.clone(), Bindings::share(&tx, &share)?);
                }
                if let Some(supplier)=bound(&cache[&share],&app,&provider)
                    && let Some(model)=model_key(&raw)
                    && tx.execute("UPDATE share_request_logs SET price_supplier=?1 WHERE rowid=?2 AND price_supplier IS NULL",params![supplier,id])?==1{
                    adjust(&tx,&Counted{supplier,model,day:at/DAY},1)?;
                }
            }
            tx.commit()?;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Ok(())
}
