import type { MessageKey } from "./i18n";

export type FinancialActionKey = Extract<MessageKey, `financialConfirm.do.${string}`>;
type Name = FinancialActionKey extends `financialConfirm.do.${infer N}` ? N : never;
type Body = Record<string, unknown>;
type Select = (body: Body) => Name | undefined;
type Rule = Name | Select;
type Rules = Record<string, Rule>;

function isObject(value: unknown): value is Body {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function select(rule: Rule, body: Body) {
  return typeof rule === "string" ? rule : rule(body);
}

function by(field: string, choices: Rules, omitted?: Name): Select {
  return body => {
    const value = body[field];
    if (value == null) return omitted;
    if (typeof value === "string" && Object.hasOwn(choices, value)) return select(choices[value], body);
  };
}

function voucher(choices: Rules): Select {
  const action = by("action", choices);
  return ({ command }) => isObject(command) ? action(command) : undefined;
}

function flag(value: unknown, yes: Name, no: Name) {
  return value === true ? yes : value === false ? no : undefined;
}

function numberChoice(value: unknown, positive: Name, zero?: Name) {
  if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) return value ? positive : zero;
}

function pause({ newOrdersPaused: orders, newTopupsPaused: topups }: Body) {
  if (orders == null) return flag(topups, "pauseTopups", "resumeTopups");
  if (topups == null) return flag(orders, "pauseRentals", "resumeRentals");
  if (typeof orders === "boolean" && typeof topups === "boolean") return "pauseSettings";
}

// These payment previews skip password confirmation. Other previews can still prompt.
function commit(rule: Rule): Select {
  return body => body.dryRun === undefined || body.dryRun === false ? select(rule, body) : undefined;
}

const credits = { credit: "topupCredit", credit_received: "topupCreditReceived", refund: "topupRefunded" } as const;

