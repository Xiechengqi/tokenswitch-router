# tokenswitch-router Migration

This document records two separate migrations and the schema migration list:

1. **Project rename** — `portr-rs` → `tokenswitch-router` (binary, config paths, env prefix)
2. **Client replacement** — the Tauri desktop client → `tokenswitch-client`
3. **Business database schema migrations** — every `schema/NNNN_*.sql` file (see the last section)

## Scope of the rename

This project was previously named `portr-rs`.

- Crate/binary name: `portr-rs` -> `tokenswitch-router`
- Release asset: `portr-rs-linux-amd64` -> `tokenswitch-router-linux-amd64`
- Default config dir: `~/.tokenswitch-router/`
- Preferred env prefix: `PORTR_RS_*` -> `TOKENSWITCH_ROUTER_*`
- Preferred internal probe paths:
  - `/_portr/health` -> `/_share-router/health`
  - `/_portr/request-logs` -> `/_share-router/request-logs`
  - `/_portr/share-runtime` -> `/_share-router/share-runtime`
- Preferred internal headers:
  - `X-Portr-Probe` -> `X-Share-Router-Probe`
  - `X-Portr-Error` -> `X-Share-Router-Error`
  - `X-Portr-Error-Reason` -> `X-Share-Router-Error-Reason`

## Compatibility removed

Legacy compatibility has been removed. Deployments must use:

- `TOKENSWITCH_ROUTER_*` environment variables
- env file at `~/.tokenswitch-router/.env`
- DB path at `~/.tokenswitch-router/tokenswitch-router.db`
- host key path at `~/.tokenswitch-router/ssh_host_ed25519_key`
- internal probe routes under `/_share-router/*`
- internal probe/error headers using `X-Share-Router-*`

Move existing deployments to the new names before upgrading to this version.

## Recommended deployment migration

1. Replace the binary with `tokenswitch-router`.
2. Update systemd or process manager commands to the new binary path.
3. Move env vars from `PORTR_RS_*` to `TOKENSWITCH_ROUTER_*`.
4. Move config files from `~/.config/portr-rs/` to `~/.tokenswitch-router/`.
5. Keep the old files around until you confirm the new deployment is stable.

## Example systemd changes

Before:

```ini
EnvironmentFile=%h/.config/portr-rs/.env
ExecStart=/opt/portr-rs/portr-rs
```

After:

```ini
EnvironmentFile=%h/.tokenswitch-router/.env
ExecStart=/opt/tokenswitch-router/tokenswitch-router
```

## Removal status

Legacy compatibility is removed in the current code. The entries above are
historical rename notes and migration instructions for operators upgrading from
older deployments.

---

# Client migration: Tauri desktop client → tokenswitch-client

## What changed

