//! Query plans for a paid Token request and a signed direct Share receipt.
//! Compare the actual lookup prefix, including range constraints. Seeing the
//! right index name alone isn't enough (e.g. pool vs pool + model + API).
use super::*;
use std::collections::{BTreeSet, HashMap};

// Left out: share_market_listings, the retired seat listings that no longer grow.
const HISTORY: &str = "
    token_market_orders token_market_attempts token_market_audit token_market_contracts
    token_market_evidence token_market_reviews token_market_restrictions token_market_claims
    token_market_exceptions token_market_conversations token_market_daily token_market_sessions
    token_market_stopped_intents token_market_stops token_market_schedule_versions
    token_market_verifications token_market_listings token_market_blocks token_market_keys
    token_market_key_secrets token_market_action_receipts token_market_stop_operations
    market_wallet_accounts market_wallet_holds market_journal_transactions market_journal_postings
    market_notification_outbox market_finance_reconciliation_cases market_platform_contracts
    market_platform_periods online_client_leases share_market_subscriptions
    share_daily_offers share_daily_subscriptions share_daily_usage share_daily_settlements
    share_daily_answers share_daily_lots
    user_api_tokens share_user_blocks share_edit_requests share_key_requests share_key_days
    share_request_logs share_request_error_snapshots request_nonces usage_observations
    share_model_probe_epochs share_model_probe_observations share_model_health_slots
    share_request_health_evidence share_value_pricing_snapshots share_value_pricing_acks
    share_value_pricing_installation_revisions share_value_owner_model_price_history
";

