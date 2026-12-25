//! Where a conversation lives. Unlike a confirmed session it says nothing about
//! who wrote the history, so it holds from the first request on, whatever the
//! Key, and survives a changed listing. It shares the table of sessions.
use super::*;

const TTL_MS: i64 = 3_600_000;

/// Why the conversation is on another Share this time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Absence {
    /// Not on offer for this model, such as after a switch of models.
    Missing,
    /// Full for a moment. The next turn goes back.
    Busy,
    /// Resting, refused, blocked or over the price cap.
    Gone,
}

pub(super) struct Home {
    pub share: String,
    pub pool: String,
}

fn keys(id: &str, model: &str) -> [String; 2] {
    [format!("home/{id}/{model}"), format!("home/{id}")]
}

/// The place of this model comes first. A conversation that tries another
/// model starts where it already is.
pub(super) fn find(c: &Connection, id: &str, model: &str, now: i64) -> Result<Option<Home>> {
    for key in keys(id, model) {
        let row = c
            .query_row(
                "SELECT share_id,binding FROM token_market_sessions WHERE session_key=?1 AND expires_ms>?2",
                params![key, now],
                |r| {
                    Ok(Home {
                        share: r.get(0)?,
                        pool: r.get(1)?,
                    })
                },
            )
            .optional()?;
        if row.is_some() {
            return Ok(row);
        }
    }
    Ok(None)
}

fn put(c: &Connection, key: &str, (share, pool): (&str, &str), now: i64) -> Result<()> {
    c.execute(
        "INSERT INTO token_market_sessions(session_key,share_id,binding,expires_ms) VALUES(?1,?2,?3,?4)
         ON CONFLICT(session_key) DO UPDATE SET share_id=?2,binding=?3,expires_ms=?4",
        params![key, share, pool, now + TTL_MS],
    )?;
    Ok(())
}

/// Remember the choice. A Share borrowed while the home is full is not a move.
pub(super) fn settle(
    c: &Connection,
    id: &str,
    model: &str,
    home: Option<&Home>,
    absence: Absence,
    chosen: (&str, &str),
    now: i64,
) -> Result<()> {
    let [own, any] = keys(id, model);
    let stays = home.is_some_and(|h| h.share == chosen.0);
    if home.is_some() && !stays && absence == Absence::Busy {
        c.execute(
            "UPDATE token_market_sessions SET expires_ms=?3 WHERE session_key IN (?1,?2) AND expires_ms>?4",
            params![own, any, now + TTL_MS, now],
        )?;
        return Ok(());
    }
    put(c, &own, chosen, now)?;
    // Other models keep their place unless the Share itself was given up.
    let shared: Option<String> = c
        .query_row(
            "SELECT share_id FROM token_market_sessions WHERE session_key=?1 AND expires_ms>?2",
            params![any, now],
            |r| r.get(0),
        )
        .optional()?;
    let left = home.is_some_and(|h| {
        !stays && absence == Absence::Gone && shared.as_deref() == Some(h.share.as_str())
    });
    if shared.is_none() || left || (stays && shared.as_deref() == Some(chosen.0)) {
        put(c, &any, chosen, now)?;
    } else {
        c.execute(
            "UPDATE token_market_sessions SET expires_ms=?2 WHERE session_key=?1",
            params![any, now + TTL_MS],
        )?;
    }
    Ok(())
}

/// What the refusal of a home already tried on this order means for it.
pub(super) fn declined(c: &Connection, order: &str, pool: &str) -> Result<Absence> {
    let effect: Option<String> = c
        .query_row(
            "SELECT effect FROM token_market_attempts WHERE order_id=?1 AND pool=?2 ORDER BY position DESC LIMIT 1",
            params![order, pool],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(match effect.as_deref() {
        // A full Share, grant or account, or a binding edited meanwhile.
        Some("share" | "grant" | "busy" | "neutral") => Absence::Busy,
        _ => Absence::Gone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_missing_at_home_does_not_drag_the_conversation_away() {
        let c = crate::test_support::database().unwrap();
        let find = |model, at| find(&c, "chat", model, at).unwrap().map(|h| h.share);
        let settle = |model, absence, share, at| {
            let was = super::find(&c, "chat", model, at).unwrap();
            settle(&c, "chat", model, was.as_ref(), absence, (share, share), at).unwrap();
        };
        settle("one", Absence::Missing, "a", 1);
        assert_eq!(find("two", 1).as_deref(), Some("a"));
        settle("two", Absence::Missing, "b", 1);
        assert_eq!(find("one", 1).as_deref(), Some("a"));
        assert_eq!(find("two", 1).as_deref(), Some("b"));
        assert_eq!(find("three", 1).as_deref(), Some("a"));
        // A Share that only stood in changes nothing.
        settle("one", Absence::Busy, "c", 1);
        assert_eq!(find("one", 1).as_deref(), Some("a"));
        settle("one", Absence::Gone, "b", 1);
        assert_eq!(find("three", 1).as_deref(), Some("b"));
        // Every turn extends the hour.
        settle("one", Absence::Missing, "b", TTL_MS);
        assert_eq!(find("one", TTL_MS + 1).as_deref(), Some("b"));
        assert_eq!(find("two", TTL_MS + 2), Some("b".into()));
        assert_eq!(find("one", 2 * TTL_MS), None);
    }
}
