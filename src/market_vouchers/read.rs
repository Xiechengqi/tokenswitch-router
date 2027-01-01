use super::*;
use crate::db::Params;

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Query {
    pub view: String,
    pub id: String,
    before: String,
    search: String,
    /// `orders` only: "buyer" or "seller" keeps one side of the caller's orders.
    role: String,
    /// `cards` only: one face value (minor units); 0 is all.
    face: i64,
    /// `cards` only: "" is the caller's current cards (unused, listed and
    /// reserved); otherwise one of `CARD_STATES`.
    state: String,
}
/// "held" and "listed" leave frozen cards out; "held" also leaves out cards
/// handed to someone off the platform, which "handedOff" lists (unfrozen),
/// and cards whose shown code awaits the holder's word on where it went,
/// which "handoffReview" lists (unfrozen); "frozen" is the caller's frozen
/// unused or listed cards; "spent" is "redeemed" and "exported" together
/// (the buyer's history under "My cards").
const CARD_STATES: [&str; 9] = [
    "held",
    "listed",
    "locked",
    "frozen",
    "handedOff",
    "handoffReview",
    "redeemed",
    "exported",
    "spent",
];
pub(super) fn json_rows<P: Params>(
    c: &Connection,
    sql: &str,
    args: P,
) -> Result<Vec<Value>, AppError> {
    let rows = c
        .prepare(sql)
        .storage()?
        .query_map(args, |r| r.get::<_, String>(0))
        .storage()?
        .collect::<crate::db::Result<Vec<_>>>()
        .storage()?;
    rows.into_iter()
        .map(|row| {
            serde_json::from_str(&row)
                .map_err(|_| AppError::Internal("Invalid voucher projection".into()))
        })
        .collect()
}
fn page(items: Vec<Value>) -> Value {
    page_by(items, "id")
}
fn page_by(mut items: Vec<Value>, key: &str) -> Value {
    let more = items.len() > 50;
    items.truncate(50);
    let next = if more {
        items.last().and_then(|v| v[key].as_str())
    } else {
        None
    };
    json!({"items":items,"next":next})
}

pub(super) fn saved_receipt(
    conn: &Connection,
    actor: &str,
    key: &str,
) -> Result<Option<(String, Value)>, AppError> {
    conn.query_row(
        "SELECT r.fingerprint, r.object_id, COALESCE(v.face_minor, CAST(b.note AS INTEGER)), CAST(p.note AS INTEGER)
         FROM market_voucher_receipts r
         LEFT JOIN market_voucher_events e ON e.proof_id=r.proof_id
            AND e.object_kind='card' AND e.object_id=r.object_id AND e.action='redeem' AND e.actor=r.actor
         LEFT JOIN market_voucher_cards v ON v.id=e.object_id AND v.redeemed_by=r.actor
         LEFT JOIN market_voucher_events b ON b.proof_id=r.proof_id
            AND b.object_kind='redemption' AND b.object_id=r.object_id AND b.action='redeem' AND b.actor=r.actor
         LEFT JOIN market_voucher_events p ON p.proof_id=r.proof_id
            AND p.object_kind='payment' AND p.object_id=r.object_id AND p.action='save' AND p.actor=r.actor
         WHERE r.actor=?1 AND r.request_key=?2",
        params![actor, key],
        |row| {
            let mut receipt = json!({"id": row.get::<_, String>(1)?, "replayed": true});
            if let Some(credited) = row.get::<_, Option<i64>>(2)? {
                receipt["creditedMinor"] = json!(credited);
            }
            if let Some(delisted) = row.get::<_, Option<i64>>(3)? {
                receipt["delisted"] = json!(delisted);
            }
            Ok((row.get(0)?, receipt))
        },
    ).optional().storage()
}
const CARD_FIELDS: &str = "'id',v.id,'batchId',v.batch_id,'faceMinor',v.face_minor,'state',v.state,'version',v.version,'frozen',v.frozen,'listingId',v.listing_id,'orderId',v.order_id,'exportId',v.export_id,'handedOffAt',v.handed_off_at,'handoffReviewAt',v.handoff_review_at";

/// The date prefix bounds the seller index scan. Compare instants for the
/// exact cutoff, including orders paid before the window but delivered in it.
fn sales_sql(seller: &str, time: &str) -> String {
    format!(
        "SELECT d.id,d.buyer,d.paid_at,d.delivered_at FROM market_voucher_orders d
         WHERE d.seller={seller} AND d.state='delivered' AND d.buyer<>d.seller AND d.paid_at IS NOT NULL
           AND d.delivered_at>=date({time},'-90 days')
           AND julianday(d.delivered_at) BETWEEN julianday({time})-90 AND julianday({time})"
    )
}

// Take the newest 30 before ranking by duration. Round off Julian-day noise
// at millisecond precision so an exact minute never reads as under a minute.
// A late payment delivered in one step has no waiting time to measure.
const RELEASE_MINUTES: &str = "sample AS (
    SELECT round((julianday(delivered_at)-julianday(paid_at))*86400000) AS ms
    FROM sales WHERE delivered_at<>paid_at ORDER BY julianday(delivered_at) DESC,id DESC LIMIT 30
), ranked AS (
    SELECT ms,row_number() OVER (ORDER BY ms) AS i,count(*) OVER () AS n FROM sample
)
SELECT avg(ms)/60000.0 FROM ranked WHERE n>=3 AND i BETWEEN (n+1)/2 AND (n+2)/2";

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct SellerRecord {
    sold: i64,
    buyers: i64,
    release_minutes: Option<f64>,
    on_time_percent: Option<f64>,
    new_seller: bool,
}

