//! A buyer-only read model. Never let an error here abort the wallet transaction.
use super::*;

fn update(c: &Connection, id: &str, sql: &str, params: impl crate::db::Params) {
    if let Err(error) = c.execute_batch("SAVEPOINT token_conversation") {
        tracing::warn!(%id, %error, "Cannot start Token Market conversation update");
        return;
    }
    let result = c.execute(sql, params).and_then(|changed| {
        if changed != 1 {
            return Err(crate::db::Error::QueryReturnedNoRows);
        }
        c.execute_batch("RELEASE token_conversation")
    });
    if let Err(error) = result {
        let rollback =
            c.execute_batch("ROLLBACK TO token_conversation; RELEASE token_conversation");
        tracing::warn!(%id, %error, ?rollback, "Token Market conversation update failed");
    }
}

pub(super) fn start(c: &Connection, id: &str, tool: Option<crate::agent_detect::AgentKey>) {
    update(
        c,
        id,
        "INSERT INTO token_market_conversations
         SELECT buyer,session,key_id,model,started_ms,started_ms,1,0,0,0,1,?2
         FROM token_market_orders WHERE id=?1
         ON CONFLICT DO UPDATE SET first_ms=min(first_ms,excluded.first_ms),
           last_ms=max(last_ms,excluded.last_ms),requests=requests+1,active=active+1,
           tool=CASE WHEN tool!=excluded.tool THEN '' ELSE coalesce(tool,excluded.tool) END",
        params![id, tool.map(|agent| agent.display_name())],
    );
}

pub(super) fn settle(c: &Connection, id: &str) {
    update(
        c,
        id,
        "UPDATE token_market_conversations AS t SET active=t.active-1,
           failed=t.failed+o.failed,tokens=t.tokens+o.tokens,paid_units=t.paid_units+o.paid_units
         FROM token_market_conversation_orders AS o WHERE o.id=?1
           AND (t.buyer,t.session,t.key_id,t.model)=(o.buyer,o.session,o.key_id,o.model)",
        params![id],
    );
}

pub(super) fn refund(c: &Connection, id: &str) {
    update(
        c,
        id,
        "UPDATE token_market_conversations AS t SET paid_units=t.paid_units-o.paid_units
         FROM token_market_orders AS o WHERE o.id=?1
           AND (t.buyer,t.session,t.key_id,t.model)=(o.buyer,o.session,o.key_id,o.model)",
        params![id],
    );
}

const TOTALS: &str = "json_object('id',t.session,'keyIds',json_group_array(DISTINCT t.key_id),
    'models',json_group_array(DISTINCT t.model),
    'tool',CASE WHEN min(t.tool)=max(t.tool) THEN nullif(min(t.tool),'') END,
    'firstMs',min(t.first_ms),'lastMs',max(t.last_ms),
    'requests',sum(t.requests),'failed',sum(t.failed),'tokens',sum(t.tokens),
    'paidUnits',cast(sum(t.paid_units) AS TEXT),'active',sum(t.active))";

// Walk the recency index to the 51st conversation. Only its newest part
// can represent a session, even when the cursor has passed that part.
// Test the filters for membership, then sum *all* parts on the page.
pub(super) fn list_sql() -> String {
    format!(
        "WITH page AS MATERIALIZED (
        SELECT c.session FROM token_market_conversations c
        WHERE c.buyer=?1 AND (c.last_ms,c.session)<(?2,?3)
          AND NOT EXISTS (SELECT 1 FROM token_market_conversations n
            WHERE n.buyer=?1 AND n.session=c.session
              AND (n.last_ms,n.key_id,n.model)>(c.last_ms,c.key_id,c.model))
          AND ((?4 IS NULL AND ?5 IS NULL) OR EXISTS (SELECT 1 FROM token_market_conversations f
            WHERE f.buyer=?1 AND f.session=c.session
              AND (?4 IS NULL OR f.model=?4) AND (?5 IS NULL OR f.key_id=?5)))
        ORDER BY c.last_ms DESC,c.session DESC LIMIT 51)
        SELECT {TOTALS} FROM page CROSS JOIN token_market_conversations t
        WHERE t.buyer=?1 AND t.session=page.session
        GROUP BY t.session ORDER BY max(t.last_ms) DESC,t.session DESC"
    )
}

pub(super) fn list_tx(
    c: &Connection,
    buyer: &str,
    model: Option<&str>,
    key: Option<&str>,
    before: Option<&str>,
) -> Result<Value> {
    let (ms, id) = panel::cursor(before.filter(|s| !s.is_empty()))?.unwrap_or((i64::MAX, ""));
    let mut items = control::list(
        c,
        &list_sql(),
        params![
            buyer,
            ms,
            id,
            model.filter(|s| !s.is_empty()),
            key.filter(|s| !s.is_empty())
        ],
    )?;
    let more = items.len() > 50;
    items.truncate(50);
    Ok(json!({"items":items,"hasMore":more}))
}

// Also return the whole conversation above a filtered or deep-linked order page.
pub(super) fn one_tx(c: &Connection, buyer: &str, id: &str) -> Result<Value> {
    Ok(control::list(
        c,
        &format!(
            "SELECT {TOTALS} FROM token_market_conversations t
        WHERE t.buyer=?1 AND t.session=?2 GROUP BY t.session"
        ),
        params![buyer, id],
    )?
    .pop()
    .unwrap_or(Value::Null))
}
