use super::*;
use crate::market_notifications::{LocalizedCopy, enqueue_user_notification_tx, opted_out_tx};
use std::collections::BTreeMap;

const KIND: &str = "market_maintenance";

fn affected(c: &Connection, client: &str, ts: i64) -> Result<BTreeMap<String, Vec<Value>>> {
    let mut groups = BTreeMap::new();
    for (user,item) in rows(c,
        "SELECT d.buyer_user_id,'daily',d.id,coalesce(s.subdomain,'Share')
         FROM share_daily_subscriptions d JOIN shares s USING(share_id,installation_id)
         WHERE d.installation_id=?1 AND d.kind='paid' AND d.status IN ('active','renewing','pending')
         UNION ALL SELECT r.renter_user_id,'seat',r.id,coalesce(s.subdomain,'Share')
         FROM share_market_subscriptions r JOIN shares s USING(share_id,installation_id)
         WHERE r.installation_id=?1 AND (r.status IN ('active_prepaid','active_postpaid') OR (r.status='active' AND coalesce(r.cycle_price_minor,r.daily_rate_minor)>0)) AND r.released_at IS NULL
           AND NOT EXISTS(SELECT 1 FROM market_platform_contracts k WHERE k.product_kind='share'
             AND k.product_ref=r.id AND k.status='trialing')
         UNION ALL SELECT buyer_id,'lease',id,NULL FROM online_client_leases
         WHERE installation_id=?1 AND state IN ('starting','active') AND released_at IS NULL
           AND cutoff_at IS NULL AND grant_until>?2 ORDER BY 2,4,3",
        params![client,ts/1000],|r|Ok((r.get::<_,String>(0)?,json!({
            "kind":r.get::<_,String>(1)?,"id":r.get::<_,String>(2)?,"share":r.get::<_,Option<String>>(3)?
        }))))? {
        groups.entry(user).or_insert_with(Vec::new).push(item);
    }
    Ok(groups)
}

pub(super) fn impact(c: &Connection, client: &str, ts: i64) -> Result<Value> {
    let groups = affected(c, client, ts)?;
    let buyers = groups
        .values()
        .filter(|items| items.iter().any(|p| p["kind"] != "lease"))
        .count();
    let shares = groups
        .values()
        .flatten()
        .filter(|p| p["kind"] != "lease")
        .count();
    let tenants = groups
        .values()
        .flatten()
        .filter(|p| p["kind"] == "lease")
        .count();
    let tokens:i64=c.query_row("SELECT count(*) FROM token_market_listings WHERE installation=?1
        AND applied_ms IS NOT NULL AND retired_ms IS NULL AND (expires_ms IS NULL OR expires_ms>?2)",
        params![client,ts],|r|r.get(0))?;
    Ok(json!({"buyers":buyers,"shares":shares,"tenants":tenants,"tokens":tokens}))
}

pub(super) fn notify(c: &Connection, id: &str, action: &str, ts: i64) -> Result<()> {
    let (client,start,end,reason,revision)=c.query_row(
        "SELECT installation_id,start_ms,end_ms,reason,revision FROM market_maintenance WHERE id=?1",
        params![id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,
            r.get::<_,String>(3)?,r.get::<_,i64>(4)?)))?;
    for (user, mut items) in affected(c, &client, ts)? {
        if opted_out_tx(c, &user, KIND)? {
            continue;
        }
        let shares = !opted_out_tx(c, &user, "share_daily_down")?;
        let leases = !opted_out_tx(c, &user, "client_lease_down")?;
        items.retain(|item| {
            if item["kind"] == "lease" {
                leases
            } else {
                shares
            }
        });
        if items.is_empty() {
            continue;
        }
        enqueue_user_notification_tx(
            c,
            "buyer",
            &user,
            KIND,
            KIND,
            id,
            &format!("maintenance:{id}:{revision}:{action}:{user}"),
            json!({"action":action,"revision":revision,"startMs":start,"endMs":end,
                "reason":reason,"items":items}),
            &time(ts)?,
        )?;
    }
    Ok(())
}

pub(crate) fn current_tx(c: &Connection, user: &str, p: &Value, ts: i64) -> Result<bool> {
    let client = c
        .query_row(
            "SELECT installation_id FROM market_maintenance WHERE id=?1 AND revision=?2
        AND ((?3='cancelled' AND status='cancelled') OR (status='open' AND end_ms>?4
         AND (?3!='reminder' OR start_ms>?4)))",
            params![
                p["notificationObjectId"].as_str(),
                p["revision"].as_i64(),
                p["action"].as_str(),
                ts
            ],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(client) = client else {
        return Ok(false);
    };
    let groups = affected(c, &client, ts)?;
    let Some(live) = groups.get(user) else {
        return Ok(false);
    };
    // One product that ended meanwhile must not silence the others.
    for item in p["items"].as_array().into_iter().flatten() {
        let switch = if item["kind"] == "lease" {
            "client_lease_down"
        } else {
            "share_daily_down"
        };
        if live.contains(item) && !opted_out_tx(c, user, switch)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn copy(p: &Value, external: bool) -> Option<LocalizedCopy> {
    let (zh, en) = match p["action"].as_str()? {
        "scheduled" => ("已安排维护", "Maintenance scheduled"),
        "changed" => ("维护时间已更改", "Maintenance rescheduled"),
        "cancelled" => ("维护已取消", "Maintenance cancelled"),
        "extended" => ("维护已延长", "Maintenance extended"),
        "reminder" => ("维护即将开始", "Maintenance starts soon"),
        _ => return None,
    };
    let (reason_zh, reason_en) = match p["reason"].as_str()? {
        "upgrade" => ("重启或升级", "Restart or upgrade"),
        "network" => ("换网络", "Network change"),
        "move" => ("搬机器", "Moving the machine"),
        _ => ("其他", "Other"),
    };
    let at = |key: &str| {
        DateTime::from_timestamp_millis(p[key].as_i64()?).map(|d| {
            d.format(if external {
                "%Y-%m-%d %H:%M UTC"
            } else {
                "%m-%d %H:%M"
            })
            .to_string()
        })
    };
    let range = format!(
        "{}–{}{}",
        at("startMs")?,
        at("endMs")?,
        if external { "" } else { " UTC" }
    );
    let items = p["items"].as_array()?;
    let list = |lease, sep, zh| {
        let shown = if external {
            items.len().min(10)
        } else {
            items.len()
        };
        let mut names = items[..shown]
            .iter()
            .map(|v| v["share"].as_str().unwrap_or(lease))
            .collect::<Vec<_>>()
            .join(sep);
        if shown < items.len() {
            names += &if zh {
                format!(" 等 {} 项", items.len())
            } else {
                format!(" and {} more", items.len() - shown)
            };
        }
        names
    };
    Some(LocalizedCopy {
        title_zh: zh.into(),
        title_en: en.into(),
        zh: format!(
            "{}。{range}。{reason_zh}。",
            list("租用的 Client", "、", true)
        ),
        en: format!(
            "{}. {range}. {reason_en}.",
            list("Client rental", ", ", false)
        ),
    })
}
