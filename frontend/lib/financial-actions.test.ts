import assert from "node:assert/strict";
import test from "node:test";
import { financialActionKey } from "./financial-actions";
import en from "./i18n-catalogs/en/settings";
import zh from "./i18n-catalogs/zh-CN/settings";
import { walletMessagesEn, walletMessagesZh } from "./wallet-messages";

const wallet = "/v1/market-wallet";
const finance = "/v1/admin/market-finance";
const channels = "/v1/admin/market-payment-channels";
const perpay = "/v1/admin/market-perpay";
const binance = "/v1/admin/binance-pay";
const token = "/v1/admin/token-market";
const userCards = wallet + "/vouchers/actions";
const adminCards = finance + "/vouchers/actions";
const topup = finance + "/topups/t";
const perpayOrder = perpay + "/orders/o";
const binanceOrder = binance + "/orders/o/resolve";
const actions = token + "/actions";
const other = "financialConfirm.do.other";

// Just the fields that distinguish the operations. Empty strings are bodyless requests.
const cases: [string, string, object | "", string][] = [
  ["POST", wallet + "/transfers", { quoteId: "q" }, "transfer"],
  ["POST", wallet + "/transfers/t%2F1/return/approve", { expectedVersion: 1 }, "transferReturn"],
  ["POST", finance + "/transfers/t/return-request", {}, "transferReturnRequest"],
  ["POST", userCards, { command: { action: "issue", faceMinor: 50000, quantity: 1 } }, "voucherIssue"],
  ["POST", userCards, { command: { action: "issue", listMultiplierBps: 10000 } }, "voucherIssueListed"],
  ["POST", userCards, { command: { action: "revealCodes" } }, "voucherReveal"],
  ["POST", userCards, { command: { action: "revealCodes", handOff: false } }, "voucherReveal"],
  ["POST", userCards, { command: { action: "revealCodes", handOff: true } }, "voucherRevealHandoff"],
  ["POST", userCards, { command: { action: "reclaimCards" } }, "voucherReclaim"],
  ["POST", userCards, { command: { action: "resolveHandoff", handedOff: true } }, "voucherHandedOff"],
  ["POST", userCards, { command: { action: "resolveHandoff", handedOff: false } }, "voucherKept"],
  ["POST", userCards, { command: { action: "order", operation: "deliver" } }, "voucherDeliver"],
  ["POST", adminCards, { command: { action: "policy" } }, "voucherPolicy"],
  ["POST", adminCards, { command: { action: "freeze", frozen: true } }, "voucherFreeze"],
  ["POST", adminCards, { command: { action: "freeze", frozen: false } }, "voucherUnfreeze"],
  ["POST", adminCards, { command: { action: "resolve", decision: "deliver" } }, "voucherRuleDeliver"],
  ["POST", adminCards, { command: { action: "resolve", decision: "return" } }, "voucherRuleReturn"],
  ["POST", adminCards, { command: { action: "resolve", decision: "falsePayment" } }, "voucherRuleFalsePayment"],
  ["POST", adminCards, { command: { action: "resolve", decision: "closeLate" } }, "voucherRuleCloseLate"],
  ["POST", adminCards, { command: { action: "resolve", decision: "clearRestriction" } }, "voucherRuleClearRestriction"],
  ["POST", adminCards, { command: { action: "resolve", decision: "uphold" } }, "voucherRuleUphold"],
  ["POST", adminCards, { command: { action: "resolve", decision: "reversalConfirmed" } }, "voucherRuleReversalConfirmed"],
  ["POST", adminCards, { command: { action: "resolve", decision: "reversalDismissed" } }, "voucherRuleReversalDismissed"],
  ["POST", adminCards, { command: { action: "ask", target: "buyer" } }, "voucherAskBuyer"],
  ["POST", adminCards, { command: { action: "ask", target: "seller" } }, "voucherAskSeller"],
  ["POST", adminCards, { command: { action: "ask", target: "both" } }, "voucherAskBoth"],
  ["POST", adminCards, { command: { action: "handler", enabled: true } }, "handlerAdd"],
  ["POST", adminCards, { command: { action: "handler", enabled: false } }, "handlerRemove"],
  ["POST", adminCards, { command: { action: "suspend", suspended: true } }, "suspend"],
  ["POST", adminCards, { command: { action: "suspend", suspended: false } }, "unsuspend"],

  ["PUT", finance + "/pause", { newOrdersPaused: true, expectedVersion: 2 }, "pauseRentals"],
  ["PUT", finance + "/pause", { newOrdersPaused: false }, "resumeRentals"],
  ["PUT", finance + "/pause", { newTopupsPaused: true }, "pauseTopups"],
  ["PUT", finance + "/pause", { newTopupsPaused: false }, "resumeTopups"],
  ["PUT", finance + "/pause", { newOrdersPaused: true, newTopupsPaused: false }, "pauseSettings"],
  ["PUT", finance + "/pause", { newOrdersPaused: false, newTopupsPaused: true }, "pauseSettings"],
  ["PUT", finance + "/pause", { newOrdersPaused: true, newTopupsPaused: true }, "pauseSettings"],
  ["PUT", finance + "/pause", { newOrdersPaused: false, newTopupsPaused: false }, "pauseSettings"],
  ["PUT", finance + "/mode", { mode: "enabled" }, "topupsOpen"],
  ["PUT", finance + "/mode", { mode: "disabled" }, "topupsClose"],
  ["PUT", finance + "/mode", { mode: "shadow" }, "topupsOwner"],
  ["PUT", finance + "/wallet-policy", {}, "walletPolicy"],
  ["PUT", finance + "/commission-policy", {}, "commission"],
  ["PUT", finance + "/risk-policy", {}, "riskLimits"],
  ["PUT", finance + "/risk-policy/circuit", { open: true }, "circuitOpen"],
  ["PUT", finance + "/risk-policy/circuit", { open: false }, "circuitClose"],
  ["POST", finance + "/cases/c/resolve", {}, "caseClose"],
  ["POST", finance + "/cases/recheck", { cursor: null }, "caseRecheck"],
  ["POST", finance + "/earning-holds", {}, "holdPlace"],
  ["POST", finance + "/earning-holds/release", { reasonKind: "manual" }, "holdRelease"],
  ["POST", finance + "/earning-holds/release", { reasonKind: "legacy_unknown" }, "holdReleaseLegacy"],
  ["POST", topup + "/manual-credit", { dryRun: false }, "topupCredit"],
  ["POST", topup + "/manual-credit", { dryRun: false, decision: "credit" }, "topupCredit"],
  ["POST", topup + "/manual-credit", { dryRun: false, decision: "credit_received" }, "topupCreditReceived"],
  ["POST", topup + "/manual-credit", { dryRun: false, decision: "refund" }, "topupRefunded"],
  ["POST", topup + "/reverse", { dryRun: false }, "topupReverse"],
  ["POST", topup + "/payment-not-found", {}, "topupNotFound"],
  ["POST", topup + "/recover", { dryRun: true }, "topupRecoverCheck"],
  ["POST", topup + "/recover", { dryRun: false }, "topupRecover"],
  ["POST", topup + "/cancel", "", "topupCancel"],
  ["POST", finance + "/service-disputes/d/resolve", { refundAmountMinor: 1 }, "disputeRefund"],
  ["POST", finance + "/service-disputes/d/resolve", { refundAmountMinor: 0 }, "disputeClose"],
  ["POST", finance + "/service-disputes/d/resolve", { expectedVersion: 1, resolutionCode: "refund", refundAmountMinor: 5001, note: "Service failed" }, "disputeRefund"],
  ["POST", finance + "/service-disputes/d/resolve", { expectedVersion: 1, resolutionCode: "no_refund", refundAmountMinor: 0, note: "Service delivered" }, "disputeClose"],

  ["POST", channels, {}, "channelAdd"],
  ["PUT", channels + "/c", {}, "channelReplace"],
  ["PUT", channels + "/c/details", {}, "channelDetails"],
  ["POST", channels + "/c/verify", {}, "channelVerify"],
  ["PUT", channels + "/c/api-credentials", {}, "channelKeys"],
  ["PUT", channels + "/c/webhook-secret", { webhookMode: "signed" }, "channelWebhook"],
  ["PUT", channels + "/c/webhook-secret", { webhookMode: "signed", emergencyRevokePrevious: false }, "channelWebhook"],
  ["PUT", channels + "/c/webhook-secret", { webhookMode: "signed", emergencyRevokePrevious: true }, "channelKeysRevoke"],
  ["PUT", channels + "/c/webhook-secret", { webhookMode: "poll_only", emergencyRevokePrevious: true }, "channelPoll"],
  ["PUT", channels + "/c/archive", { archived: true }, "channelArchive"],
  ["PUT", channels + "/c/archive", { archived: false }, "channelRestore"],
  ["PUT", channels + "/c/enabled", { enabled: true }, "channelOn"],
  ["PUT", channels + "/c/enabled", { enabled: false }, "channelOff"],
  ["PUT", channels + "/c/settings", {}, "channelEdit"],
  ["POST", channels + "/rewrap", "", "channelRewrap"],

  ["PUT", perpay, { expectedVersion: 0 }, "perpayAdd"],
  ["PUT", perpay, { expectedVersion: 2 }, "perpayEdit"],
  ["PUT", perpay + "/rollout", { mode: "off" }, "channelOff"],
  ["PUT", perpay + "/rollout", { mode: "canary" }, "channelTest"],
  ["PUT", perpay + "/rollout", { mode: "live" }, "channelOn"],
  ["PUT", perpay + "/rollout", { mode: "pause" }, "perpayPause"],
  ["PUT", perpay + "/rollout", { mode: "resume" }, "perpayResume"],
  ["POST", perpayOrder, { action: "check", dryRun: false }, "perpayCheck"],
  ["POST", perpayOrder, { action: "credit", dryRun: false }, "topupCredit"],
  ["POST", perpayOrder, { action: "credit", dryRun: false, creditReceived: true }, "topupCreditReceived"],
  ["POST", perpayOrder, { action: "refund", dryRun: false }, "topupRefunded"],
  ["POST", perpayOrder, { action: "refund", dryRun: false, amountMinor: 100 }, "perpayRefundRecorded"],
  ["POST", perpayOrder, { action: "reverse", dryRun: false }, "topupReverse"],
  ["POST", perpayOrder, { action: "resolve", dryRun: true }, "perpayResolveCheck"],
  ["POST", perpayOrder, { action: "resolve", dryRun: false }, "perpayResolve"],

  ["POST", binance + "/accounts", {}, "binanceAdd"],
  ["PUT", binance + "/accounts/a", {}, "binanceEdit"],
  ["PUT", binance + "/accounts/a/credentials", {}, "binanceCredentials"],
  ["POST", binance + "/accounts/a/verify", {}, "binanceVerify"],
  ["PUT", binance + "/accounts/a/status", { status: "enabled" }, "binanceOn"],
  ["PUT", binance + "/accounts/a/status", { status: "disabled" }, "binanceOff"],
  ["POST", binance + "/accounts/a/archive", {}, "binanceArchive"],
  ["POST", binanceOrder, { action: "credit" }, "topupCredit"],
  ["POST", binanceOrder, { action: "credit_received" }, "topupCreditReceived"],
  ["POST", binanceOrder, { action: "refund" }, "topupRefunded"],
  ["POST", binanceOrder, { action: "dismiss" }, "binanceDismiss"],
  ["POST", binanceOrder, { action: "detach" }, "binanceDetach"],
  ["POST", binance + "/transfers/ignore", {}, "binanceIgnore"],

  ["PUT", token + "/settings", { enabled: true }, "tokenSettings"],
  ["PUT", token + "/settings", { enabled: false, verifications: [] }, "tokenSettings"],
  ["PUT", token + "/settings", { verifications: [{ shareId: "s" }] }, "tokenSettingsVerify"],
  ["PUT", token + "/settings/trials", { enabled: true }, "tokenTrialsOn"],
  ["PUT", token + "/settings/trials", { enabled: false }, "tokenTrialsOff"],
  ["POST", token + "/verifications/requests/r/decline", {}, "sourceDecline"],
  ["POST", token + "/verifications/revoke", {}, "sourceRevoke"],
  ["POST", actions, { action: "block", kind: "seller" }, "tokenBlockSeller"],
  ["POST", actions, { action: "block", kind: "buyer" }, "tokenBlockBuyer"],
  ["POST", actions, { action: "block", kind: "share" }, "tokenBlockShare"],
  ["POST", actions, { action: "unblock", kind: "seller" }, "tokenUnblockSeller"],
  ["POST", actions, { action: "unblock", kind: "buyer" }, "tokenUnblockBuyer"],
  ["POST", actions, { action: "unblock", kind: "share" }, "tokenUnblockShare"],
  ["POST", actions, { action: "disputed" }, "tokenDisputeHold"],
  ["POST", actions, { action: "risk_hold" }, "tokenHold"],
  ["POST", actions, { action: "pending", holdId: "h" }, "tokenRelease"],
  ["POST", actions, { action: "refunded" }, "tokenRefund"],
  ["POST", actions, { action: "dismiss_claim" }, "tokenDismiss"],
  ["POST", actions, { action: "resolve_exception" }, "tokenException"],
  ["POST", actions, { action: "mark_account", kind: "banned" }, "tokenAccountBanned"],
  ["POST", actions, { action: "mark_account", kind: "login_lost" }, "tokenAccountLoginLost"],
  ["POST", actions, { action: "mark_account", kind: "denied" }, "tokenAccountDenied"],
  ["POST", actions, { action: "dismiss_account_event" }, "tokenFalseAlarm"],
  ["POST", actions, { action: "restore_model" }, "tokenProbe"],
];