/// Both seller and handler deliveries are sales. Only a timely delivery by
/// the seller earns credit. Both return decisions (including falsePayment)
/// finish as 'returned', so neither enters the denominator.
fn seller_record(c: &Connection, seller: &str, time: &str) -> Result<SellerRecord, AppError> {
    c.query_row(
        &format!(
            "WITH sales AS ({sales})
             SELECT count(*),count(DISTINCT buyer),(WITH {RELEASE_MINUTES}),
                count(*) FILTER (WHERE julianday(o.paid_at)>=julianday(?2)-90 AND NOT ({late})
                    AND EXISTS(SELECT 1 FROM market_voucher_events e WHERE e.object_kind='order'
                        AND e.object_id=o.id AND e.action='delivered' AND e.actor=?1)),
                count(*) FILTER (WHERE julianday(o.paid_at)>=julianday(?2)-90)
                    + (SELECT count(*) FROM market_voucher_orders o WHERE o.seller=?1 AND o.buyer<>o.seller
                       AND julianday(o.paid_at)>=julianday(?2)-90 AND {overdue}),
                NOT EXISTS(SELECT 1 FROM market_voucher_orders WHERE seller=?1 AND state='delivered'
                           AND buyer<>seller AND paid_at IS NOT NULL)
             FROM sales o",
            sales = sales_sql("?1", "?2"),
            late = check_expired_sql("o.delivered_at"),
            overdue = overdue_order_sql("?2"),
        ),
        params![seller, time],
        |r| {
            let on_time: i64 = r.get(3)?;
            let total: i64 = r.get(4)?;
            Ok(SellerRecord {
                sold: r.get(0)?,
                buyers: r.get(1)?,
                release_minutes: r.get(2)?,
                on_time_percent: (total >= 5).then(|| 100.0 * on_time as f64 / total as f64),
                new_seller: r.get(5)?,
            })
        },
    ).storage()
}

const BOUGHT: &str = "(SELECT count(*) FROM market_voucher_orders b
    WHERE b.buyer=o.buyer AND b.state='delivered' AND b.delivered_at>=date(?2,'-90 days')
    AND julianday(b.delivered_at) BETWEEN julianday(?2)-90 AND julianday(?2))";

fn buyer_record(c: &Connection, id: &str, time: &str) -> Result<Value, AppError> {
    c.query_row(&format!(
        "SELECT CAST(MAX(0,COALESCE(julianday(?2)-julianday(u.created_at),0)) AS INTEGER),{BOUGHT},
            (SELECT count(*) FROM market_financial_risk_events r
             WHERE r.kind='{PAYMENT_REVERSED}' AND r.subject_id=o.buyer AND r.id={})
         FROM market_voucher_orders o JOIN users u ON u.id=o.buyer WHERE o.id=?1",
        open_reversal_sql("r.object_id")),params![id,time],|r| Ok(json!({
            "ageDays":r.get::<_,i64>(0)?, "bought":r.get::<_,i64>(1)?, "openReversals":r.get::<_,i64>(2)?
        }))).storage()
}

/// Only for the handler opening a single order. Start with the parties'
/// indexed sales and risk records. A legacy risk row is not a voucher trade.
fn party_history(c: &Connection, id: &str, time: &str) -> Result<Value, AppError> {
    let (seller, bought, unpaid, false_payments, awards) = c.query_row(
        &format!("SELECT o.seller,{BOUGHT},
            (SELECT count(*) FROM market_financial_risk_events e
             JOIN market_voucher_orders b ON b.id=e.object_id AND b.buyer=e.subject_id
             WHERE e.subject_id=o.buyer AND e.kind=?3 AND e.created_at>=date(?2,'-1 day')
               AND julianday(e.created_at)>julianday(?2)-1 AND julianday(e.created_at)<=julianday(?2)
               AND NOT EXISTS(SELECT 1 FROM market_voucher_orders r WHERE r.reopened_from=b.id
                   AND r.state IN ('paid','disputed','delivered'))),
            (SELECT count(*) FROM market_financial_risk_events e
             JOIN market_voucher_orders b ON b.id=e.object_id AND b.buyer=e.subject_id
             WHERE e.subject_id=o.buyer AND e.kind=?4 AND b.id<>o.id
               AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events r WHERE r.kind=?5 AND r.object_id=e.id)),
            (SELECT count(*) FROM market_voucher_orders s
             WHERE s.seller=o.seller AND s.state='delivered' AND s.id<>o.id
               AND EXISTS(SELECT 1 FROM market_voucher_events e WHERE e.object_kind='order' AND e.object_id=s.id
                   AND e.action='delivered' AND e.actor NOT IN (s.buyer,s.seller)))
         FROM market_voucher_orders o WHERE o.id=?1"),
        params![id,time,trust::UNPAID_STRIKE,trust::FALSE_PAYMENT,trust::FALSE_PAYMENT_CLEARED],
        |r| Ok((r.get::<_,String>(0)?, r.get::<_,i64>(1)?, r.get::<_,i64>(2)?, r.get::<_,i64>(3)?, r.get::<_,i64>(4)?)),
    ).storage()?;
    let record = seller_record(c, &seller, time)?;
    let mut history = json!({"bought":bought,"unpaid":unpaid,"falsePayments":false_payments,
        "sold":record.sold,"awardsToBuyer":awards});
    if let Some(rate) = record.on_time_percent {
        history["onTimePercent"] = json!(rate);
    }
    Ok(history)
}