// Exact SQLite SEARCH keys. An insert with no reads needs no entry. Foreign
// key probes on inserts are reads too, even when no child has been inserted.
const ALLOWED: &[&str] = &[
    "token_market_orders sqlite_autoindex_token_market_orders_1 (id=?)", // One order by primary key.
    "token_market_orders sqlite_autoindex_token_market_orders_4 (buyer=? AND idem=?)", // Unique replay key.
    "token_market_orders token_market_orders_active (buyer=?)", // Only unsettled orders for one buyer.
    "token_market_orders token_market_orders_buyer (buyer=? AND started_ms>?)", // Disconnect limit covers the last day.
    "token_market_orders token_market_buyer_history (buyer=? AND settlement_seq<?)", // Previous carry, descending LIMIT 1.
    "token_market_orders token_market_fee_history (seller=? AND <expr>=? AND settlement_seq<?)", // Previous paid fee for this rate, descending LIMIT 1.
    "token_market_attempts sqlite_autoindex_token_market_attempts_1 (id=?)", // Unique dispatch ID.
    "token_market_attempts sqlite_autoindex_token_market_attempts_2 (order_id=? AND position=?)", // One position in this order.
    "token_market_attempts sqlite_autoindex_token_market_attempts_2 (order_id=?)", // At most three positions per order.
    "token_market_attempts sqlite_autoindex_token_market_attempts_3 (order_id=?)", // At most three pools per order.
    "token_market_attempts sqlite_autoindex_token_market_attempts_3 (order_id=? AND pool=?)", // One try per order and pool.
    "token_market_attempts INTEGER PRIMARY KEY (rowid=?)", // One confirmation by seq.
    "token_market_attempts token_market_attempts_active (order_id=?)", // Unique unfinished attempt.
    "token_market_attempts token_market_attempts_pool (pool=? AND model=?)", // Only unfinished attempts for this model.
    "token_market_attempts token_market_attempts_pool (pool=?)", // Only unfinished attempts for this pool.
    "token_market_attempts token_market_attempts_share (share_id=? AND finished_ms=?)", // Exact NULL slice, no finished attempts.
    "token_market_attempts token_market_attempts_last_turn (share_id=? AND model=?)", // MAX seeks the end of this pair.
    "token_market_attempts token_market_quality_api (pool=? AND model=? AND <expr>=?)", // Last 32 in API-specific seq order.
    "token_market_attempts token_market_recent_quality (pool=? AND model=?)", // Recovery looks at 64 in seq order.
    "token_market_contracts sqlite_autoindex_token_market_contracts_1 (order_id=?)", // One contract per order.
    "token_market_contracts token_market_evidence_wait (due_ms<?)", // Partial queue of pending receipts, ordered LIMIT 100.
    "token_market_evidence sqlite_autoindex_token_market_evidence_1 (attempt=?)", // Facts of one attempt.
    "token_market_audit INTEGER PRIMARY KEY (rowid=?)", // The settlement seq is the audit rowid.
    "token_market_audit token_market_overflow_key (subject=?)", // Only the subscription assignment of this Key.
    "token_market_reviews sqlite_autoindex_token_market_reviews_1 (order_id=?)", // One review per order.
    "token_market_reviews token_market_review_dirty (check_seq>?)", // Only unchecked orders, ordered LIMIT 100.
    "token_market_restrictions token_market_restrictions_order (order_id=?)", // FK probe for the new order.
    "token_market_claims sqlite_autoindex_token_market_claims_1 (order_id=?)", // One claim per order.
    "token_market_exceptions sqlite_autoindex_token_market_exceptions_1 (order_id=?)", // One exception per order.
    "token_market_conversations PRIMARY KEY (buyer=? AND session=? AND key_id=? AND model=?)", // One conversation bucket.
    "token_market_daily PRIMARY KEY (audience=? AND subject=? AND share_id=? AND model=? AND start_day=? AND settlement_day=?)", // Exact daily bucket.
    "token_market_daily token_market_first_sale (audience=? AND subject=? AND share_id=?)", // EXISTS stops at the first paid bucket.
    "token_market_daily token_market_daily_window (audience=? AND subject=? AND settlement_day>?)", // This Key's current UTC billing period.
    "token_market_daily token_market_daily_window (audience=? AND subject=? AND settlement_day>? AND settlement_day<?)", // At most 30 days of buyer aggregates.
    "token_market_sessions sqlite_autoindex_token_market_sessions_1 (session_key=?)", // One session by primary key.
    "token_market_sessions sqlite_autoindex_token_market_sessions_1 (session_key>? AND session_key<?)", // Expiring reach entries for this buyer only.
    "token_market_stopped_intents sqlite_autoindex_token_market_stopped_intents_1 (buyer=? AND key_id=? AND idem=?)", // One intent.
    "token_market_stops token_market_stop_active (installation=? AND share_id=? AND owner=? AND market=?)", // Unique live stop.
    "token_market_schedule_versions sqlite_autoindex_token_market_schedule_versions_2 (share_id=? AND revision=?)", // One version by unique key.
    "token_market_schedule_versions token_market_live_schedule (share_id=?)", // Newest non-retired revision, ordered LIMIT 1.
    "token_market_verifications token_market_verification_history (share_id=?)", // Latest designation by descending ID, LIMIT 1.
    "token_market_verifications INTEGER PRIMARY KEY (rowid=?)", // One selected designation.
    "token_market_listings token_market_live_listings (share_id=?)", // At most a head and a pending edit.
    "token_market_blocks sqlite_autoindex_token_market_blocks_1 (kind=? AND subject=?)", // Exact block key.
    "token_market_keys sqlite_autoindex_token_market_keys_1 (id=?)", // One Key by ID.
    "token_market_keys sqlite_autoindex_token_market_keys_2 (key_hash=?)", // One Key by unique digest.
    "token_market_key_secrets sqlite_autoindex_token_market_key_secrets_1 (key_id=?)", // One secret per Key.
    "market_wallet_accounts sqlite_autoindex_market_wallet_accounts_1 (user_id=? AND asset_code=?)", // One wallet balance.
    "market_wallet_holds sqlite_autoindex_market_wallet_holds_1 (id=?)", // One hold by primary key.
    "market_wallet_holds sqlite_autoindex_market_wallet_holds_2 (source_kind=? AND source_id=? AND purpose=?)", // Unique reservation by source.
    "market_journal_transactions sqlite_autoindex_market_journal_transactions_2 (source_kind=? AND source_id=? AND action=?)", // One journal per order action.
    "market_journal_transactions sqlite_autoindex_market_journal_transactions_2 (source_kind=? AND source_id=?)", // Trial check for one order only.
    "market_journal_postings idx_market_journal_postings_journal (journal_id=?)", // Postings of one journal.
    "market_journal_postings journal_wallet_postings (journal_id=? AND subject_id=?)", // One journal and wallet.
    "market_journal_postings idx_market_journal_postings_subject (account_kind=? AND subject_id=?)", // Liability and commission use order IDs, checked below.
    "market_platform_contracts sqlite_autoindex_market_platform_contracts_2 (product_kind=? AND product_ref=?)", // One lease's unique contract.
    "market_platform_periods sqlite_autoindex_market_platform_periods_2 (contract_id=? AND sequence=?)", // Current period only.
    "online_client_leases online_client_exclusive (installation_id=?)", // Unique unreleased lease.
    "online_client_leases sqlite_autoindex_online_client_leases_1 (id=?)", // One bound lease.
    "share_market_subscriptions share_market_live_subscriptions (share_id=?)", // Only unreleased grants.
    "share_daily_offers uq_share_daily_offer_share (share_id=?)", // One non-closed offer.
    "share_daily_subscriptions share_daily_paid_buyer (share_id=? AND buyer_email=? AND created_ms<?)", // Paid periods for this buyer.
    "share_daily_subscriptions idx_share_daily_sub_share (share_id=? AND status=?)", // Active subscriptions of this Share.
    "share_daily_lots share_daily_record_period (subscription_id=? AND <expr>>?)", // Base lots intersecting the window.
    "share_daily_answers share_daily_answers_buyer (share_id=? AND buyer_email=? AND started_ms>? AND started_ms<?)", // Fifth report this week.
    "share_daily_answers sqlite_autoindex_share_daily_answers_1 (request_id=?)", // Report for this revision.
    "share_daily_answers share_daily_answers_expiry (started_ms<?)", // Expired evidence only.
    "share_request_logs client_first_call (share_id=? AND user_email=? AND created_at>? AND created_at<?)", // This buyer's successful calls this week.
    "share_daily_subscriptions share_daily_live_whole (share_id=?)", // Non-ended whole rentals for this Share.
    "share_daily_subscriptions idx_share_daily_whole (status=?)", // Only currently active whole rentals.
    "user_api_tokens sqlite_autoindex_user_api_tokens_1 (id=?)", // Touch a single authenticated token.
    "user_api_tokens sqlite_autoindex_user_api_tokens_2 (token_hash=?)", // Unique token digest.
    "share_user_blocks viewer_share_blocks (user_id=? AND share_id=? AND released_ms=?)", // Exact active viewer block.
    "share_user_blocks active_share_user_block (share_id=? AND user_id=?)", // Unique active block.
    "share_edit_requests sqlite_autoindex_share_edit_requests_1 (id=?)", // One pending operation.
    "share_edit_requests idx_share_edit_requests_share_status (share_id=? AND status=?)", // Only this Share's pending edits.
    "share_key_requests sqlite_autoindex_share_key_requests_1 (request_id=?)", // One metering binding.
    "share_key_days PRIMARY KEY (key_id=? AND day=?)",                         // One UTC bucket.
    "share_request_logs sqlite_autoindex_share_request_logs_1 (request_id=?)", // One receipt by request ID.
    "share_request_health_evidence sqlite_autoindex_share_request_health_evidence_1 (share_id=?)", // One current health record.
    "share_model_probe_epochs sqlite_autoindex_share_model_probe_epochs_1 (epoch_id=?)", // One probe epoch.
    "share_model_probe_epochs idx_share_model_probe_epochs_open (share_id=?)", // Unique open epoch.
    "share_model_probe_epochs sqlite_autoindex_share_model_probe_epochs_2 (share_id=? AND starts_at_slot<?)", // Latest epoch for this slot, ordered LIMIT 1.
    "share_model_probe_epochs idx_share_model_probe_epochs_calendar (share_id=? AND starts_at_slot<?)", // Same prefix and order; SQLite may pick either.
    "share_model_health_slots sqlite_autoindex_share_model_health_slots_1 (share_id=? AND slot_start=?)", // Exact health slot.
    "share_model_probe_observations sqlite_autoindex_share_model_probe_observations_1 (observation_id=?)", // Unique observation.
    "share_value_pricing_snapshots sqlite_autoindex_share_value_pricing_snapshots_1 (revision=?)", // One revision, payload only on cache miss.
    "share_value_owner_model_price_history share_value_owner_model_price_history_idx (installation_id=? AND model_key=? AND effective_from_ms<?)", // Latest price as of the receipt, ordered LIMIT 1.
    "share_value_owner_model_price_history INTEGER PRIMARY KEY (rowid=?)", // Selected price versions by ID.
    "share_value_pricing_snapshots share_value_snapshot_meta (revision=?)", // Covered lookup for one revision.
];