test("financial confirmation describes the original method, full path and body", () => {
  for (const [method, path, input, name] of cases) {
    const body = input === "" ? "" : JSON.stringify(input);
    const label = `${method} ${path} ${body}`;
    assert.equal(financialActionKey(method, path, body), "financialConfirm.do." + name, label);
    assert.equal(financialActionKey(method, path + "/extra", body), other, label);
    assert.equal(financialActionKey("GET", path, body), other, label);
  }
});

test("unrecognized routes, malformed bodies and unknown branches stay neutral", () => {
  for (const raw of ["{", "not JSON", "[]", "null", '"transfer"', "42"]) {
    assert.equal(financialActionKey("PUT", finance + "/pause", raw), other);
    assert.equal(financialActionKey("POST", wallet + "/transfers", raw), other);
  }
  const unknown: [string, string, object][] = [
    ["POST", "/future/transfers", { action: "transfer" }],
    ["POST", "/prefix" + wallet + "/transfers", {}],
    ["POST", finance + "/transfers/x/return/approve", {}],
    ["POST", wallet + "/transfers//return/approve", {}],
    ["POST", wallet + "/transfers/x/y/return/approve", {}],
    ["PUT", wallet + "/transfers", {}],
    ["POST", wallet + "/transfers/", {}],
    ["POST", wallet + "/security/confirm", {}],
    ["POST", userCards, { action: "issue" }],
    ["POST", userCards, { command: null }],
    ["POST", userCards, { command: { action: "order", operation: "cancel" } }],
    ["POST", adminCards, { command: { action: "resolve", decision: "new" } }],
    ["POST", adminCards, { command: { action: "order", operation: "deliver" } }],
    ["PUT", finance + "/pause", { action: "pauseRentals" }],
    ["PUT", finance + "/pause", { newOrdersPaused: "false" }],
    ["PUT", finance + "/pause", { newOrdersPaused: true, newTopupsPaused: 0 }],
    ["PUT", finance + "/mode", { mode: "new" }],
    ["PUT", finance + "/risk-policy/circuit", { open: 1 }],
    ["POST", finance + "/cases/recheck", { cursor: "page-2" }],
    ["POST", finance + "/service-disputes/d/resolve", {}],
    ["POST", finance + "/service-disputes/d/resolve", { refundAmountMinor: -1 }],
    ["POST", finance + "/service-disputes/d/resolve", { refundAmountMinor: "0" }],
    ["POST", topup + "/manual-credit", { decision: "new" }],
    ["POST", topup + "/manual-credit", { dryRun: true }],
    ["POST", topup + "/reverse", { dryRun: true }],
    ["PUT", channels + "/c/archive", {}],
    ["PUT", channels + "/c/webhook-secret", { webhookMode: "signed", emergencyRevokePrevious: "true" }],
    ["PUT", perpay + "/rollout", { mode: "new" }],
    ["POST", perpayOrder, { action: "credit", dryRun: true }],
    ["POST", perpayOrder, { action: "refund", dryRun: true }],
    ["POST", perpayOrder, { action: "reverse", dryRun: true }],
    ["POST", binanceOrder, { action: "ignore" }],
    ["POST", token + "/preview", {}],
    ["PUT", token + "/routing", {}],
    ["POST", actions, { action: "block", kind: "account" }],
    ["POST", actions, { action: "refund" }],
    ["POST", actions, { action: "__proto__" }],
    ["POST", actions, { action: "constructor" }],
    ["POST", actions, { action: ["refunded"] }],
  ];
  for (const [method, path, body] of unknown) {
    assert.equal(financialActionKey(method, path, JSON.stringify(body)), other, `${method} ${path}`);
  }
});

