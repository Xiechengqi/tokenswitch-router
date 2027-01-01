//! A scan owns one cursor. Only the last successful write can advance it.
//! Never keep a reader, a transaction or the main lock across an await.
use super::*;
use crate::db::TransactionBehavior;
use crate::market_earning_conversions::EvidenceBatch;
use crate::store::AppStore;

const WRITE_BATCH: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cursor {
    All,
    Named(&'static str),
    Share,
    Lots,
    Conversions,
}

struct Advance {
    cursor: Cursor,
    before: String,
    after: String,
}

impl Cursor {
    fn read(self, c: &Connection) -> Result<String, AppError> {
        let (sql, args) = match self {
            Self::All => return Ok(String::new()),
            Self::Named(name) => (
                "SELECT last_id FROM market_financial_audit_cursors WHERE name=?1",
                params![name],
            ),
            Self::Share => (
                "SELECT share_termination_audit_cursor FROM market_finance_control WHERE id=1",
                params![],
            ),
            Self::Lots => (
                "SELECT last_lot_id FROM market_commission_audit_cursor WHERE id=1",
                params![],
            ),
            Self::Conversions => (
                "SELECT earning_conversion_audit_cursor FROM market_finance_control WHERE id=1",
                params![],
            ),
        };
        Ok(c.query_row(sql, args, |r| r.get(0))
            .optional()?
            .unwrap_or_default())
    }

    fn page(self, c: &Connection, sql: &str) -> Result<(Vec<String>, Advance), AppError> {
        let before = self.read(c)?;
        let read = |query: &str, args| -> crate::db::Result<Vec<String>> {
            c.prepare(query)?.query_map(args, |r| r.get(0))?.collect()
        };
        let ids = if self == Self::All {
            read(sql, params![])?
        } else {
            let limit = if matches!(self, Self::Lots | Self::Conversions) {
                200
            } else {
                100
            };
            let query = format!(
                "WITH candidates(id) AS ({sql})
                SELECT DISTINCT id FROM candidates WHERE id>?1 ORDER BY id LIMIT {limit}"
            );
            let ids = read(&query, params![before])?;
            // Share termination resets to the beginning on the *next* run.
            if ids.is_empty() && !before.is_empty() && self != Self::Share {
                if self == Self::Lots {
                    read(&format!("{sql} ORDER BY id LIMIT 200"), params![])?
                } else {
                    read(&query, params![""])?
                }
            } else {
                ids
            }
        };
        let after = ids.last().cloned().unwrap_or_default();
        Ok((
            ids,
            Advance {
                cursor: self,
                before,
                after,
            },
        ))
    }
}

impl Advance {
    fn apply_tx(&self, c: &Connection, now: &str) -> Result<(), AppError> {
        // Under IMMEDIATE, a stale scan can still record confirmed cases,
        // but must not replace a newer cursor (including after wraparound).
        match self.cursor {
            Cursor::All => return Ok(()),
            Cursor::Named(name) => {
                c.execute("INSERT INTO market_financial_audit_cursors(name,last_id,updated_at)
                    SELECT ?1,?2,?3 WHERE COALESCE((SELECT last_id FROM market_financial_audit_cursors WHERE name=?1),'')=?4
                    ON CONFLICT(name) DO UPDATE SET last_id=excluded.last_id,updated_at=excluded.updated_at",
                    params![name, self.after, now, self.before])?;
            }
            Cursor::Lots => {
                c.execute("INSERT INTO market_commission_audit_cursor(id,last_lot_id)
                    SELECT 1,?1 WHERE COALESCE((SELECT last_lot_id FROM market_commission_audit_cursor WHERE id=1),'')=?2
                    ON CONFLICT(id) DO UPDATE SET last_lot_id=excluded.last_lot_id",
                    params![self.after, self.before])?;
            }
            Cursor::Share | Cursor::Conversions => {
                let column = if self.cursor == Cursor::Share {
                    "share_termination_audit_cursor"
                } else {
                    "earning_conversion_audit_cursor"
                };
                c.execute(&format!("INSERT INTO market_finance_control(id,{column},updated_at)
                    SELECT 1,?1,?3 WHERE COALESCE((SELECT {column} FROM market_finance_control WHERE id=1),'')=?2
                    ON CONFLICT(id) DO UPDATE SET {column}=excluded.{column}"),
                    params![self.after, self.before, now])?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Rule {
    code: &'static str,
    kind: &'static str,
    verify: bool,
}

impl Rule {
    // The candidate query either selects mismatches directly or selects
    // sources whose individual evidence still needs to be checked.
    fn failed_tx(
        self,
        c: &Connection,
        id: &str,
        cache: &mut EvidenceBatch,
    ) -> Result<bool, AppError> {
        if !self.verify {
            return Ok(true);
        }
        match self.code {
            // A missing wallet is a zero projection in the audit. Resolution
            // separately requires a wallet row and would reject that case.
            "wallet_projection_mismatch" => Ok(reconcile_wallet_tx(c, id).is_err()),
            // A posting can name a missing journal. The voucher audit only
            // flags an existing journal without matching voucher evidence.
            "voucher_orphan_journal" => {
                crate::market_vouchers::evidence_broken_tx(c, self.code, id)
            }
            // The original audit treats unreadable Share evidence and
            // provider projections as mismatches too.
            "share_termination_evidence_mismatch" => {
                Ok(!crate::share_market_termination::evidence_valid_tx(c, id).unwrap_or(false))
            }
            "provider_liability_mismatch" => {
                Ok(critical_case_still_failed_tx(c, self.code, self.kind, id).unwrap_or(true))
            }
            "earning_conversion_allocation_mismatch" => Ok(!cache.lot_valid_tx(c, id)?),
            _ => critical_case_still_failed_tx(c, self.code, self.kind, id),
        }
    }
}

#[derive(Clone)]
struct Check {
    cursor: Cursor,
    sql: String,
    rule: Rule,
}

struct Findings {
    rule: Rule,
    ids: Result<Vec<String>, AppError>,
}

struct Page {
    advance: Advance,
    findings: Vec<Findings>,
}

impl Check {
    fn rules(&self) -> impl Iterator<Item = Rule> {
        // Both lot checks cover exactly the same page. Run both even when
        // one fails, and leave the shared cursor alone on either failure.
        std::iter::once(self.rule).chain((self.cursor == Cursor::Lots).then_some(Rule {
            code: "earning_conversion_allocation_mismatch",
            kind: "earning_lot",
            verify: true,
        }))
    }

    fn find_tx(&self, c: &Connection) -> Result<Page, AppError> {
        let (ids, advance) = self.cursor.page(c, &self.sql)?;
        let findings = self
            .rules()
            .map(|rule| {
                let mut cache = EvidenceBatch::default();
                let ids = ids
                    .iter()
                    .filter_map(|id| match rule.failed_tx(c, id, &mut cache) {
                        Ok(true) => Some(Ok(id.clone())),
                        Ok(false) => None,
                        Err(error) => Some(Err(error)),
                    })
                    .collect();
                Findings { rule, ids }
            })
            .collect();
        Ok(Page { advance, findings })
    }

    async fn find(&self, store: &AppStore) -> Result<Page, AppError> {
        let check = self.clone();
        store.read(move |c| check.find_tx(c)).await
    }

    fn record_tx(
        &self,
        c: &Connection,
        rule: Rule,
        ids: &[String],
        now: &str,
    ) -> Result<usize, AppError> {
        // Recheck membership too. Resolution often requires *positive*
        // proof, whereas a removed source must not open a new case.
        let sql = format!(
            "WITH candidates(id) AS ({}) SELECT EXISTS(SELECT 1 FROM candidates WHERE id=?1)",
            self.sql
        );
        let mut cache = EvidenceBatch::default();
        let mut opened = 0;
        for id in ids {
            if c.query_row(&sql, params![id], |r| r.get::<_, bool>(0))?
                && rule.failed_tx(c, id, &mut cache)?
            {
                opened += case_tx(c, rule.code, rule.kind, id, now)?;
            }
        }
        Ok(opened)
    }
}

fn query(cursor: Cursor, code: &'static str, kind: &'static str, sql: impl Into<String>) -> Check {
    Check {
        cursor,
        sql: sql.into(),
        rule: Rule {
            code,
            kind,
            verify: false,
        },
    }
}

fn verify(cursor: Cursor, code: &'static str, kind: &'static str, sql: &str) -> Check {
    let mut check = query(cursor, code, kind, sql);
    check.rule.verify = true;
    check
}

fn voucher_checks() -> impl Iterator<Item = Check> {
    [
        (
            "voucher_card_mismatch",
            "voucher_card",
            "SELECT id FROM market_voucher_cards",
        ),
        (
            "voucher_order_mismatch",
            "voucher_order",
            "SELECT id FROM market_voucher_orders",
        ),
        (
            "voucher_batch_mismatch",
            "voucher_batch",
            "SELECT id FROM market_voucher_batches",
        ),
        (
            "voucher_export_mismatch",
            "voucher_export",
            "SELECT id FROM market_voucher_exports",
        ),
        (
            "voucher_orphan_journal",
            "journal",
            "SELECT id FROM market_journal_transactions WHERE source_kind='voucher' UNION SELECT journal_id FROM market_journal_postings WHERE account_kind='voucher_outstanding'",
        ),
    ]
    .into_iter()
    .map(|(code, kind, sql)| verify(Cursor::Named(code), code, kind, sql))
}

fn checks() -> Vec<Check> {
    use Cursor::*;
    let mut checks = Vec::from_iter(voucher_checks());
    checks.extend([
        verify(Named("token_orders"),"token_order_mismatch","token_order","SELECT id FROM token_market_orders"),
        verify(Share,"share_termination_evidence_mismatch","share_termination","SELECT id FROM share_market_terminations"),
        query(Named("share_orphan_journals"),"share_termination_orphan_journal","journal","SELECT id FROM market_journal_transactions j WHERE source_kind IN('share_termination','share_compensation') AND NOT EXISTS(SELECT 1 FROM share_termination_events e WHERE e.journal_id=j.id)"),
        verify(All,"client_termination_evidence_mismatch","client_termination","SELECT id FROM client_market_terminations"),
        query(Named("client_orphan_journals"),"client_termination_orphan_journal","journal","SELECT id FROM market_journal_transactions j WHERE source_kind IN('client_termination','client_compensation') AND NOT EXISTS(SELECT 1 FROM client_termination_events e WHERE e.journal_id=j.id)"),
        query(Named("unsealed_journals"),"journal_unsealed","journal","SELECT j.id FROM market_journal_transactions j LEFT JOIN market_journal_seals s ON s.journal_id=j.id WHERE s.journal_id IS NULL"),
        verify(All,"wallet_projection_mismatch","wallet","SELECT user_id FROM market_wallet_accounts
         UNION SELECT subject_id FROM market_journal_postings
           WHERE account_kind IN ('wallet_available', 'wallet_held')
         UNION SELECT user_id FROM market_wallet_holds"),
        verify(All,"provider_liability_mismatch","provider","SELECT provider_user_id FROM market_provider_earning_lots
         UNION SELECT provider_user_id FROM client_termination_compensations
         UNION SELECT provider_user_id FROM share_termination_income
         UNION SELECT subject_id FROM market_journal_postings
           WHERE account_kind IN ('provider_pending', 'provider_available', 'provider_held')"),
        query(Named("unfulfilled"),"period_unfulfilled_mismatch","period","SELECT period.id FROM market_platform_periods period
         LEFT JOIN market_journal_postings posting
           ON posting.account_kind = 'unfulfilled' AND posting.subject_id = period.id
         GROUP BY period.id
         HAVING COALESCE(SUM(posting.signed_units), 0)
             != -(period.amount_units - period.fulfilled_units - period.refunded_units - period.termination_compensation_units - period.share_quota_units)"),
        // Never infer cover from missing historical probes.
        verify(Named("client_covers"),"client_cover_mismatch","service_evidence","SELECT id FROM market_platform_service_evidence
         WHERE source_kind='client_host_health' AND reason_code='platform_down'"),
        query(Named("share_addons"),"share_addon_mismatch","addon","SELECT id FROM share_addon_finance_mismatches"),
        query(Named("share_daily"),"share_daily_mismatch","share_daily_lot",crate::share_daily::covers::MISMATCHES),
        query(Named("credited_topups"),"credited_topup_missing_evidence","topup","SELECT topup.id FROM market_topup_orders topup
         WHERE topup.status = 'credited'
           AND NOT EXISTS (SELECT 1 FROM market_completed_topup_evidence e WHERE e.id = topup.id)"),
        verify(Lots,"commission_evidence_mismatch","earning_lot","SELECT id FROM market_provider_earning_lots"),
        verify(Conversions,"earning_conversion_missing_evidence","earning_conversion","SELECT id FROM market_earning_wallet_conversions"),
    ]);
    for (sql, code, kind) in [
        ("SELECT id FROM market_journal_transactions j WHERE source_kind='token_order'
        AND NOT EXISTS(SELECT 1 FROM token_market_orders o WHERE o.id=j.source_id)","token_order_orphan_journal","journal"),
        (SHARE_DAILY_ORPHAN_SQL, "share_daily_orphan_journal", "journal"),
        (CLIENT_COVER_ORPHAN_SQL, "client_cover_orphan_journal", "journal"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'earning_conversion'
             AND NOT EXISTS(SELECT 1 FROM market_earning_wallet_conversions c WHERE c.journal_id = j.id)",
            "earning_conversion_orphan_journal", "journal"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'earning_lot' AND action = 'commission'
              AND NOT EXISTS(SELECT 1 FROM market_commission_splits s WHERE s.allocation_journal_id = j.id)
            UNION SELECT p.journal_id FROM market_journal_postings p
              WHERE p.account_kind IN ('platform_commission_pending', 'platform_commission_revenue')
                AND NOT EXISTS(SELECT 1 FROM market_provider_earning_lots l WHERE l.id = p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM token_market_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id)
                AND NOT EXISTS(SELECT 1 FROM share_daily_commission_evidence e WHERE e.journal_id=p.journal_id AND e.subject_id=p.subject_id)",
            "commission_orphan_journal", "journal"),
        ("SELECT id FROM market_wallet_transfers t WHERE NOT EXISTS
            (SELECT 1 FROM market_verified_wallet_transfer_evidence e WHERE e.id = t.id)",
            "wallet_transfer_missing_evidence", "wallet_transfer"),
        ("SELECT id FROM market_journal_transactions j WHERE source_kind = 'wallet_transfer'
            AND NOT EXISTS (SELECT 1 FROM market_wallet_transfers t WHERE t.journal_id = j.id)",
            "wallet_transfer_orphan_journal", "journal"),
        (PENDING_TRANSFER_MISMATCH_SQL, "wallet_pending_transfer_mismatch", "wallet_transfer"),
        (
            "SELECT r.id FROM market_transfer_returns r WHERE r.status='approved' AND NOT EXISTS(SELECT 1 FROM market_verified_transfer_return_evidence e WHERE e.id=r.id)",
            "wallet_transfer_return_missing_evidence",
            "wallet_transfer_return",
        ),
        (
            "SELECT j.id FROM market_journal_transactions j WHERE j.source_kind='wallet_transfer_return' AND NOT EXISTS(SELECT 1 FROM market_transfer_returns r WHERE r.journal_id=j.id)",
            "wallet_transfer_return_orphan_journal",
            "journal",
        ),
    ] {
        checks.push(query(Named(code),code,kind,sql));
    }
    for (
        name,
        table,
        kind,
        network_join,
        expected_network,
        journal_kind,
        held_kind,
        held_subject,
    ) in [
        (
            "paid_payout:provider_withdrawal",
            "market_payout_requests",
            "provider_withdrawal",
            "JOIN market_payout_destinations destination ON destination.id = payout.destination_id",
            "destination.network",
            "payout",
            "provider_held",
            "payout.provider_user_id",
        ),
        (
            "paid_payout:buyer_refund",
            "market_buyer_refund_requests",
            "buyer_refund",
            "",
            "payout.network",
            "buyer_refund",
            "buyer_refund_held",
            "payout.id",
        ),
    ] {
        let sql = format!(
            "SELECT payout.id FROM {table} payout
             {network_join}
             LEFT JOIN market_external_payout_receipts receipt
               ON receipt.object_kind = '{kind}' AND receipt.object_id = payout.id
             LEFT JOIN market_journal_transactions paid_journal
               ON paid_journal.source_kind = '{journal_kind}'
              AND paid_journal.source_id = payout.id AND paid_journal.action = 'paid'
             LEFT JOIN market_journal_seals paid_seal
               ON paid_seal.journal_id = paid_journal.id
             WHERE payout.status = 'paid'
               AND (receipt.id IS NULL OR receipt.external_reference IS NOT payout.external_reference
                    OR receipt.amount_minor != payout.amount_units / {units}
                    OR receipt.network != {expected_network}
                    OR paid_journal.id IS NULL OR paid_seal.journal_id IS NULL
                    OR (SELECT COALESCE(SUM(posting.signed_units), 0)
                          FROM market_journal_postings posting
                         WHERE posting.journal_id = paid_journal.id
                           AND posting.account_kind = '{held_kind}'
                           AND posting.subject_id = {held_subject}) != payout.amount_units
                    OR (SELECT COALESCE(SUM(posting.signed_units), 0)
                          FROM market_journal_postings posting
                         WHERE posting.journal_id = paid_journal.id
                           AND posting.account_kind = 'owner_clearing'
                           AND posting.subject_id = 'owner') != -payout.amount_units)", units=crate::market_common::MONEY_UNITS_PER_MINOR
        );
        checks.push(query(
            Named(name),
            "paid_payout_missing_evidence",
            kind,
            sql,
        ));
    }
    checks.push(verify(
        Named("financial_proof_signatures"),
        "financial_request_proof_invalid",
        "financial_request_proof",
        "SELECT id FROM market_financial_request_proofs",
    ));
    checks
}

fn recovered(c: &Connection) -> Result<(usize, Advance), AppError> {
    let (ids, advance) = Cursor::Named("finance_recheck").page(c, &recheck_candidates_sql())?;
    let mut count = 0;
    for id in ids {
        let (code, kind, object): (String, String, String) = c.query_row(
            "SELECT code,object_kind,object_id FROM market_finance_reconciliation_cases WHERE id=?1",
            params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if !critical_case_still_failed_tx(c, &code, &kind, &object)? {
            count += 1;
        }
    }
    Ok((count, advance))
}

pub(crate) async fn write<T>(
    store: &AppStore,
    f: impl FnOnce(&Connection) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let c = store.conn.lock().await;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Audit {
    pub findings: usize,
    pub unavailable: bool,
}

impl Audit {
    pub fn observe<T>(
        &mut self,
        check: &str,
        category: &'static str,
        result: Result<T, AppError>,
    ) -> Option<T> {
        result
            .map_err(|_| {
                self.unavailable = true;
                tracing::error!(check, category, "market finance audit check failed");
            })
            .ok()
    }

    async fn record(&mut self, store: &AppStore, check: &Check, page: Page, now: &str) {
        let mut complete = true;
        let mut groups = page.findings.into_iter();
        while let Some(Findings { rule, ids }) = groups.next() {
            let name = if rule.code == check.rule.code {
                check.name()
            } else {
                rule.code
            };
            let Some(ids) = self.observe(name, "evidence", ids) else {
                complete = false;
                continue;
            };
            // Include the cursor in the last transaction, even on a clean
            // page. A failure leaves earlier committed chunks safe to retry.
            let advance = complete && groups.len() == 0 && check.cursor != Cursor::All;
            let mut pending = ids.as_slice();
            while advance || !pending.is_empty() {
                let (chunk, rest) = pending.split_at(pending.len().min(WRITE_BATCH));
                let result = write(store, |c| {
                    let opened = check.record_tx(c, rule, chunk, now)?;
                    if advance && rest.is_empty() {
                        page.advance.apply_tx(c, now)?;
                    }
                    // A retry won't reopen committed cases if shutdown skips the summary.
                    if opened > 0 {
                        crate::market_payments::report_finance_audit_tx(c, opened, 0, now)?;
                    }
                    Ok(opened)
                })
                .await;
                let Some(opened) = self.observe(name, "record", result) else {
                    complete = false;
                    break;
                };
                self.findings += opened;
                if rest.is_empty() {
                    break;
                }
                pending = rest;
                tokio::task::yield_now().await;
            }
        }
    }

    pub async fn recovered_count(&mut self, store: &AppStore, now: &str) -> Option<usize> {
        let (count, advance) =
            self.observe("finance_recheck", "read", store.read(recovered).await)?;
        let result = write(store, |c| advance.apply_tx(c, now)).await;
        self.observe("finance_recheck", "cursor", result)?;
        Some(count)
    }
}

impl Check {
    fn name(&self) -> &'static str {
        match self.cursor {
            Cursor::Named(name) => name,
            _ => self.rule.code,
        }
    }
}

pub(crate) async fn run(store: &AppStore, now: &str) -> Audit {
    let mut audit = Audit::default();
    for check in checks() {
        if let Some(page) = audit.observe(check.name(), "read", check.find(store).await) {
            audit.record(store, &check, page, now).await;
        }
    }
    audit
}

// Tests with an existing transaction (often including connection-local
// fixtures) run the very same scans, evidence checks and writes inline.
#[cfg(test)]
fn run_tx(
    c: &Connection,
    now: &str,
    checks: impl IntoIterator<Item = Check>,
) -> Result<usize, AppError> {
    let mut opened = 0;
    for check in checks {
        let page = check.find_tx(c)?;
        for Findings { rule, ids } in page.findings {
            for chunk in ids?.chunks(WRITE_BATCH) {
                opened += check.record_tx(c, rule, chunk, now)?;
            }
        }
        page.advance.apply_tx(c, now)?;
    }
    Ok(opened)
}

#[cfg(test)]
pub(crate) fn voucher_audit_tx(c: &Connection, now: &str) -> Result<usize, AppError> {
    run_tx(c, now, voucher_checks())
}

#[cfg(test)]
pub(crate) fn audit_finance_tx(c: &Connection, now: &str) -> Result<usize, AppError> {
    let opened = run_tx(c, now, checks())?;
    sync_hold_notices_tx(c, now)?;
    Ok(opened)
}

#[cfg(test)]
pub(crate) fn recovered_case_count_tx(c: &Connection, now: &str) -> Result<usize, AppError> {
    let (count, advance) = recovered(c)?;
    advance.apply_tx(c, now)?;
    Ok(count)
}

#[cfg(test)]
mod tests;