// EQP prints aliases. Named indexes identify their own table. For scans,
// rowids and WITHOUT ROWID primary keys also follow aliases inside views.
fn aliases(sql: &str, views: &HashMap<String, String>, names: &mut HashMap<String, String>) {
    let sql = sql.to_ascii_lowercase();
    let words: Vec<_> = sql
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .collect();
    for (i, pair) in words.windows(2).enumerate() {
        if !matches!(pair[0], "from" | "join" | "update" | "into") {
            continue;
        }
        let table = pair[1];
        if let Some(view) = views.get(table) {
            aliases(view, views, names);
        }
        let mut rest = words[i + 2..].iter();
        if let Some(alias) = rest.find(|&&word| word != "as") {
            names.insert(alias.to_string(), table.to_string());
        }
    }
}

impl Connection {
    pub(crate) fn record_request_sql(&mut self) {
        self.query_log = Some(Default::default());
        self.log_writes = true;
    }

    pub(crate) fn assert_request_plans(&mut self, stages: &[&str]) {
        self.log_writes = false;
        let log = self.query_log.take().unwrap();
        let statements: BTreeSet<_> = std::mem::take(&mut *log.lock().unwrap())
            .into_iter()
            .collect();
        for stage in stages {
            assert!(
                statements.iter().any(|sql| sql.contains(stage)),
                "missing SQL for {stage}"
            );
        }
        let catalog = |sql| {
            self.prepare(sql)
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<HashMap<String, String>>>()
                .unwrap()
        };
        let indexes = catalog("SELECT name,tbl_name FROM sqlite_schema WHERE type='index'");
        let views = catalog("SELECT name,sql FROM sqlite_schema WHERE type='view'");
        let mut bad = Vec::new();
        for sql in statements {
            let plan = self
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap_or_else(|e| panic!("{e}\n{sql}"))
                .collect::<Result<Vec<_>>>()
                .unwrap();
            let mut names = HashMap::new();
            aliases(&sql, &views, &mut names);
            let verified = sql.contains("token_market_verified_orders");
            let mut journal_lookups = 0;
            for line in &plan {
                let Some((op, access)) = line.split_once(' ') else {
                    continue;
                };
                if !matches!(op, "SEARCH" | "SCAN") {
                    continue;
                }
                let (name, via) = access.split_once(" USING ").unwrap_or((access, ""));
                let path = via
                    .trim_start_matches("COVERING ")
                    .trim_start_matches("INDEX ")
                    .trim_end_matches(" LEFT-JOIN");
                let index = path.split_whitespace().next().unwrap_or_default();
                let table = indexes
                    .get(index)
                    .or_else(|| names.get(name))
                    .map_or(name, String::as_str);
                if !HISTORY.split_whitespace().any(|t| t == table) {
                    continue;
                }
                let key = format!("{table} {path}");
                if op != "SEARCH" || !ALLOWED.contains(&key.as_str()) {
                    bad.push(format!("{op} {key}\n{sql}\n{}", plan.join("\n")));
                }
                if table == "market_journal_postings" {
                    if path.contains("(journal_id=?") {
                        journal_lookups += 1;
                    } else {
                        assert!(
                            verified,
                            "unscoped wallet history\n{sql}\n{}",
                            plan.join("\n")
                        );
                    }
                }
                if index == "token_market_recent_quality" {
                    assert!(
                        sql.contains("ORDER BY seq DESC LIMIT 64"),
                        "unbounded attempts\n{sql}\n{}",
                        plan.join("\n")
                    );
                }
            }
            // An order's liability and a whole wallet have the same index
            // signature. All three wallet sums must start with the journal.
            if verified {
                assert!(journal_lookups >= 3, "{sql}\n{}", plan.join("\n"));
            }
        }
        assert!(
            bad.is_empty(),
            "unbounded or unexpected reads:\n{}",
            bad.join("\n\n")
        );
    }
}