/// The JSON fields of one order; `time` and `owner` are the SQL placeholders
/// holding the current time and the Owner's email (NULL when none is set).
/// `stage` says who an open order waits on: the buyer's payment
/// (`awaiting_payment`), the seller's check of a declared payment
/// (`seller_check`), the seller once that check is an hour overdue
/// (`seller_overdue`), an independent handler for any dispute, opened by a
/// party or escalated by housekeeping (`handler`), or a handler's review of a
/// late payment (`late_review`). Null once nothing is pending.
/// `sellerOverdue` is exactly what `overdue_sql` counts against the seller
/// (paid over an hour ago, or an escalated dispute), so a handler-stage card
/// can say the seller already let it lapse. `noResolver` marks an unpaid
/// order no one independent of both parties could adjudicate: its buyer may
/// cancel it freely.
fn order_fields(time: &str, owner: &str, admins: &str) -> String {
    format!(
        "'id',o.id,'faceMinor',o.face_minor,'quantity',o.quantity,'priceMinor',o.price_minor,'currency',o.currency,'multiplierBps',o.multiplier_bps,'fxRateMicros',o.fx_rate_micros,'method',o.method,'state',o.state,'deadline',o.deadline,'createdAt',o.created_at,'version',o.version,'lateState',o.late_state,'role',CASE WHEN o.buyer=?1 THEN 'buyer' WHEN o.seller=?1 THEN 'seller' ELSE 'handler' END,\
         'reopenedFrom',o.reopened_from,'reopenedAs',(SELECT r.id FROM market_voucher_orders r WHERE r.reopened_from=o.id AND r.buyer=o.buyer AND r.seller=o.seller),\
         'checkDueAt',strftime('%Y-%m-%dT%H:%M:%fZ',o.paid_at,'+{CHECK_MINUTES} minutes'),\
         'escalatesAt',strftime('%Y-%m-%dT%H:%M:%fZ',o.paid_at,'+{ESCALATION_MINUTES} minutes'),\
         'freeCancelUntil',strftime('%Y-%m-%dT%H:%M:%fZ',o.created_at,'+{free} minutes'),\
         'reference',{REFERENCE},'stage',CASE WHEN o.state='paid' AND {expired} THEN 'seller_overdue' \
WHEN o.state='awaiting_payment' THEN 'awaiting_payment' WHEN o.state='paid' THEN 'seller_check' WHEN o.state='disputed' OR (o.state='delivered' AND {reversal} IS NOT NULL) THEN 'handler' \
WHEN o.late_state='open' THEN 'late_review' END,\
'sellerOverdue',json(CASE WHEN {overdue} THEN 'true' ELSE 'false' END),\
'releaseMinutes',CASE WHEN o.buyer=?1 AND o.state='paid' AND NOT ({expired}) THEN (WITH sales AS ({sales}),{RELEASE_MINUTES}) END,\
'noResolver',json(CASE WHEN o.state='awaiting_payment' AND NOT {resolver} THEN 'true' ELSE 'false' END)",
        expired = check_expired_sql(time),
        reversal = open_reversal_sql("o.id"),
        free = trust::FREE_CANCEL_MINUTES,
        overdue = overdue_order_sql(time),
        sales = sales_sql("o.seller", time),
        resolver = trust::resolver_sql("o.buyer", "o.seller", owner, admins)
    )
}
// A withdrawn recovery may have one further, immediately delivered late order.
pub(super) const REFERENCE: &str = "'VP'||upper(substr(coalesce(
    (SELECT p.reopened_from FROM market_voucher_orders p WHERE p.id=o.reopened_from),o.reopened_from,o.id),-14))";
/// New orders need wallet outflows open; pausing transfers is the voucher
/// market's emergency stop.
fn market_open(w: &WalletPolicy) -> bool {
    w.transfers_enabled && !w.transfers_paused
}

