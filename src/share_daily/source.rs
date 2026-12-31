//! A seller may sell what a self-entered address answers. Buyers are told so,
//! and whether the site owner has checked it for the Token Market.
use super::*;
use crate::{share_market::daily::DailyShare, token_market::admission};

/// Nothing for an ordinary source. `verification` is filled in for a whole
/// answer at once by `attach`.
pub(super) fn view(share: &DailyShare) -> Option<Value> {
    share
        .custom
        .then(|| json!({"custom": true, "name": share.custom_name, "verification": null}))
}

/// Every `source` in an answer, with the Share or, where buyers may not see
/// that, the offer it belongs to.
fn sources<'a>(value: &'a mut Value, owner: &str, found: &mut Vec<(String, &'a mut Value)>) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| sources(item, owner, found)),
        Value::Object(fields) => {
            let owner = ["shareId", "offerId", "id"]
                .iter()
                .find_map(|key| fields.get(*key)?.as_str())
                .unwrap_or(owner)
                .to_owned();
            for (key, value) in fields.iter_mut() {
                if key != "source" {
                    sources(value, &owner, found);
                } else if value["custom"] == true {
                    found.push((owner.clone(), value));
                }
            }
        }
        _ => {}
    }
}

/// Adds the public part of valid checks, in one read however long the answer.
/// `market` is the account of this site that they were made for.
pub(crate) fn attach(c: &Connection, market: &str, view: &mut Value, ts: i64) -> Result<()> {
    let mut found = Vec::new();
    sources(view, "", &mut found);
    let (keys, mut found): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    for (index, badge) in admission::badges_for(c, market, &keys, ts)? {
        found[index]["verification"] = badge;
    }
    Ok(())
}