#[test]
fn consumer_overview_and_detail_seek_the_buyers_time_range() {
    let c = crate::test_support::database().unwrap();
    for (sql, args) in [
        (
            crate::usage_account::consumer_log_sql(false),
            params!["buyer@example.org", 100, 200, i64::MAX],
        ),
        (
            crate::usage_account::consumer_log_sql(true),
            params!["buyer@example.org", 100, 200, i64::MAX, "abc", " "],
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(plan.contains("idx_share_request_logs_user_email_created (user_email=? AND created_at>? AND created_at<?)")
            && !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"), "{plan}");
    }
}

#[test]
fn provider_usage_seeks_each_shares_time_range() {
    let c = crate::test_support::database().unwrap();
    let (logs, gateway) = crate::usage_account::provider_queries();
    for (sql, args, index) in [
        (
            logs,
            params!["s", 100, 200, 0],
            "idx_share_request_logs_share_id",
        ),
        (
            gateway,
            params![
                "s",
                "2026-01-01T00:00:00Z",
                "2026-01-02T00:00:00Z",
                i64::MAX
            ],
            "idx_gateway_request_observations_share_time",
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.contains(&format!(
                "{index} (share_id=? AND created_at>? AND created_at<?)"
            )) && !plan.contains("SCAN ")
                && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
    }
}

#[test]
fn site_users_reads_each_history_by_index_without_per_user_scans() {
    use crate::usage_account::site_users::queries::{ORDERS, USERS, logs};
    let c = crate::test_support::database().unwrap();
    for (sql, args, expected) in [
        (
            USERS.to_owned(),
            params![100],
            &[
                "user_api_tokens_owner (user_id=?)",
                "wallet_statement_postings (subject_id=?)",
                "wallet_statement_journals (id=?)",
            ][..],
        ),
        (
            logs(),
            params![100, 200, i64::MAX, 4096],
            &[
                "idx_share_request_logs_created_at (created_at>? AND created_at<?)",
                "sqlite_autoindex_token_market_attempts_",
                "sqlite_autoindex_token_market_orders_",
            ][..],
        ),
        (
            ORDERS.to_owned(),
            params![100, 200, 0, 4096],
            &[
                "token_market_orders_history (started_ms>? AND started_ms<?)",
                "sqlite_autoindex_token_market_attempts_",
            ][..],
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            expected.iter().all(|index| plan.contains(index))
                && !plan.contains("TEMP B-TREE")
                && !plan
                    .lines()
                    .any(|line| line.contains("SCAN ") && line != "SCAN u"),
            "{plan}"
        );
    }
}