test("both catalogs match the wallet copy and reserve irreversible warnings for the same actions", () => {
  const keys = [...new Set([other, ...cases.map(([, , , name]) => "financialConfirm.do." + name)])].sort();
  const irreversible = [
    "transfer", "transferReturn", "voucherDeliver", "voucherRuleDeliver", "voucherRuleReturn",
    "voucherRuleFalsePayment", "voucherRuleCloseLate", "voucherRuleClearRestriction",
    "voucherRuleReversalConfirmed", "voucherRuleReversalDismissed", "topupCancel", "topupReverse",
    "disputeRefund", "disputeClose", "tokenRefund",
  ].map(name => "financialConfirm.do." + name).sort();
  for (const [catalog, walletCopy, warning] of [
    [en, walletMessagesEn, "can't be undone"], [zh, walletMessagesZh, "无法撤回"],
  ] as const) {
    const entries = (messages: Record<string, string>) =>
      Object.entries(messages).filter(([key]) => key.startsWith("financialConfirm.do."));
    const copy = entries(catalog);
    assert.deepEqual(copy.map(([key]) => key).sort(), keys);
    assert.deepEqual(Object.fromEntries(copy), Object.fromEntries(entries(walletCopy)));
    assert.deepEqual(copy.filter(([, text]) => text.includes(warning)).map(([key]) => key).sort(), irreversible);
  }
  assert.equal(en[other], "Confirm this action.");
  assert.equal(zh[other], "确认这次操作。");
});