/// Which listings `listing_rows` reads: a page before a cursor, optionally of
/// one face value (0 is all), or one listing by ID.
#[derive(Clone, Copy)]
enum Scope<'a> {
    Page {
        before: &'a str,
        face: i64,
    },
    One(&'a str),
    /// Balance alerts need the same eligibility checks but no seller history.
    Stock(&'a str),
}

/// Active listings. `own` lists the caller's own listings, stock or not, each
/// with `hiddenReason` saying why buyers cannot see it (null when they can).
/// Otherwise the market: listings with stock from eligible sellers, the
/// caller's own included and marked `mine`. Sellers are shown only as a stable
/// hashed tag. `face` (minor units) filters one denomination; 0 is all.
/// `priceMinor` is the unit price now (face x live rate x multiplier); CNY
/// listings leave the market while the rate is stale (`hiddenReason` "rate",
/// `priceMinor` null on the seller's own view). On the market each listing
/// also says whether one card can be bought now (`purchasable`): false while
/// the seller's account is under a finance hold or one card would not fit the
/// seller's wallet outflow limits, or while no one independent of the
/// caller and the seller (the Owner, `owner`, or an enabled handler) could
/// settle a dispute. The limits themselves stay private.
fn listing_rows(
    c: &Connection,
    pricing: &Pricing,
    wallet: &WalletPolicy,
    resolvers: &trust::Resolvers<'_>,
    user: &str,
    own: bool,
    scope: Scope<'_>,
    time: &str,
) -> Result<Vec<Value>, AppError> {
    // `?2` is the cursor, or the one listing ID; `?5` the face value (0 all).
    let (filter, cursor, face) = match scope {
        Scope::Page { before, face: 0 } | Scope::Stock(before) => ("l.id<?2 AND ?5=0", before, 0),
        Scope::Page { before, face } => ("l.id<?2 AND l.face_minor=?5", before, face),
        Scope::One(id) => ("l.id=?2 AND ?5=0", id, 0),
    };
    let overdue = overdue_sql("l.seller", "?4");
    let mut rows = json_rows(
        c,
        &format!("WITH inventory AS (SELECT l.*,
            (SELECT COUNT(*) FROM market_voucher_cards v WHERE v.listing_id=l.id AND v.state='listed' AND v.frozen=0) AS stock,
            CASE WHEN NOT EXISTS(SELECT 1 FROM users u WHERE u.id=l.seller AND u.status='active' AND u.email_verified_at IS NOT NULL) THEN 'unverified'
                 WHEN EXISTS(SELECT 1 FROM market_voucher_seller_suspensions s WHERE s.user_id=l.seller AND s.suspended=1) THEN 'suspended'
                 WHEN {overdue} THEN 'overdue' END AS seller_hidden
          FROM market_voucher_listings l WHERE {filter} AND l.active=1 AND (NOT ?3 OR l.seller=?1))
         SELECT json_object('id',id,'faceMinor',face_minor,'multiplierBps',multiplier_bps,'currency',currency,'method',method,'stock',stock,'version',version,'sellerTag',seller,
            'mine',json(CASE WHEN seller=?1 THEN 'true' ELSE 'false' END),
            'hiddenReason',COALESCE(seller_hidden,CASE WHEN currency='CNY' AND NOT ?6 THEN 'rate' WHEN stock=0 THEN 'empty' END))
         FROM inventory WHERE ?3 OR (seller_hidden IS NULL AND stock>0 AND (currency!='CNY' OR ?6)) ORDER BY id DESC LIMIT 51"),
        params![user, cursor, own, time, face, pricing.rate_micros.is_some()],
    )?;
    // Share eligibility and history across all price tiers. The 51st row
    // only signals that there is another page.
    let mut sellers = std::collections::HashMap::new();
    for row in rows.iter_mut().take(50) {
        let face = row["faceMinor"].as_i64().ok_or_else(missing)?;
        let bps = row["multiplierBps"].as_i64().ok_or_else(missing)?;
        let currency = row["currency"].as_str().ok_or_else(missing)?;
        row["priceMinor"] = json!(pricing.unit(face, currency, bps));
        // The multiplier it sells at, when the Owner's range moved past it.
        row["effectiveBps"] = json!(pricing.effective(bps));
        let seller = row["sellerTag"].as_str().ok_or_else(missing)?.to_owned();
        if !own {
            let (safe, has_resolver, remaining, record) = match sellers.get(&seller) {
                Some(&known) => known,
                None => {
                    let known = (
                        unheld(c, &seller)?,
                        trust::has_independent_resolver_tx(c, resolvers, user, &seller)?,
                        outflow_remaining(c, wallet, &seller, time)?,
                        if matches!(scope, Scope::Stock(_)) {
                            None
                        } else {
                            Some(seller_record(c, &seller, time)?)
                        },
                    );
                    sellers.insert(seller.clone(), known);
                    known
                }
            };
            let purchasable = market_open(wallet)
                && safe
                && has_resolver
                && outflow_fits(wallet, face, remaining)?;
            row["purchasable"] = json!(purchasable);
            row["noResolver"] = json!(!has_resolver);
            if let Some(record) = record {
                row["sellerRecord"] = json!(record);
            }
        }
        row["sellerTag"] = json!(digest(format!("voucher-seller:{seller}"))[..12].to_uppercase());
    }
    Ok(rows)
}

/// Whether `user` is free of a finance hold (other errors still fail).
fn unheld(c: &Connection, user: &str) -> Result<bool, AppError> {
    match safe(c, user) {
        Ok(()) => Ok(true),
        Err(err) if crate::market_reconcile::is_finance_hold(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PublicQuery {
    before: String,
    face: i64,
    /// One listing by ID (a shared link); `before` and `face` are ignored.
    /// Empty items when it is not on the market.
    id: String,
}

/// The market as anyone sees it, signed in or not: whether new orders are
/// open, the payment window, and eligible listings. A signed-in caller's own
/// listings appear marked `mine`, exactly as buyers see them.
/// Payment accounts and QR codes stay on the order, never here.
pub(super) fn public_listings(
    c: &Connection,
    user: Option<&str>,
    resolvers: &trust::Resolvers<'_>,
    q: &PublicQuery,
    time: &str,
) -> Result<Value, AppError> {
    if q.before.len() > 100 || q.id.len() > 100 || (q.face != 0 && !FACES.contains(&q.face)) {
        return Err(invalid("Invalid voucher query"));
    }
    let scope = if !q.id.is_empty() {
        Scope::One(&q.id)
    } else {
        Scope::Page {
            before: if q.before.is_empty() { "~" } else { &q.before },
            face: q.face,
        }
    };
    market_page(c, user, resolvers, scope, time)
}

fn market_page(
    c: &Connection,
    user: Option<&str>,
    resolvers: &trust::Resolvers<'_>,
    scope: Scope<'_>,
    time: &str,
) -> Result<Value, AppError> {
    let terms = policy(c)?;
    let pricing = Pricing::with_policy(c, &terms, time)?;
    let wallet = crate::market_wallet_policy::policy_tx(c)?;
    let open = market_open(&wallet);
    let mut out = if open {
        page(listing_rows(
            c,
            &pricing,
            &wallet,
            resolvers,
            user.unwrap_or(""),
            false,
            scope,
            time,
        )?)
    } else {
        page(vec![])
    };
    // `sellerTag` is an unkeyed digest of the user ID. Signed-in buyers already
    // see it on the private view; anonymous visitors get no seller alias.
    if user.is_none()
        && let Some(items) = out["items"].as_array_mut()
    {
        for item in items {
            item["sellerTag"] = json!("");
        }
    }
    out["trading"] = json!(open);
    out["paymentMinutes"] = json!(terms.payment_minutes);
    out["pricing"] = pricing_json(&pricing);
    Ok(out)
}

/// Total face value in minor units of the cards this buyer could really buy
/// now, across every public listing except their own. The loop deliberately
/// reads `market_page` itself: active stock, seller eligibility, wallet
/// pause, resolver coverage, outflow limits and the CNY rate stay in the one
/// shop projection instead of being copied here.
pub(super) fn purchasable_face_minor(
    c: &Connection,
    user: &str,
    resolvers: &trust::Resolvers<'_>,
    time: &str,
) -> Result<i64, AppError> {
    let mut before = "~".to_owned();
    let mut total = 0_i128;
    loop {
        let page = market_page(c, Some(user), resolvers, Scope::Stock(&before), time)?;
        let Some(items) = page["items"].as_array() else {
            break;
        };
        for item in items {
            if item["mine"].as_bool() == Some(false) && item["purchasable"].as_bool() == Some(true)
            {
                total += i128::from(item["faceMinor"].as_i64().unwrap_or(0))
                    * i128::from(item["stock"].as_i64().unwrap_or(0).max(0));
            }
        }
        let Some(next) = page["next"].as_str() else {
            break;
        };
        if next.is_empty() || next == before {
            break;
        }
        before = next.to_owned();
    }
    Ok(i64::try_from(total).unwrap_or(i64::MAX))
}

/// The caller's cards, one by one, newest first. A card is the caller's while
/// they hold it, after they redeemed it, after another account redeemed it
/// from them, or while a code they exported before on-site codes is unused.
/// Codes never appear here: `hasCode` says one can be shown (unused cards
/// only, through `revealCodes`). `sourceOrderId` is the delivered order the
/// caller bought the card in. `search` narrows to one order the caller
/// bought, with its used cards too. The first page adds `summary`, per face
/// value, of the cards the caller holds now: `held` is what they may still
/// list or redeem, `handedOff` the unused cards whose code went elsewhere,
/// `handoffReview` the unused cards whose shown code awaits the holder's word.
fn own_cards(
    c: &Connection,
    user: &str,
    q: &Query,
    before: &str,
    time: &str,
) -> Result<Value, AppError> {
    if (q.face != 0 && !FACES.contains(&q.face))
        || !(q.state.is_empty() || CARD_STATES.contains(&q.state.as_str()))
    {
        return Err(invalid("Invalid voucher query"));
    }
    let pricing = Pricing::load(c, time)?;
    let sql = format!(
        "SELECT json_object({CARD_FIELDS},'issuedAt',b.created_at,'hasCode',json(CASE WHEN v.holder=?1 AND v.state='held' AND v.code_cipher IS NOT NULL THEN 'true' ELSE 'false' END),
            'revealedAt',v.code_revealed_at,'redeemedAt',v.redeemed_at,
            'redeemedByOther',json(CASE WHEN v.state='redeemed' AND v.redeemed_from=?1 AND v.redeemed_by!=?1 THEN 'true' ELSE 'false' END),
            'multiplierBps',l.multiplier_bps,'currency',l.currency,
            'sourceOrderId',(SELECT o.id FROM market_voucher_order_items i JOIN market_voucher_orders o ON o.id=i.order_id
                WHERE i.card_id=v.id AND o.buyer=?1 AND o.state='delivered' ORDER BY o.id DESC LIMIT 1))
         FROM market_voucher_cards v JOIN market_voucher_batches b ON b.id=v.batch_id
         LEFT JOIN market_voucher_listings l ON l.id=v.listing_id AND v.state IN('listed','locked')
         WHERE v.id<?2 AND (?3=0 OR v.face_minor=?3)
            AND (?5='' OR EXISTS(SELECT 1 FROM market_voucher_order_items i JOIN market_voucher_orders o ON o.id=i.order_id
                WHERE i.order_id=?5 AND i.card_id=v.id AND o.buyer=?1))
            AND CASE ?4
            WHEN '' THEN CASE WHEN ?5='' THEN v.holder=?1 AND v.state IN('held','listed','locked')
                ELSE v.holder=?1 OR v.redeemed_by=?1 OR v.redeemed_from=?1 END
            WHEN 'redeemed' THEN v.state='redeemed' AND (v.redeemed_by=?1 OR v.redeemed_from=?1)
            WHEN 'exported' THEN v.state='exported' AND EXISTS(SELECT 1 FROM market_voucher_exports x WHERE x.id=v.export_id AND x.holder=?1)
            WHEN 'spent' THEN (v.state='redeemed' AND (v.redeemed_by=?1 OR v.redeemed_from=?1))
                OR (v.state='exported' AND EXISTS(SELECT 1 FROM market_voucher_exports x WHERE x.id=v.export_id AND x.holder=?1))
            WHEN 'frozen' THEN v.holder=?1 AND v.frozen=1 AND v.state IN('held','listed')
            WHEN 'handedOff' THEN v.holder=?1 AND v.state='held' AND v.frozen=0 AND v.handed_off_at IS NOT NULL
            WHEN 'handoffReview' THEN v.holder=?1 AND v.state='held' AND v.frozen=0 AND v.handoff_review_at IS NOT NULL
            ELSE v.holder=?1 AND v.state=?4 AND (?4='locked' OR v.frozen=0)
                AND (?4!='held' OR (v.handed_off_at IS NULL AND v.handoff_review_at IS NULL)) END
         ORDER BY v.id DESC LIMIT 51"
    );
    let mut rows = json_rows(c, &sql, params![user, before, q.face, q.state, q.search])?;
    for row in &mut rows {
        let (Some(face), Some(bps), Some(currency)) = (
            row["faceMinor"].as_i64(),
            row["multiplierBps"].as_i64(),
            row["currency"].as_str(),
        ) else {
            continue;
        };
        row["priceMinor"] = json!(pricing.unit(face, currency, bps));
        row["effectiveBps"] = json!(pricing.effective(bps));
    }
    let mut out = page(rows);
    if before == "~" {
        out["summary"] = json!(json_rows(
            c,
            "SELECT json_object('faceMinor',face_minor,'held',SUM(state='held' AND frozen=0 AND handed_off_at IS NULL AND handoff_review_at IS NULL),'listed',SUM(state='listed' AND frozen=0),
                'locked',SUM(state='locked'),'frozen',SUM(frozen=1 AND state IN('held','listed')),
                'handedOff',SUM(state='held' AND frozen=0 AND handed_off_at IS NOT NULL),
                'handoffReview',SUM(state='held' AND frozen=0 AND handoff_review_at IS NOT NULL))
             FROM market_voucher_cards WHERE holder=?1 AND state IN('held','listed','locked') GROUP BY face_minor ORDER BY face_minor",
            params![user],
        )?);
    }
    Ok(out)
}

/// What prices are made of now: the Owner's multiplier range and the verified
/// USD/CNY rate (null while it is stale, when CNY listings are off sale).
fn pricing_json(p: &Pricing) -> Value {
    json!({"minMultiplierBps": p.min_bps, "maxMultiplierBps": p.max_bps, "usdCnyRateMicros": p.rate_micros})
}

fn seller_allowance(
    c: &Connection,
    resolvers: &trust::Resolvers<'_>,
    buyer: &str,
    seller: &str,
    ip: Option<&str>,
    time: &str,
) -> Result<(i64, trust::Limit), AppError> {
    match listings::seller_open(c, seller, time) {
        Ok(_) => orders::purchase_allowance(c, resolvers, buyer, seller, ip, time),
        Err(AppError::Forbidden(_) | AppError::Conflict(_)) => Ok((0, trust::Limit::Unavailable)),
        Err(e) if crate::market_reconcile::is_finance_hold(&e) => {
            Ok((0, trust::Limit::Unavailable))
        }
        Err(e) => Err(e),
    }
}

/// Show the extra slot only when at least one card from another seller fits
/// the same checkout checks. Only an exempt order with room needs this lookup.
fn can_buy_elsewhere(
    c: &Connection,
    resolvers: &trust::Resolvers<'_>,
    buyer: &str,
    id: &str,
    ip: Option<&str>,
    time: &str,
) -> Result<bool, AppError> {
    let a = trust::buyer_allowance_tx(c, buyer, time)?;
    if a.exempt_order.as_deref() != Some(id)
        || a.available_minor() == 0
        || !is_verified(c, buyer)?
        || !unheld(c, buyer)?
    {
        return Ok(false);
    }
    let mut sellers = c.prepare("SELECT l.seller,min(l.face_minor) FROM market_voucher_listings l
        WHERE l.active=1 AND l.seller NOT IN (?1,(SELECT seller FROM market_voucher_orders WHERE id=?2))
          AND (l.currency='USD' OR ?3) AND EXISTS(SELECT 1 FROM market_voucher_cards v
              WHERE v.listing_id=l.id AND v.state='listed' AND v.frozen=0)
        GROUP BY l.seller").storage()?;
    let cny = Pricing::load(c, time)?.rate_micros.is_some();
    for row in sellers
        .query_map(params![buyer, id, cny], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .storage()?
    {
        let (seller, face) = row.storage()?;
        let (max, limit) = seller_allowance(c, resolvers, buyer, &seller, ip, time)?;
        if max >= face {
            return Ok(true);
        }
        if matches!(limit, trust::Limit::Attempts) {
            break;
        }
    }
    Ok(false)
}

pub(super) fn get(
    c: &Connection,
    a: &AuthSession,
    resolvers: &trust::Resolvers<'_>,
    q: &Query,
    admin: bool,
    ip: Option<&str>,
    time: &str,
) -> Result<Value, AppError> {
    if q.id.len() > 128
        || q.search.len() > 100
        || q.before.len() > 100
        || !matches!(q.role.as_str(), "" | "buyer" | "seller")
    {
        return Err(invalid("Invalid voucher query"));
    }
    let before = if q.before.is_empty() { "~" } else { &q.before };
    let user = &a.user_id;
    match q.view.as_str() {
        "" | "policy" => {
            let w = crate::market_wallet_policy::policy_tx(c)?;
            let p = policy(c)?;
            let pricing = Pricing::with_policy(c, &p, time)?;
            // `buyer`: the largest face total one new order may have now, the
            // account's per-order cap, and why buying is stopped, if it is.
            let buyer = trust::buyer_allowance_tx(c, user, time)?.view();
            let (mintable, token_reserve) = mint_capacity(c, user, time)?;
            Ok(
                json!({"remainingIssueMinor":cards::remaining_issue_minor(c,user,&p)?,"policy":p,"mintableUnits":mintable.to_string(),"tokenReserve":token_reserve,"facesMinor":FACES,
            "revealFreeMinor":cards::reveal_free_minor(c,user,time)?,
            "outflowsOpen":market_open(&w),"pricing":pricing_json(&pricing),"buyer":buyer}),
            )
        }
        // One listing's checkout: the largest face total an order from its
        // seller may have now and the limit that sets it (`trust::Limit`), as
        // `buy` enforces it, with the caller's open orders so a checkout can
        // lead back to an unpaid one.
        "buyLimit" => {
            verified(c, user)?;
            let (seller, active, currency, stock): (String, bool, String, i64) = c
                .query_row(
                    "SELECT l.seller,l.active,l.currency,(SELECT COUNT(*) FROM market_voucher_cards v
                        WHERE v.listing_id=l.id AND v.state='listed' AND v.frozen=0)
                     FROM market_voucher_listings l WHERE l.id=?1",
                    params![q.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .storage()?
                .ok_or_else(missing)?;
            let unavailable = (0, trust::Limit::Unavailable);
            let (max, limit) = if !unheld(c, user)? {
                (0, trust::Limit::AccountHold)
            } else if !active || stock == 0 || seller == *user
                || (currency == "CNY" && Pricing::load(c, time)?.rate_micros.is_none())
            {
                unavailable
            } else {
                seller_allowance(c,resolvers,user,&seller,ip,time)?
            };
            let mut out = limit.view();
            out["maxMinor"] = json!(max);
            out["stock"] = json!(stock);
            out["openOrders"] = json!(json_rows(
                c,
                "SELECT json_object('id',id,'listingId',listing_id,'state',state) FROM market_voucher_orders
                 WHERE buyer=?1 AND state IN('awaiting_payment','paid','disputed') ORDER BY id DESC LIMIT 20",
                params![user],
            )?);
            Ok(out)
        }
        "receipt" => saved_receipt(c, user, &q.id)?
            .map(|(_, receipt)| receipt)
            .ok_or_else(missing),
        "cards" if admin => {
            let sql = format!(
                "SELECT json_object({CARD_FIELDS}) FROM market_voucher_cards v WHERE v.id<?1 AND (?2='' OR v.id=?2 OR v.batch_id=?2 OR EXISTS(SELECT 1 FROM market_voucher_export_items x WHERE x.export_id=?2 AND x.card_id=v.id) OR EXISTS(SELECT 1 FROM market_voucher_order_items i WHERE i.order_id=?2 AND i.card_id=v.id)) ORDER BY v.id DESC LIMIT 51"
            );
            Ok(page(json_rows(c, &sql, params![before, q.search])?))
        }
        "cards" => own_cards(c, user, q, before, time),
        "exports" => Ok(page(json_rows(
            c,
            "SELECT json_object('id',id,'state',state,'quantity',quantity,'totalMinor',total_minor,'expiresAt',expires_at,'createdAt',created_at,'activatedAt',activated_at,
                'faces',(SELECT json_group_array(json_object('faceMinor',f.face_minor,'quantity',f.n)) FROM (SELECT v.face_minor,COUNT(*) AS n FROM market_voucher_export_items i JOIN market_voucher_cards v ON v.id=i.card_id WHERE i.export_id=x.id GROUP BY v.face_minor ORDER BY v.face_minor) f)) FROM market_voucher_exports x WHERE holder=?1 AND id<?2 ORDER BY id DESC LIMIT 51",
            params![user, before],
        )?)),
        "paymentProfile" => {
            // Empty stock doesn't imply a first issue. Even a legacy export
            // redeemed by someone else still has its original issuer.
            let has_cards: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM market_voucher_batches WHERE issuer=?1)
                     OR EXISTS(SELECT 1 FROM market_voucher_cards WHERE holder=?1)
                     OR EXISTS(SELECT 1 FROM market_voucher_cards WHERE redeemed_by=?1)
                     OR EXISTS(SELECT 1 FROM market_voucher_cards WHERE redeemed_from=?1)",
                params![user], |row| row.get(0),
            ).storage()?;
            let payment = json_rows(
                c,
                "SELECT json_object('currency',currency,'method',method,'instructions',instructions,'qr',qr,'version',version,'updatedAt',updated_at) FROM market_voucher_seller_payment WHERE seller=?1",
                params![user],
            )?.into_iter().next();
            Ok(json!({"payment": payment, "hasCards": has_cards, "sellerRecord": seller_record(c,user,time)?}))
        }
        "listings" | "myListings" => {
            let own = q.view == "myListings";
            let wallet = crate::market_wallet_policy::policy_tx(c)?;
            let open = market_open(&wallet);
            if !own && !open {
                return Ok(page(vec![]));
            }
            let pricing = Pricing::load(c, time)?;
            let scope = Scope::Page { before, face: 0 };
            let mut rows = listing_rows(c, &pricing, &wallet, resolvers, user, own, scope, time)?;
            // A paused market hides every listing; the seller's own problems come first.
            if !open {
                for row in &mut rows {
                    if row["hiddenReason"].is_null() {
                        row["hiddenReason"] = json!("closed");
                    }
                }
            }
            Ok(page(rows))
        }
        "listing" => {
            let row = json_rows(
                c,
                "SELECT json_object('id',id,'version',version,'faceMinor',face_minor,'multiplierBps',multiplier_bps,'currency',currency,'method',method,'instructions',instructions,'qr',qr) FROM market_voucher_listings WHERE id=?1 AND seller=?2",
                params![q.id, user],
            )?;
            row.into_iter().next().ok_or_else(missing)
        }
        "orders" | "cases" => {
            let access = if q.view == "cases" && admin {
                handler_case()
            } else if admin {
                "1=1".into()
            } else {
                "(o.buyer=?1 OR o.seller=?1)".into()
            };
            let mut fields = order_fields("?5", "?6", "?7");
            if admin {
                fields.push_str(&format!(",'appealPending',json(CASE WHEN {} THEN 'true' ELSE 'false' END)",appeal_pending_sql()));
            }
            Ok(page(json_rows(
                c,
                &format!(
                    "SELECT json_object({}) FROM market_voucher_orders o WHERE {access} AND o.id<?2 AND (?3='' OR o.id=?3 OR o.listing_id=?3 OR {REFERENCE}=upper(?3) OR EXISTS(SELECT 1 FROM market_voucher_order_items i WHERE i.order_id=o.id AND i.card_id=?3)) AND (?4='' OR (?4='buyer' AND o.buyer=?1) OR (?4='seller' AND o.seller=?1)) ORDER BY o.id DESC LIMIT 51",
                    fields
                ),
                params![user, before, q.search, q.role, time, resolvers.owner, resolvers.admins_json],
            )?))
        }
        "order" => {
            let access = if admin {
                "1=1"
            } else {
                "(o.buyer=?1 OR o.seller=?1)"
            };
            let payment_visible = format!("(o.state='awaiting_payment' AND julianday(o.deadline)>julianday(?3))
                OR o.state IN('paid','disputed') OR o.late_state='open'
                OR (o.state='delivered' AND {} IS NOT NULL)",open_reversal_sql("o.id"));
            let mut value=json_rows(c,&format!("SELECT json_object({},
                'instructions',CASE WHEN {payment_visible} THEN o.instructions END,
                'qr',CASE WHEN {payment_visible} THEN o.qr END,
                'reversalDeadline',CASE WHEN o.seller=?1 AND o.state='delivered'
                    AND NOT EXISTS(SELECT 1 FROM market_financial_risk_events WHERE kind='{PAYMENT_REVERSED}' AND object_id=o.id)
                    THEN strftime('%Y-%m-%dT%H:%M:%fZ',o.delivered_at,'+{} days') END)
                FROM market_voucher_orders o WHERE {access} AND o.id=?2",order_fields("?3","?4","?5"), orders::REVERSAL_DAYS),params![user,q.id,time,resolvers.owner,resolvers.admins_json])?.into_iter().next().ok_or_else(missing)?;
            if value["role"] != "seller" {
                value["deposit"] = json!(orders::deposit_proof(c, &q.id)?.is_some());
                let deposited: i64 = c.query_row(
                    "SELECT COALESCE(SUM(v.face_minor),0) FROM market_voucher_orders o
                     JOIN market_voucher_order_items i ON i.order_id=o.id
                     JOIN market_voucher_cards v ON v.id=i.card_id
                     WHERE o.id=?1 AND v.redeemed_by=o.buyer AND v.redeemed_at=o.delivered_at",
                    params![q.id], |r| r.get(0),
                ).storage()?;
                value["depositedMinor"] = json!(deposited);
            }
            if !admin {
                orders::reopen_preview(c, &q.id, resolvers, time, &mut value)?;
                if value["role"]=="seller" {
                    value["buyerRecord"]=buyer_record(c,&q.id,time)?;
                }
                if value["role"]=="buyer" && (value["sellerOverdue"]==true || value["state"]=="disputed") {
                    value["canBuyElsewhere"]=json!(can_buy_elsewhere(c,resolvers,user,&q.id,ip,time)?);
                }
                if value["role"]=="seller" && value["sellerOverdue"]==true {
                    let others:bool=c.query_row(
                        &format!("SELECT EXISTS(SELECT 1 FROM market_voucher_orders o WHERE o.seller=?1 AND o.id<>?2 AND {})",overdue_order_sql("?3")),
                        params![user,q.id,time],|r|r.get(0)).storage()?;
                    value["otherOverdue"]=json!(others);
                }
            }
            value["restricted"] = json!(orders::restriction(c, &q.id)?.is_some());
            let case = dispute::summary(c, &q.id, time)?;
            if admin && value["role"] == "handler" {
                value["appealPending"] = json!(case.as_ref().is_some_and(dispute::Dispute::pending));
                value["history"] = party_history(c, &q.id, time)?;
                value["parties"]=json_rows(c,"SELECT json_object('buyer',b.email_normalized,'seller',s.email_normalized) FROM market_voucher_orders o JOIN users b ON b.id=o.buyer JOIN users s ON s.id=o.seller WHERE o.id=?1",params![q.id])?.into_iter().next().ok_or_else(missing)?;
            }
            value["dispute"] = json!(case);
            Ok(value)
        }
        "events" => {
            let allowed:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_voucher_orders WHERE id=?1 AND (?2 OR buyer=?3 OR seller=?3))",params![q.id,admin,user],|r|r.get(0)).storage()?;
            if !allowed {
                return Err(missing());
            }
            let before = if q.before.is_empty() {
                i64::MAX
            } else {
                q.before
                    .parse::<i64>()
                    .map_err(|_| invalid("Invalid history cursor"))?
            };
            Ok(page(json_rows(c,"SELECT json_object('id',CAST(e.id AS TEXT),'action',e.action,'note',e.note,'at',e.created_at,
                'role',CASE WHEN e.actor=o.buyer THEN 'buyer' WHEN e.actor=o.seller THEN 'seller' WHEN e.actor IS NULL THEN 'system' ELSE 'handler' END)
                FROM market_voucher_events e JOIN market_voucher_orders o ON o.id=e.object_id WHERE e.object_kind='order' AND o.id=?1 AND e.id<?2
                AND (e.action!='depositOnDelivery' OR o.seller!=?3) ORDER BY e.id DESC LIMIT 51",params![q.id,before,user])?))
        }
        "overview" if admin => {
            let (issued,redeemed,open,frozen):(i64,i64,i64,i64)=c.query_row("SELECT COALESCE(SUM(face_minor),0),COALESCE(SUM(CASE WHEN state='redeemed' THEN face_minor END),0),COALESCE(SUM(CASE WHEN state!='redeemed' THEN face_minor END),0),COALESCE(SUM(CASE WHEN frozen THEN face_minor END),0) FROM market_voucher_cards",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).storage()?;
            // Keep prices grouped by currency; they are private offline agreements.
            let mut totals = std::collections::BTreeMap::<String, i128>::new();
            let mut stmt=c.prepare("SELECT currency,price_minor,SUM(quantity) FROM market_voucher_orders WHERE state='delivered' GROUP BY currency,price_minor").storage()?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .storage()?;
            for row in rows {
                let (currency, price, quantity) = row.storage()?;
                *totals.entry(currency).or_default() += i128::from(price) * i128::from(quantity);
            }
            let sales:Vec<_>=totals.into_iter().map(|(currency,total)|json!({"currency":currency,"agreedMinor":total.to_string()})).collect();
            Ok(
                json!({"issuedMinor":issued,"redeemedMinor":redeemed,"outstandingMinor":open,"frozenMinor":frozen,"sales":sales}),
            )
        }
        // Owner-only views: `admin_read` limits dispute handlers to cases.
        "handlers" if admin => {
            let mut rows = json_rows(
                c,
                "SELECT json_object('userId',h.user_id,'email',u.email_normalized,'version',h.version,'enabled',json(CASE WHEN h.enabled THEN 'true' ELSE 'false' END),'updatedAt',h.updated_at) FROM market_voucher_dispute_handlers h JOIN users u ON u.id=h.user_id WHERE h.user_id<?1 ORDER BY h.user_id DESC LIMIT 51",
                params![before],
            )?;
            for row in &mut rows {
                let email = row["email"].as_str().unwrap_or_default().to_owned();
                row["isAdmin"] = json!(resolvers.admins.contains(&email));
            }
            Ok(page_by(rows, "userId"))
        }
        "sellers" if admin => Ok(page_by(json_rows(
            c,
            "WITH sellers AS (SELECT seller AS id FROM market_voucher_listings UNION SELECT user_id FROM market_voucher_seller_suspensions)
             SELECT json_object('userId',u.id,'email',u.email_normalized,'version',COALESCE(s.version,0),
                'suspended',json(CASE WHEN s.suspended THEN 'true' ELSE 'false' END),'reason',s.reason,
                'activeListings',(SELECT COUNT(*) FROM market_voucher_listings l WHERE l.seller=u.id AND l.active=1),
                'openOrders',(SELECT COUNT(*) FROM market_voucher_orders o WHERE o.seller=u.id AND o.state IN('awaiting_payment','paid','disputed')),
                'updatedAt',s.updated_at)
             FROM sellers x JOIN users u ON u.id=x.id LEFT JOIN market_voucher_seller_suspensions s ON s.user_id=u.id
             WHERE u.id<?1 AND (?2='' OR instr(u.email_normalized,lower(?2))>0 OR u.id=?2)
             ORDER BY u.id DESC LIMIT 51",
            params![before, q.search],
        )?, "userId")),
        _ => Err(invalid("Unknown voucher view")),
    }
}

// Include outstanding false-payment decisions so that another administrator
// can review and correct a restriction after the underlying order is closed.
fn handler_case() -> String {
    format!(
        "o.buyer!=?1 AND o.seller!=?1 AND (o.state='disputed' OR o.late_state='open'
        OR (o.state='delivered' AND {} IS NOT NULL) OR {} IS NOT NULL)",
        open_reversal_sql("o.id"),
        restriction_sql()
    )
}

pub(crate) fn appeal_pending_sql() -> String {
    format!(
        "CASE WHEN {} IS NOT NULL THEN
        (SELECT action FROM market_voucher_events WHERE object_kind='order' AND object_id=o.id
         ORDER BY id DESC LIMIT 1)='appealed' ELSE 0 END",
        restriction_sql()
    )
}

pub(super) fn handler_can_read(c: &Connection, user: &str, id: &str) -> Result<bool, AppError> {
    c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM market_voucher_orders o WHERE {} AND o.id=?2)",
            handler_case()
        ),
        params![user, id],
        |r| r.get(0),
    )
    .storage()
}