// Descriptions only. The server decides whether the request needs a password.
const actions: Rules = {
  "POST /v1/market-wallet/transfers": "transfer",
  "POST /v1/market-wallet/transfers/:id/return/approve": "transferReturn",
  "POST /v1/admin/market-finance/transfers/:id/return-request": "transferReturnRequest",
  "POST /v1/market-wallet/vouchers/actions": voucher({
    issue: b => b.listMultiplierBps == null ? "voucherIssue" : numberChoice(b.listMultiplierBps, "voucherIssueListed"),
    revealCodes: ({ handOff = false }) => flag(handOff, "voucherRevealHandoff", "voucherReveal"),
    reclaimCards: "voucherReclaim",
    resolveHandoff: b => flag(b.handedOff, "voucherHandedOff", "voucherKept"),
    order: by("operation", { deliver: "voucherDeliver" }),
  }),
  "POST /v1/admin/market-finance/vouchers/actions": voucher({
    policy: "voucherPolicy",
    freeze: b => flag(b.frozen, "voucherFreeze", "voucherUnfreeze"),
    resolve: by("decision", {
      deliver: "voucherRuleDeliver", return: "voucherRuleReturn", falsePayment: "voucherRuleFalsePayment",
      closeLate: "voucherRuleCloseLate", clearRestriction: "voucherRuleClearRestriction", uphold: "voucherRuleUphold",
      reversalConfirmed: "voucherRuleReversalConfirmed", reversalDismissed: "voucherRuleReversalDismissed",
    }),
    ask: by("target", { buyer: "voucherAskBuyer", seller: "voucherAskSeller", both: "voucherAskBoth" }),
    handler: b => flag(b.enabled, "handlerAdd", "handlerRemove"),
    suspend: b => flag(b.suspended, "suspend", "unsuspend"),
  }),

  "PUT /v1/admin/market-finance/pause": pause,
  "PUT /v1/admin/market-finance/mode": by("mode", { enabled: "topupsOpen", disabled: "topupsClose", shadow: "topupsOwner" }),
  "PUT /v1/admin/market-finance/wallet-policy": "walletPolicy",
  "PUT /v1/admin/market-finance/commission-policy": "commission",
  "PUT /v1/admin/market-finance/risk-policy": "riskLimits",
  "PUT /v1/admin/market-finance/risk-policy/circuit": b => flag(b.open, "circuitOpen", "circuitClose"),
  "POST /v1/admin/market-finance/cases/:id/resolve": "caseClose",
  "POST /v1/admin/market-finance/cases/recheck": b => b.cursor == null ? "caseRecheck" : undefined,
  "POST /v1/admin/market-finance/earning-holds": "holdPlace",
  "POST /v1/admin/market-finance/earning-holds/release": by("reasonKind", { manual: "holdRelease", legacy_unknown: "holdReleaseLegacy" }),
  "POST /v1/admin/market-finance/topups/:id/manual-credit": commit(by("decision", credits, "topupCredit")),
  "POST /v1/admin/market-finance/topups/:id/reverse": commit("topupReverse"),
  "POST /v1/admin/market-finance/topups/:id/payment-not-found": "topupNotFound",
  "POST /v1/admin/market-finance/topups/:id/recover": b => flag(b.dryRun, "topupRecoverCheck", "topupRecover"),
  "POST /v1/admin/market-finance/topups/:id/cancel": "topupCancel",
  "POST /v1/admin/market-finance/service-disputes/:id/resolve": b => numberChoice(b.refundAmountMinor, "disputeRefund", "disputeClose"),

  "POST /v1/admin/market-payment-channels": "channelAdd",
  "PUT /v1/admin/market-payment-channels/:id": "channelReplace",
  "PUT /v1/admin/market-payment-channels/:id/details": "channelDetails",
  "POST /v1/admin/market-payment-channels/:id/verify": "channelVerify",
  "PUT /v1/admin/market-payment-channels/:id/api-credentials": "channelKeys",
  "PUT /v1/admin/market-payment-channels/:id/webhook-secret": by("webhookMode", {
    signed: ({ emergencyRevokePrevious = false }) => flag(emergencyRevokePrevious, "channelKeysRevoke", "channelWebhook"),
    poll_only: "channelPoll",
  }),
  "PUT /v1/admin/market-payment-channels/:id/archive": b => flag(b.archived, "channelArchive", "channelRestore"),
  "PUT /v1/admin/market-payment-channels/:id/enabled": b => flag(b.enabled, "channelOn", "channelOff"),
  "PUT /v1/admin/market-payment-channels/:id/settings": "channelEdit",
  "POST /v1/admin/market-payment-channels/rewrap": "channelRewrap",

  "PUT /v1/admin/market-perpay": b => numberChoice(b.expectedVersion, "perpayEdit", "perpayAdd"),
  "PUT /v1/admin/market-perpay/rollout": by("mode", {
    off: "channelOff", canary: "channelTest", live: "channelOn", pause: "perpayPause", resume: "perpayResume",
  }),
  "POST /v1/admin/market-perpay/orders/:id": by("action", {
    check: "perpayCheck",
    credit: commit(({ creditReceived = false }) => flag(creditReceived, "topupCreditReceived", "topupCredit")),
    refund: commit(b => b.amountMinor == null ? "topupRefunded" : numberChoice(b.amountMinor, "perpayRefundRecorded")),
    reverse: commit("topupReverse"),
    resolve: b => flag(b.dryRun, "perpayResolveCheck", "perpayResolve"),
  }),

  "POST /v1/admin/binance-pay/accounts": "binanceAdd",
  "PUT /v1/admin/binance-pay/accounts/:id": "binanceEdit",
  "PUT /v1/admin/binance-pay/accounts/:id/credentials": "binanceCredentials",
  "POST /v1/admin/binance-pay/accounts/:id/verify": "binanceVerify",
  "PUT /v1/admin/binance-pay/accounts/:id/status": by("status", { enabled: "binanceOn", disabled: "binanceOff" }),
  "POST /v1/admin/binance-pay/accounts/:id/archive": "binanceArchive",
  "POST /v1/admin/binance-pay/orders/:id/resolve": by("action", { ...credits, dismiss: "binanceDismiss", detach: "binanceDetach" }),
  "POST /v1/admin/binance-pay/transfers/ignore": "binanceIgnore",

  "PUT /v1/admin/token-market/settings": ({ verifications = [] }) =>
    Array.isArray(verifications) ? (verifications.length ? "tokenSettingsVerify" : "tokenSettings") : undefined,
  "PUT /v1/admin/token-market/settings/trials": b => flag(b.enabled, "tokenTrialsOn", "tokenTrialsOff"),
  "POST /v1/admin/token-market/verifications/requests/:id/decline": "sourceDecline",
  "POST /v1/admin/token-market/verifications/revoke": "sourceRevoke",
  "POST /v1/admin/token-market/actions": by("action", {
    block: by("kind", { buyer: "tokenBlockBuyer", seller: "tokenBlockSeller", share: "tokenBlockShare" }),
    unblock: by("kind", { buyer: "tokenUnblockBuyer", seller: "tokenUnblockSeller", share: "tokenUnblockShare" }),
    disputed: "tokenDisputeHold", risk_hold: "tokenHold", pending: "tokenRelease", refunded: "tokenRefund",
    dismiss_claim: "tokenDismiss", resolve_exception: "tokenException",
    mark_account: by("kind", { banned: "tokenAccountBanned", login_lost: "tokenAccountLoginLost", denied: "tokenAccountDenied" }),
    dismiss_account_event: "tokenFalseAlarm", restore_model: "tokenProbe",
  }),
};

const routes = Object.entries(actions).map(([pattern, rule]) => ({ parts: pattern.split("/"), rule }));

export function financialActionKey(method: string, pathname: string, body: string | BufferSource): FinancialActionKey {
  const parts = `${method.toUpperCase()} ${pathname}`.split("/");
  const route = routes.find(r => r.parts.length === parts.length &&
    r.parts.every((part, i) => part === ":id" ? parts[i] !== "" : part === parts[i]));
  if (!route) return "financialConfirm.do.other";
  try {
    const text = typeof body === "string" ? body : new TextDecoder().decode(body);
    const data: unknown = text === "" ? {} : JSON.parse(text);
    if (isObject(data)) return `financialConfirm.do.${select(route.rule, data) ?? "other"}`;
  } catch {
    // A malformed body must never interrupt an existing password challenge.
  }
  return "financialConfirm.do.other";
}
