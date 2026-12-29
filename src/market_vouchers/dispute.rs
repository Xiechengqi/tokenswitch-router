//! One order's immutable events, in signing order even when timestamps tie.
use super::*;

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub(super) enum Target {
    Buyer,
    Seller,
    Both,
}

impl Target {
    pub(super) fn event(self) -> &'static str {
        match self {
            Self::Buyer => "askedBuyer",
            Self::Seller => "askedSeller",
            Self::Both => "askedBoth",
        }
    }
}

#[derive(Serialize)]
struct Entry {
    action: String,
    at: String,
    note: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct Dispute {
    kind: String,
    opened_by: String,
    opened_at: String,
    buyer: Option<Entry>,
    seller: Option<Entry>,
    question: Option<Entry>,
    pub question_count: usize,
    decision: Option<Entry>,
    appeal: Option<Entry>,
    review: Option<Entry>,
    buyer_due_at: Option<String>,
    seller_due_at: Option<String>,
}

impl Dispute {
    pub(super) fn check_decision(&self, decision: orders::Decision) -> Result<(), AppError> {
        let (role, due) = if decision == orders::Decision::Deliver {
            ("seller", &self.seller_due_at)
        } else {
            ("buyer", &self.buyer_due_at)
        };
        if let Some(due) = due {
            return Err(AppError::coded_conflict(
                "VOUCHER_DECISION_TOO_EARLY",
                "Wait for the other party to respond or for the deadline",
                json!({"role":role,"dueAt":due}),
            ));
        }
        Ok(())
    }

    pub(super) fn can_appeal(&self) -> bool {
        self.decision
            .as_ref()
            .is_some_and(|e| e.action == "falsePayment")
            && self.appeal.is_none()
            && self.review.is_none()
    }

    pub(super) fn pending(&self) -> bool {
        self.appeal.is_some() && self.review.is_none()
    }
}

pub(super) fn due_at(
    role: &str,
    paid_at: Option<&str>,
    opened_at: &str,
) -> Result<String, AppError> {
    after(
        if role == "seller" {
            paid_at.ok_or_else(missing)?
        } else {
            opened_at
        },
        ESCALATION_MINUTES,
    )
}

/// Start with the opening event itself. In particular, restored orders carry
/// the original buyer's evidence on 'paid', before any new dispute.
pub(super) fn summary(c: &Connection, id: &str, time: &str) -> Result<Option<Dispute>, AppError> {
    let mut stmt = c
        .prepare(
            "SELECT e.action,e.created_at,e.note,
           CASE WHEN e.actor=o.buyer THEN 'buyer' WHEN e.actor=o.seller THEN 'seller'
                WHEN e.actor IS NULL THEN 'system' ELSE 'handler' END,o.paid_at,o.state
         FROM market_voucher_orders o JOIN market_voucher_events e ON e.object_id=o.id
         WHERE o.id=?1 AND e.object_kind='order' AND e.id>=(
             SELECT id FROM market_voucher_events WHERE object_kind='order' AND object_id=?1
             AND action IN ('disputed','escalated','late') ORDER BY id DESC LIMIT 1)
         ORDER BY e.id",
        )
        .storage()?;
    let mut rows = stmt
        .query_map(params![id], |r| {
            Ok((
                Entry {
                    action: r.get(0)?,
                    at: r.get(1)?,
                    note: r.get(2)?,
                },
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .storage()?;
    let Some((first, role, paid_at, state)) = rows.next().transpose().storage()? else {
        return Ok(None);
    };
    let mut case = Dispute {
        kind: first.action.clone(),
        opened_by: role.clone(),
        opened_at: first.at.clone(),
        ..Default::default()
    };
    let opened = parse_time(&case.opened_at)?;
    let rest = rows.map(|row| row.map(|(entry, role, _, _)| (entry, role)));
    for row in std::iter::once(Ok((first, role))).chain(rest) {
        let (entry, role) = row.storage()?;
        match entry.action.as_str() {
            "disputed" | "late" | "note"
                if !entry.note.trim().is_empty() && parse_time(&entry.at)? >= opened =>
            {
                match role.as_str() {
                    "buyer" => case.buyer = Some(entry),
                    "seller" => case.seller = Some(entry),
                    _ => {}
                }
            }
            "askedBuyer" | "askedSeller" | "askedBoth" => {
                case.question = Some(entry);
                case.question_count += 1;
            }
            "delivered" | "returned" | "falsePayment" | "lateClosed" if role == "handler" => {
                case.decision = Some(entry)
            }
            "appealed" if role == "buyer" => case.appeal = Some(entry),
            "clearRestriction" | "upheld" => case.review = Some(entry),
            _ => {}
        }
    }
    if state == "disputed" {
        let now = parse_time(time)?;
        let wait = |role| {
            let due = due_at(role, paid_at.as_deref(), &case.opened_at)?;
            Ok::<_, AppError>((now < parse_time(&due)?).then_some(due))
        };
        if case.buyer.is_none() {
            case.buyer_due_at = wait("buyer")?;
        }
        if case.seller.is_none() && case.kind != "escalated" {
            case.seller_due_at = wait("seller")?;
        }
    }
    Ok(Some(case))
}