The router originally served a Tauri **desktop application** that
embedded a Rust tunnel client. That client has been fully replaced by
[`tokenswitch-client`](https://github.com/Xiechengqi/tokenswitch-client), a headless
Rust binary with no desktop dependency.

`tokenswitch-client` is now the **only supported client**. The desktop application
is no longer supported, and no compatibility path is maintained for it.

## Why

- The desktop app tied a share to a human being's workstation being powered on.
  A headless server can run unattended on any Linux host, which is what the
  Client Market supply model requires.
- Provisioning a share now means "SSH into a box and run a binary" rather than
  "install a GUI app and keep it open". This is what `install-client.sh`
  automates.
- The security model changed accordingly. The old design memo argued at length
  about embedding secrets in a redistributable desktop binary. That threat model
  no longer applies: credentials live in an operator-controlled server process,
  and the router never holds upstream provider credentials at all.

## What operators need to do

Nothing, if you are running a current deployment. The router has no
desktop-specific code paths left to disable, and no configuration keys changed as
part of this migration.

If you still have Tauri desktop instances pointed at this router:

1. They will fail on protocol epoch mismatch or signature verification. There is
   no fallback.
2. Migrate each one by deploying `tokenswitch-client` on a host and re-registering.
   Shares must be recreated; installation identity is not transferable between
   the two clients.

## Provisioning

`install-client.sh` in this repository downloads and initializes
`tokenswitch-client` on a host. The Router serves it at `/install-client.sh` with
the configured Client release written in; the host owner runs it manually. The
Router no longer provisions hosts over SSH.

## Protocol

The router ↔ `tokenswitch-client` contract — registration, leases, tunnel
establishment, the control plane, and ingress identity injection — is documented
in [协议文档](protocol.md).

---

# Business database schema migrations

`src/schema.rs` applies the files in `schema/` in order. `0001_baseline.sql` is the
frozen fresh-install baseline; every later file is one entry in `MIGRATIONS`, and
each managed database records the checksum of every applied file. Released files
are never edited: a schema change is always a new file. The metrics database is
separate and is not versioned here.

| # | File | Change |
|---:|---|---|
| 0001 | `0001_baseline.sql` | Fresh-install baseline for the business database |
| 0002 | `0002_security_and_market_indexes.sql` | Buyer/supplier indexes on market credit accounts |
| 0003 | `0003_share_descriptor_sync.sql` | Share descriptor generation and fingerprint |
| 0004 | `0004_market_billing_integrity.sql` | Trial and free-usage ledgers for market subscriptions |
| 0005 | `0005_market_transaction_integrity.sql` | Idempotency keys for Client Market batches |
| 0006 | `0006_share_control_reliability.sql` | Retry and dead-letter state for Share control operations and edits |
| 0007 | `0007_client_market_job_leases.sql` | Worker leases for (SSH-era) provisioning jobs |
| 0008 | `0008_client_market_terminal_authorizations.sql` | Provider terminal authorizations (SSH era) |
| 0009 | `0009_share_market_price_changes.sql` | Share Market price change records |
| 0010 | `0010_share_market_reconciliation_cursor.sql` | Share Market subscription reconcile cursor |
| 0011 | `0011_installation_upgrade_tasks.sql` | Remote Client upgrade tasks |
| 0012 | `0012_share_request_log_recovery_cursors.sql` | Request-log recovery cursors |
| 0013 | `0013_drop_client_market_recovery.sql` | Drop the retired SSH recover worker's jobs |
| 0014 | `0014_share_remote_policy.sql` | Remote Share policy columns (auto start, credits, banked reset) |
| 0015 | `0015_notification_channels.sql` | Channel-neutral user notifications and Telegram binding |
| 0016 | `0016_user_notification_channel_checks.sql` | Notification channel check history |
| 0017 | `0017_telegram_failure_diagnostics.sql` | Separate Telegram transport error from user-facing reason |
| 0018 | `0018_single_delivery_channel.sql` | One delivery channel per notification |
| 0019 | `0019_retire_legacy_token_market.sql` | Retire the Router-local Token Market integration |
| 0020 | `0020_share_free_access_policy.sql` | Canonical Share free-access policy |
| 0021 | `0021_physically_retire_legacy_token_market.sql` | Drop the former Token Market tables |
| 0022 | `0022_client_market_subscription_subdomain.sql` | Normalize Client Market subscription subdomains |
| 0023 | `0023_share_market_rent_contract.sql` | Share Market rent quotes |
| 0024 | `0024_share_market_contract_integrity.sql` | Quote app identity for Share Market contracts |
| 0025 | `0025_share_market_completion.sql` | Net accrual allocation for older invoice credits |
| 0026 | `0026_share_market_all_apps.sql` | A seat covers all advertised Share apps |
| 0027 | `0027_share_model_health_slots.sql` | Share model health slots |
| 0028 | `0028_share_model_health_evidence.sql` | Model probe observations |
| 0029 | `0029_installation_online_days.sql` | Per-day Client online rate |
| 0030 | `0030_user_model_routing.sql` | Model hub routing profiles, routes and events |
| 0031 | `0031_user_model_routing_wildcard.sql` | Explicit `*` model route |
| 0032 | `0032_grok_media_policy_and_request_kinds.sql` | Grok media switches and request kinds |
| 0033 | `0033_request_usage_semantics.sql` | Cache-usage observed and estimated-usage flags |
| 0034 | `0034_share_market_seat_trial.sql` | Share Market seat trials |
| 0035 | `0035_share_client_bans.sql` | Share client bans |
| 0036 | `0036_installation_upgrade_diagnostics.sql` | Upgrade failure diagnostics |
| 0037 | `0037_binance_auto_settlement.sql` | Binance supplier payment accounts (retired merchant rail) |
| 0038 | `0038_bark_notification_channels.sql` | Bark user bindings |
| 0039 | `0039_model_price_catalog.sql` | Model price catalog and listing usage rollup |
| 0040 | `0040_share_request_error_snapshots.sql` | Last-N non-2xx request snapshots |
| 0041 | `0041_binance_settlement_hardening.sql` | Binance polling cursor persistence |
| 0042 | `0042_user_notification_history.sql` | Notification history indexes |
| 0043 | `0043_share_requested_model_blocks.sql` | Per-Share requested-model blocks |
| 0044 | `0044_share_request_error_source.sql` | Error source for log-recovery failures |
| 0045 | `0045_share_recent_errors_authenticated_llm_only.sql` | Recent errors limited to authenticated LLM requests |
| 0046 | `0046_binance_receipt_history.sql` | External receipt history index |
| 0047 | `0047_binance_api_managed_uid.sql` | Binance UID derived from verified API credentials |
| 0048 | `0048_binance_api_key_only.sql` | Binance payment details owned by API credentials |
| 0049 | `0049_market_prepaid_funding.sql` | Merchant-scoped prepaid funding (retired) |
| 0050 | `0050_market_funding_runway_alerts.sql` | Funding runway alert state |
| 0051 | `0051_market_recurring_billing.sql` | Calendar-month prepaid billing |
| 0052 | `0052_market_provider_registry.sql` | Market Provider identity registry |
| 0053 | `0053_market_platform_wallet.sql` | Platform wallet ledger |
| 0054 | `0054_market_platform_contracts.sql` | Wallet-funded contract rail |
| 0055 | `0055_market_fx_rate.sql` | Persist last verified USD/CNY quote |
| 0056 | `0056_market_dujiaopay_callback.sql` | DujiaoPay callback verification modes |
| 0057 | `0057_market_payment_channel_lifecycle.sql` | Payment channels archived, never deleted |
| 0058 | `0058_market_platform_delivery.sql` | Control-plane delivery observations |
| 0059 | `0059_market_platform_health_fence.sql` | Fresh health sample before first billing |
| 0060 | `0060_market_service_disputes.sql` | Service disputes freezing earning lots |
| 0061 | `0061_market_wallet_service_priority.sql` | Buyer-scoped wallet funding tie breaker |
| 0062 | `0062_market_wallet_cutover_approval.sql` | Owner approval before real wallet payments |
| 0063 | `0063_market_finance_emergency_pause.sql` | Finance emergency pause |
| 0064 | `0064_market_topup_recovery_evidence.sql` | Redacted top-up recovery evidence |
| 0065 | `0065_market_topup_auto_close.sql` | 30-minute top-up verification deadline |
| 0066 | `0066_market_topup_buyer_abandon.sql` | Buyer stops a checkout |
| 0067 | `0067_market_topup_gateway_observations.sql` | Redacted DujiaoPay field-presence observations |
| 0068 | `0068_market_topup_check_progress.sql` | Buyer-requested status check progress |
| 0069 | `0069_market_topup_state_v2.sql` | Top-up state machine v2 |
| 0070 | `0070_market_channel_rollout_settings.sql` | Payment channel rollout settings |
| 0071 | `0071_market_notifications.sql` | Wallet/Provider notification outbox |
| 0072 | `0072_market_earning_holds.sql` | Provider earning holds with cause |
| 0073 | `0073_market_owner_actions.sql` | Owner actions on unsettled top-ups |
| 0074 | `0074_market_payout_v2.sql` | Withdrawal/refund hardening (later retired) |
| 0075 | `0075_market_wallet_policy.sql` | Non-withdrawable balances, fee and transfer policy |
| 0076 | `0076_market_provider_commission.sql` | Provider commission (default 10%) |
| 0077 | `0077_market_earning_wallet_conversion.sql` | Matured earnings converted to wallet balance |
| 0078 | `0078_market_c2c.sql` | C2C balance market (retired by 0142) |
| 0079 | `0079_market_automatic_earnings.sql` | Automatic earnings credit |
| 0080 | `0080_market_c2c_description.sql` | C2C listing description (retired) |
| 0081 | `0081_email_session_verification.sql` | Email login session proves email ownership |
| 0082 | `0082_market_topup_mode_isolation.sql` | Top-up availability separate from finance mode |
| 0083 | `0083_market_c2c_acceptance.sql` | Persistent C2C listings (retired) |
| 0084 | `0084_market_c2c_auto_accept.sql` | C2C automatic orders (retired) |
| 0085 | `0085_market_session_authorization.sql` | Financial authorization uses the Router login |
| 0086 | `0086_market_notification_deliveries.sql` | Channel-specific market notification deliveries |
| 0087 | `0087_market_provider_contacts.sql` | Provider support contacts |
| 0088 | `0088_account_quota_projection.sql` | Millisecond start time and quota source on request logs |
| 0089 | `0089_market_suspension_notifications.sql` | Suspension notification de-duplication |
| 0090 | `0090_user_passwords.sql` | Optional user passwords |
| 0091 | `0091_market_notification_safety.sql` | Submission vs delivery receipts |
| 0092 | `0092_market_client_trial_policy.sql` | Client trial policy |
| 0093 | `0093_market_share_trials.sql` | Share trial defaults and revision |
| 0094 | `0094_user_home_entry.sql` | Per-user home entry preference |
| 0095 | `0095_client_market_termination.sql` | Client early-termination terms |
| 0096 | `0096_client_market_trial_resets.sql` | Client trial shared across rentals |
| 0097 | `0097_notification_center.sql` | Notification center business events |
| 0098 | `0098_client_termination_workbench.sql` | Client termination dispute workbench |
| 0099 | `0099_client_market_rental_audit.sql` | Client rental audit identity |
| 0100 | `0100_market_payment_single_active_method.sql` | One active channel per top-up method |
| 0101 | `0101_share_value_quotas.sql` | API-equivalent value quotas |
| 0102 | `0102_retire_dashboard_ux_telemetry.sql` | Drop write-only UX telemetry |
| 0103 | `0103_share_market_value_quota.sql` | Share Market seats sell value quota |
| 0104 | `0104_share_market_value_trials.sql` | Value-quota seat trials |
| 0105 | `0105_client_rental_buyer_history.sql` | Buyer rental history by user ID |
| 0106 | `0106_value_tariff_delivery.sql` | Execution-price delivery evidence |
| 0107 | `0107_share_market_termination.sql` | Share early-termination terms |
| 0108 | `0108_share_control_recovery.sql` | Share control retry provenance |
| 0109 | `0109_share_live_model_health.sql` | Manual live model health evidence |
| 0110 | `0110_user_model_route_candidates.sql` | Ordered model route candidates |
| 0111 | `0111_universal_value_resources.sql` | Universal resource price catalog |
| 0112 | `0112_quota_unit_conversions.sql` | Quota unit conversion receipts |
| 0113 | `0113_share_value_owner_prices.sql` | Owner text-token prices per Client |
| 0114 | `0114_router_browser_session_isolation.sql` | Browser session isolation from tunnels |
| 0115 | `0115_financial_request_security.sql` | Financial request proofs and credentials |
| 0116 | `0116_wallet_risk_recovery.sql` | Wallet risk policy, events and recovery |
| 0117 | `0117_share_capability_policy.sql` | Share capability policy |
| 0118 | `0118_ultrafast_pricing.sql` | Independent Ultrafast tariff in the price catalog |
| 0119 | `0119_grant_capability_contract.sql` | Per-grant capability contract (descriptor v14) |
| 0120 | `0120_client_binary_preparation.sql` | Client binary preparation |
| 0121 | `0121_wallet_password_confirmation_pending_transfers.sql` | Login password confirms wallet actions; pending transfers |
| 0122 | `0122_share_trial_only_seat_termination.sql` | Share trial-only rentals and seller early termination |
| 0123 | `0123_trial_conversion_cursor_repair.sql` | Repair trial conversion billing cursors |
| 0124 | `0124_client_host_health.sql` | Client host health |
| 0125 | `0125_client_host_health_bootstrap.sql` | Host health monitor bootstrap |
| 0126 | `0126_client_host_health_calendar.sql` | Daily host health calendar |
| 0127 | `0127_online_client_leasing.sql` | Online Client leasing over the inbound tunnel |
| 0128 | `0128_client_workspace_delivery.sql` | Online Client preflight and workspace delivery |
| 0129 | `0129_client_rental_management.sql` | Client rental management tasks |
| 0130 | `0130_online_client_supply_availability.sql` | Online supply availability probes |
| 0131 | `0131_client_market_seller_controls.sql` | Seller reclaim, titles, pause, trial-only |
| 0132 | `0132_client_identity_and_offline_unlisting.sql` | Client identity recovery and offline unlisting |
| 0133 | `0133_share_market_rental_audit.sql` | Share rental audit identity |
| 0134 | `0134_client_listing_trial_hours.sql` | Client listing trials in hours |
| 0135 | `0135_share_service_terminal.sql` | Share request service-terminal evidence |
| 0136 | `0136_share_value_quota_breakdown.sql` | Persist value-quota breakdown |
| 0137 | `0137_model_hub_agent_policy.sql` | Model hub Agent detection policy |
| 0138 | `0138_agent_capture_audit.sql` | Agent capture audit |
| 0139 | `0139_model_hub_agent_layers.sql` | Model hub Agent layers |
| 0140 | `0140_market_vouchers.sql` | Funded wallet vouchers |
| 0141 | `0141_model_hub_agent_route_default.sql` | Agent detection joins routing by default |
| 0142 | `0142_retire_c2c.sql` | Retire C2C; vouchers are the only balance market |
| 0143 | `0143_gemini_ingress.sql` | Signed, typed Gemini ingress bindings |
| 0144 | `0144_installation_process_operations.sql` | Remote Client restart and shutdown |
| 0145 | `0145_client_subdomain_change.sql` | Client subdomain change replaces takeover |
| 0146 | `0146_client_lease_physical_host.sql` | Leases served on the Client's own subdomain |
| 0147 | `0147_share_request_log_agent_key.sql` | Recognized Agent key on request logs |
| 0148 | `0148_voucher_seller_payment.sql` | One payment setup per voucher seller |
| 0149 | `0149_voucher_rate_pricing.sql` | Voucher prices follow live USD/CNY |
| 0150 | `0150_voucher_card_codes.sql` | Per-card codes from issue |
| 0151 | `0151_binance_pay.sql` | Binance Pay wallet top-up channel |
| 0152 | `0152_dujiaopay_direct_default.sql` | DujiaoPay channels default to direct payment |
| 0153 | `0153_voucher_market_cleanup.sql` | Voucher market cleanup after C2C retirement |
| 0154 | `0154_request_moderation.sql` | Request moderation rules, events and appeals |
| 0155 | `0155_antigravity_gemini_only.sql` | Antigravity Clients publish Gemini only |
| 0156 | `0156_voucher_handoff.sql` | Voucher handoff |
| 0157 | `0157_share_configured_support.sql` | Configured Share support |
| 0158 | `0158_share_save_fences.sql` | Share save fences |
| 0159 | `0159_share_model_filter_intents.sql` | Share model filter intents |
| 0160 | `0160_share_request_log_client_identity.sql` | Client identity on Share request logs |
| 0161 | `0161_moderation_decisions.sql` | Moderation decisions, policy snapshots, trials and counters |
| 0162 | `0162_metrics_usage_outbox.sql` | Durable usage observations for metrics replay and authenticated Gateway request bindings |
| 0163 | `0163_share_onboarding.sql` | First Share rental connection and copy events, unique per subscription and event |
| 0164 | `0164_client_onboarding.sql` | Client rental onboarding milestones |
| 0165 | `0165_share_protection.sql` | Free Share protection policies, user blocks and events |
| 0166 | `0166_share_error_history.sql` | Share error history ownership scopes and indexes for status filtering, pagination and expiry |
| 0167 | `0167_buddy_agent_layers.sql` | CodeBuddy and WorkBuddy routing keys and audit labels, preserving candidates and signature users |
| 0168 | `0168_codex_images.sql` | Image metering summary on Share request logs, indexed for the image request history filters |
| 0169 | `0169_client_notification_lanes.sql` | Independent installation and offline notification switches |
| 0170 | `0170_client_owner_activation.sql` | Separate installation requests from confirmed Client owners |
| 0171 | `0171_share_visibility.sql` | Personal Share discovery preference |
| 0172 | `0172_client_lifecycle.sql` | Client lifecycle operations and pending file cleanup |
| 0173 | `0173_share_request_health_evidence.sql` | Request-verified model health slots (`evidence_*` observation columns, superseded probe failures) and the cold-start request evidence table |
| 0174 | `0174_freehand_agent_layer.sql` | Adds the `freehand` Agent key to the routing layer, routing Agent settings and capture signature CHECK constraints (same rebuild as 0167) |
| 0175 | `0175_model_route_strategy.sql` | Adds `user_model_routes.strategy` (`priority` / `balanced`, default `priority`): how new client sessions pick a failover target |
| 0176 | `0176_share_favorites.sql` | Personal Share favorites keyed by session email and Share ID |
| 0177 | `0177_share_rental_plans.sql` | Frozen Share rental terms, renewal reservations, add-on orders, financial reconciliation and quota reminders |
| 0178 | `0178_share_blocked_renewals.sql` | Turns automatic renewal off on monthly Share contracts whose terms cannot renew (finite lifetime allowance, or seller stopped renewals) |
| 0179 | `0179_token_market.sql` | Local metered model catalog, paid keys, allocation, order holds, settlement, audit and reconciliation |
| 0180 | `0180_token_market_key_secrets.sql` | Encrypted API key copies for the signed-in buyer, removed on revocation or replacement |
| 0181 | `0181_token_market_scheduling.sql` | Paid Key price ceilings, delivery-confirmed sessions, scoped decisions and expiring account load |
| 0182 | `0182_moderation_feedback.sql` | Upstream policy feedback, review and appeals, with optional session cooldowns and media checks |
| 0183 | `0183_router_browser_accounts.sql` | Several saved logins per browser, one active, without plaintext tokens |
| 0184 | `0184_token_market_reviews.sql` | Token Market dispute reviews beside the immutable settlement |
| 0185 | `0185_token_market_evidence.sql` | Per-order settlement contracts, delivery evidence and stop charges |
| 0186 | `0186_token_market_authority.sql` | Intents stopped before an order exists |
| 0187 | `0187_token_market_schedules.sql` | Seller selling hours, versioned and private |
| 0188 | `0188_token_market_admission.sql` | Signed Share source evidence and Owner verifications |
| 0189 | `0189_token_market_listing.sql` | Per-API receiving rules and explicit seller listings |
| 0190 | `0190_token_market_listing_edits.sql` | A replacement listing waits beside the live one until the Client answers |
| 0191 | `0191_token_market_api_lists.sql` | Supplier rules become plain API lists. The fixed/passthrough choice is gone |
| 0192 | `0192_share_daily_quota.sql` | Shares sold as daily USD quota: offers, subscriptions, prepaid lots, outages, daily settlements and claims. Rebuilds `share_control_operations` with a `product` column |
| 0193 | `0193_share_daily_capacity.sql` | What an account behind a Share can roughly serve, reported by its Client and shown only to the seller |
| 0194 | `0194_agent_fingerprints_only.sql` | Captured signatures keep only what a fingerprint proves: labels from paths and headers are cleared and their two source columns dropped |
| 0195 | `0195_share_daily_pools.sql` | Group buying: groups, their members' reservations, and the reconciliation view that also covers them |
| 0196 | `0196_share_daily_whole.sql` | Whole Shares rented to one buyer: the mode on offers and subscriptions, what the seller's side used per day, private-use records, and the provider's percentage next to metered usage |
| 0197 | `0197_subscription_usage.sql` | Subscription value per tier and hourly token sums per Share, with triggers that mark changed hours. Display only |
| 0199 | `0199_market_alerts.sql` | Stock alerts across the three markets: conditions, scan state and the one-time notification marker |
| 0201 | `0201_voucher_alerts.sql` | Vouchers join the stock-alert markets; existing alerts and indexes are preserved |
| 0202 | `0202_token_source_requests.sql` | Seller requests for Token Market custom-source review, one open per Share, closed as approved/declined/withdrawn/stale |
| 0203 | `0203_provider_income_sources.sql` | Views only: provider income gains daily Share subscriptions and the Share or Client that earned each amount |
| 0204 | `0204_client_runtime_gc_protection.sql` | Keeps Client rental obligations and live Share subscriptions safe during offline unlisting and runtime cleanup |
| 0205 | `0205_share_daily_overflow.sql` | Optional dedicated Token Market key for daily Share subscriptions and indexed key history for the UTC spending limit |
| 0206 | `0206_share_daily_overflow_outage.sql` | Separate consent for daily Share continuation during seller outages, off for existing subscriptions |
| 0207 | `0207_share_daily_sold_content.sql` | Save each daily Share quote and paid period’s service, change history and renewal consent / 保存按天订阅报价和本期内容、变化记录与续订确认 |
| 0208 | `0208_share_keys.sql` | Add Share restrictions, expiry, per-key daily limits and request usage / 增加 Key 的 Share 范围、到期时间、每日上限与请求用量归属 |
| 0209 | `0209_secret_protection.sql` | Add buyer key protection preferences and masked per-recipient exposure records / 增加买家密钥保护设置和分接收方的掩码记录 |
| 0210 | `0210_usage_comparison.sql` | Add independent per-request estimates and indexed seven-day comparisons. No billing changes. / 新增逐笔估算、七天对照和索引。估算不用于计费。 |
| 0211 | `0211_market_claim_feedback.sql` | Store claim snapshots and seller responses. Hold open Token payouts and start fresh 72-hour windows. / 保存申诉快照和卖家回应。未结的 Token 申诉暂停放款，旧申诉重新计时72小时。 |
| 0212 | `0212_share_daily_periods.sql` | Add current and next daily quota terms (7 or 30 days) and the seller’s seven-day option. Existing subscriptions keep 30 days. |
| 0213 | `0213_share_daily_seller_record.sql` | Index paid subscriptions by seller, effective base lots by expiry and delivered subscription days for the read-only seller record. |
| 0214 | `0214_market_todos.sql` | Index upcoming daily renewals, open voucher cases and unresolved Client compensation claims for the read-only notification checklist. |
| 0215 | `0215_wallet_statement.sql` | Index wallet postings by user, time and journal. Cover journal and Token order lookups for monthly statements and CSV exports. / 为月账单和 CSV 导出增加钱包分录、流水和 Token 订单索引。 |
| 0216 | `0216_market_maintenance.sql` | Store one open maintenance plan per Client and index recent requests for quiet hours. / 每台 Client 只保留一项未结束的维护，按索引查询近期请求。 |
| 0217 | `0217_client_first_call.sql` | Record connection and first call milestones for Client rentals and index successful requests. / 记录租户接入和首次调用成功的进度，为成功请求建立索引。 |
| 0218 | `0218_share_daily_web_search.sql` | Store daily web search support, terms, quoted prices and period entitlements. / 记录每日额度的联网搜索能力、条款、报价和账期权益。 |
| 0219 | `0219_client_lease_changes.sql` | Save and backfill Client lease egress and AI access, track hourly checks and preserve free exit reasons. / 保存并回填 Client 租约成交时的出口和模型服务状态，记录复查结果及免费退租原因。 |
| 0220 | `0220_voucher_reopened_orders.sql` | Link a reopened voucher order to its original once and protect that link from edits. / 卡密订单最多恢复一次。新订单与原单的关联不可修改。 |
| 0221 | `0221_share_daily_access.sql` | Let buyers request access to daily quota and pool offers; keep existing requests and the pending scope. / 每日额度和拼团支持申请准入，保留原有申请和待审范围。 |
| 0222 | `0222_share_daily_overflow_account.sql` | Store the buyer's separate consent to continue pay-as-you-go when the seller's account hits its official limit, off for existing subscriptions. / 单独记录买家是否同意在卖家账号的官方限额用完时按量继续，已有订阅默认关闭。 |
| 0223 | `0223_binance_pay_outcomes.sql` | Record what happened to a Binance transfer that does not match its order, link a correction order to the original and keep the gateway cost rate per order. / 记录与订单不符的币安转账如何处理，更正订单关联原单，并按订单保存通道费率。 |
| 0224 | `0224_online_client_moves.sql` | Record tenant workspace moves between Client leases: steps, fixed error codes and Share mappings, never credentials. / 记录租客在两份 Client 租约之间搬工作区的进度、固定错误码和 Share 对应关系，不含凭据。 |
| 0225 | `0225_dujiaopay_outcomes.sql` | Record returned DujiaoPay payments and the confirmation count, and keep the quoted gateway cost per order. / 记录已退回的 DujiaoPay 付款和确认数，按订单保存报价时的通道费率。 |
| 0226 | `0226_token_market_search.sql` | Add Token Market search support to signed Client reports, Key settings and order counts and status. / 仅加列，记录 Client 上报的搜索能力、Key 开关和订单搜索状态及次数。 |
| 0227 | `0227_online_client_price_changes.sql` | Hold one pending renewal price per Client lease with its effective month, version and the tenant's consent. / 每份 Client 租约最多保存一条待生效的续租价，含生效月份、版本号和租客是否同意。 |
| 0228 | `0228_topup_payment_reports.sql` | Record a buyer's report of a payment that did not arrive, with its reference, count and result. / 仅加列，记录买家上报的未到账付款、付款编号、上报次数和处理结果。 |
| 0229 | `0229_share_service_hours.sql` | Store eight days of hourly Router counts by Share and caller. / 按 Share 和调用者汇总 Router 每小时的请求结果，保留 8 天。 |
| 0230 | `0230_share_daily_covers.sql` | Track the platform's downtime payment to the seller once per Share lot and UTC day. / 按批次和 UTC 日记录平台停机给卖家的补款，不补历史结算。 |
| 0231 | `0231_supplier_model_prices.sql` | Supplier prices, history, candidates, usage, quota overlays and order repricing on supplier changes. / 记录供应商模型定价、历史、候选、用量和额度价差，允许未结订单切换供应商时重新核价。 |
| 0232 | `0232_token_market_route_orders.sql` | The order of Shares set by hand per Token Market model, for the whole site or one seller. / 按模型保存 Token 市场手动排列的 Share 顺序，分全站和单个卖家。 |
| 0233 | `0233_usage_burn.sql` | Reported cost, supported cost and their ratio for each usage comparison, without backfill. / 用量对比新增按官方价折算的上报金额、合理金额和两者的倍数；仅加列，不补历史。 |
| 0234 | `0234_client_reclaim_compensation.sql` | What a seller owes for taking a Client back inside a paid period, for quotes made from now on. / 记录卖家在付费周期内提前收回 Client 时应付的补偿，只对之后的新报价生效。 |
| 0235 | `0235_token_market_trials.sql` | Record seller consent, the site switch and trial prices. Verify zero wallet movement and exclude trials from financial totals. / 保存卖家试用许可、站长总开关和试用原价。核对试用单没有资金变动，财务汇总排除试用。 |
| 0236 | `0236_client_idle_release.sql` | Freeze idle release in new free Client quotes and track workspace use. / 免费 Client 挂售默认开启闲置收回。新报价记录开关，租约记录最近使用时间和闲置天数。旧报价不受影响。 |
| 0237 | `0237_claude_supplier_key.sql` | Unify Claude subscription usage, model listings and pricing under `claude_oauth`. If both keys have price history for a model, keep the `claude_oauth` setting. / Claude 订阅用量、模型列表和定价统一使用 `claude_oauth`。同一模型两边都有定价历史时保留 `claude_oauth` 的设置。 |
| 0238 | `0238_token_market_conversations.sql` | Group past Token Market orders by buyer, UTC day and Key. Index conversation totals and their orders. / 旧订单按买家、UTC 日和 Key 归组，生成对话汇总，给对话列表和订单明细加索引。 |
| 0239 | `0239_token_market_hot_queries.sql` | Verify each Token order by journal and index recent attempts, daily totals and Share metadata. / Token 订单按凭证自查，为近期尝试、日汇总和 Share 元数据加索引。 |
| 0240 | `0240_share_daily_answers.sql` | Keep distinct upstream model reports for 30 days with per-Share, buyer and time indexes. / 保存付费 Share 请求中判定不同的上游自报模型，按请求去重，保留 30 天，按 Share、买家和时间索引。 |
| 0241 | `0241_model_route_expiring.sql` | Add `user_model_routes.expiring_first` with a default of 0. Store `expiring` as `priority` with the flag set so older Routers use saved order. / 新增到期优先标记，沿用原策略约束和手排顺序，旧规则不变。 |
| 0242 | `0242_token_market_fallback.sql` | Store an optional fallback model on Token Market keys and the requested model on substituted orders. / Token 市场密钥可设备用模型，仅换用时在订单记录原模型。 |
| 0243 | `0243_market_service_dispute_notes.sql` | Record notes on service disputes. / 记录服务纠纷备注。 |
| 0244 | `0244_user_login_devices.sql` | Remember sign-in devices per user and backfill live sessions, including parked accounts. / 按用户记录登录设备，回填有效会话及可切回的账号，不保存 IP 或原始 User-Agent。 |
| 0245 | `0245_token_market_avoided_sellers.sql` | Remember the sellers a Token Market buyer no longer uses. / 记录 Token 市场买家不再使用的卖家。 |
| 0246 | `0246_share_daily_account_meter.sql` | Clear capacity figures and readings that could count a request several times; Clients report them again within the hour. Private-use records stay. / 清空可能重复计数的容量参考和读数，Client 一小时内重新上报，已有的私用记录保留。 |
