import "./heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { WalletTransferPanel } from "@/components/dashboard/wallet-transfer-panel";
import { TokenReserveNote, tokenReserveText } from "@/components/wallet/token-reserve-note";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { ApiError } from "./api";
import { AuthError } from "./auth";
import { FinancialConfirmCancelled } from "./financial-confirm";
import { interpolate, messages, type MessageKey, type MessageValues } from "./i18n-all";
import { moneyErrorText } from "./money-errors";
import {
  checkWalletTransfer, classifyTransferConfirmation, confirmWalletTransfer,
  getTransferCapacity, parseTransferCapacity, pendingTransferQuote, type TransferCapacity,
} from "./wallet-policy-api";

const capacity: TransferCapacity = {
  transferableUnits: "77760000",
  committedUnits: "0",
  dailyRemainingUnits: "43200000000",
  enabled: true,
  verified: true,
  blockers: [],
};
const unavailable = {
  name: "Error",
  message: "Wallet transfer capacity unavailable; reload to retry.",
};

test("transfer and issue notes use exact units, pluralize and disappear when funds are released", () => {
  const tokenReserve = { runningOrders: 1, setAsideUnits: String(56n * 86_400n - 1n) };
  const parsed = parseTransferCapacity({ ...capacity, tokenReserve });
  assert.deepEqual(parsed.tokenReserve, tokenReserve);
  for (const locale of ["zh-CN", "en"] as const) {
    const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
    assert.equal(tokenReserveText(t, parsed.tokenReserve), locale === "zh-CN"
      ? "有 1 个请求正在运行，先留出 $0.55，结束后自动恢复。"
      : "1 request is running, so $0.55 is set aside until it finishes.");
    assert.equal(tokenReserveText(t, { ...tokenReserve, runningOrders: 3 }), locale === "zh-CN"
      ? "有 3 个请求正在运行，先留出 $0.55，结束后自动恢复。"
      : "3 requests are running, so $0.55 is set aside until they finish.");
    assert.equal(tokenReserveText(t, parseTransferCapacity(capacity).tokenReserve), "");
  }
  const render = (reserve?: typeof tokenReserve) => renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(TokenReserveNote, { reserve }),
  }));
  assert.match(render(tokenReserve), /1 request is running/);
  assert.equal(render(), "");
  for (const bad of [{ runningOrders: -1 }, { setAsideUnits: "1.00" }]) {
    assert.throws(() => parseTransferCapacity({ ...capacity, tokenReserve: { ...tokenReserve, ...bad } }), unavailable);
  }
});

test("transfer capacity accepts exact units, including zero and values above Number's safe range", () => {
  assert.deepEqual(parseTransferCapacity(capacity), capacity);
  for (const units of ["0", "1", "9007199254740993", "9223372036854775807"]) {
    const value = { ...capacity, transferableUnits: units, committedUnits: units, dailyRemainingUnits: units };
    assert.deepEqual(parseTransferCapacity(value), value);
  }
});

test("transfer capacity preserves every valid server blocker combination without opening transfers", () => {
  const blockers: TransferCapacity["blockers"] = ["disabled", "paused", "identity", "finance_hold"];
  for (let mask = 0; mask < 1 << blockers.length; mask++) {
    const selected = blockers.filter((_, index) => mask & (1 << index));
    const value = { ...capacity, enabled: selected.length === 0, verified: !selected.includes("identity"), blockers: selected };
    assert.deepEqual(parseTransferCapacity(value), value);
  }
});

test("transfer capacity rejects empty, non-object and incomplete responses", () => {
  for (const value of [undefined, null, false, true, 0, "", "untrusted response", [], [capacity], {}]) {
    assert.throws(() => parseTransferCapacity(value), unavailable);
  }
  for (const key of Object.keys(capacity)) {
    const value: Record<string, unknown> = { ...capacity };
    delete value[key];
    assert.throws(() => parseTransferCapacity(value), unavailable, `missing ${key}`);
  }
});

for (const field of ["transferableUnits", "committedUnits", "dailyRemainingUnits"] as const) {
  test(`transfer capacity rejects malformed ${field} without coercing it to money`, () => {
    for (const units of [
      undefined, null, true, false, 0, 1, Number.MAX_SAFE_INTEGER, [], {},
      "", " ", " 1", "1 ", "+1", "-1", "-0", "01", "1.0", "0.1", "1e3", "0x10", "NaN",
      "1\n", "9223372036854775808", "10000000000000000000", "9".repeat(10_000),
    ]) {
      assert.throws(() => parseTransferCapacity({ ...capacity, [field]: units }), unavailable);
    }
  });
}

test("transfer capacity requires boolean capability flags and known blocker arrays", () => {
  for (const field of ["enabled", "verified"] as const) {
    for (const flag of [undefined, null, 0, 1, "true", "false", [], {}]) {
      assert.throws(() => parseTransferCapacity({ ...capacity, [field]: flag }), unavailable);
    }
  }
  for (const blockers of [undefined, null, true, "paused", {}, [null], [1], ["unknown"], ["paused", "untrusted response"]]) {
    assert.throws(() => parseTransferCapacity({ ...capacity, enabled: false, blockers }), unavailable);
  }
});

test("transfer capacity rejects contradictory capabilities and amounts above the daily allowance", () => {
  for (const value of [
    { ...capacity, enabled: false },
    { ...capacity, verified: false },
    { ...capacity, blockers: ["paused"] },
    { ...capacity, enabled: false, blockers: ["identity"] },
    { ...capacity, enabled: false, verified: false, blockers: ["paused"] },
    { ...capacity, dailyRemainingUnits: "1" },
  ]) {
    assert.throws(() => parseTransferCapacity(value), unavailable);
  }
});

test("the transfer capacity API rejects invalid successful responses before exposing them and can retry", async (context) => {
  let body: unknown = {};
  let calls = 0;
  context.mock.method(globalThis, "fetch", async (url: RequestInfo | URL, options?: RequestInit) => {
    calls++;
    assert.equal(url, "/v1/market-wallet/transfer-capacity");
    assert.equal(options?.cache, "no-store");
    assert.equal(options?.body, undefined, "reading capacity must not perform a financial operation");
    return Response.json(body);
  });
  // The generic browser-test fallback that originally crashed the full wallet.
  await assert.rejects(getTransferCapacity(), unavailable);
  body = { ...capacity, committedUnits: undefined };
  await assert.rejects(getTransferCapacity(), unavailable);
  body = capacity;
  assert.deepEqual(await getTransferCapacity(), capacity);
  assert.equal(calls, 3);
});

test("the transfer capacity API rejects invalid JSON and retains structured HTTP failures", async (context) => {
  context.mock.method(globalThis, "fetch", async () => new Response("not json", { status: 200 }));
  await assert.rejects(getTransferCapacity(), unavailable);
  context.mock.method(globalThis, "fetch", async () => Response.json({
    message: "Transfers paused", code: "WALLET_TRANSFER_PAUSED",
  }, { status: 503 }));
  await assert.rejects(getTransferCapacity(), (cause: unknown) =>
    cause instanceof ApiError && cause.status === 503 && cause.code === "WALLET_TRANSFER_PAUSED");
});

const receipt = {
  id: "transfer", senderEmail: "sender@example.test", recipientEmail: "recipient@example.test",
  amountUnits: "172800000", journalId: "journal", createdAt: "2026-12-29T12:00:00Z",
  status: "completed", releaseAt: null,
};

test("confirmation classification separates incomplete successes and transport failures from refusals", () => {
  assert.deepEqual(classifyTransferConfirmation({ value: receipt }), { status: "sent", transfer: receipt });
  for (const error of [
    new TypeError("Failed to fetch"), new DOMException("Network offline", "NetworkError"),
    new DOMException("Timeout", "TimeoutError"), new ApiError(500, "error"), new ApiError(503, "down"),
    // The reply was dropped after the request may have reached the Router.
    new DOMException("Sign-in changed", "AbortError"), new AuthError("changed", "password_session_changed"),
    new Error("unexpected"),
  ]) assert.equal(classifyTransferConfirmation({ error }).status, "unknown");
  for (const value of [
    null, undefined, {}, { ...receipt, amountUnits: "bad" }, { ...receipt, createdAt: "" },
    ...["id", "amountUnits", "senderEmail", "recipientEmail", "journalId", "createdAt", "status"]
      .map((key) => ({ ...receipt, [key]: undefined })),
  ]) assert.equal(classifyTransferConfirmation({ value }).status, "unknown");
  for (const error of [
    ...[400, 401, 403, 404, 408, 409, 428, 429, 499].map((code) => new ApiError(code, "refused")),
    new FinancialConfirmCancelled(), new AuthError("no device", "financial_device_missing"),
  ]) assert.deepEqual(classifyTransferConfirmation({ error }), { status: "rejected", error });
});

test("after one lost confirmation the only automatic requests close that quote, then each manual check runs once", async (context) => {
  const requests: string[] = [];
  const delays: number[] = [];
  const answers = [null, { status: "sent" }, null, null, { status: "sent", transfer: receipt }, { status: "notSent" }];
  context.mock.method(globalThis, "setTimeout", (run: () => void, delay: number) => {
    delays.push(delay);
    queueMicrotask(run);
    return 0;
  });
  context.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    requests.push(init.method + " " + url);
    const next = answers.shift();
    if (!next) throw new TypeError("Failed to fetch");
    return Response.json(next);
  });
  const signal = new AbortController().signal;
  const close = "POST /v1/market-wallet/transfer-quotes/q/close";
  assert.equal((await confirmWalletTransfer("q", "ordered-once", signal)).status, "unknown");
  assert.equal(await checkWalletTransfer("q", signal, false), null);
  assert.deepEqual(requests, ["POST /v1/market-wallet/transfers", close, close, close]);
  assert.deepEqual(delays, [2_000, 5_000]);
  assert.deepEqual(await checkWalletTransfer("q", signal, true), { status: "sent", transfer: receipt });
  assert.deepEqual(await checkWalletTransfer("q", signal, true), { status: "notSent" });
  assert.deepEqual(requests.slice(4), [close, close]);
  assert.equal(delays.length, 2);
});

test("unmount cancels a pending lookup and drops a late answer", async (context) => {
  const controller = new AbortController();
  let calls = 0;
  context.mock.method(globalThis, "fetch", async () => {
    calls++;
    controller.abort();
    return Response.json({ status: "sent", transfer: receipt });
  });
  assert.equal(await checkWalletTransfer("q", controller.signal, false), null);
  assert.equal(await checkWalletTransfer("q", controller.signal, false), null);
  assert.equal(calls, 1);
});

test("refresh checks only the current actor’s quote ID and storage failures still allow confirmation", async (context) => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  const entries = new Map<string, string>();
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (k: string) => entries.get(k), setItem: (k: string, v: string) => entries.set(k, v),
    removeItem: (k: string) => entries.delete(k),
  } });
  try {
    pendingTransferQuote("alice", "quote-only");
    assert.equal(pendingTransferQuote("bob"), null);
    assert.deepEqual([...entries.values()], ["quote-only"]);
    assert.match([...entries.keys()][0], /alice/);
    const firstFrame = (actor: string) => renderToStaticMarkup(createElement(LocaleProvider, {
      children: createElement(WalletTransferPanel, {
        actor, inlineConfirmation: true, walletVersion: 1, onTransferred: async () => {},
      }),
    }));
    const restoredFrame = firstFrame("alice");
    assert.match(restoredFrame, /role="status"/);
    assert.match(restoredFrame, /Checking this transfer/);
    assert.doesNotMatch(restoredFrame, /<form|<button|<input/);
    assert.doesNotMatch(firstFrame("bob"), /Checking this transfer/);
    const calls: string[] = [];
    context.mock.method(globalThis, "fetch", async (url: string) => {
      calls.push(url);
      return Response.json(url.endsWith("/close") ? { status: "notSent" } : receipt);
    });
    const signal = new AbortController().signal;
    const restored = pendingTransferQuote("alice");
    assert.ok(restored);
    assert.deepEqual(await checkWalletTransfer(restored, signal, false), { status: "notSent" });
    assert.deepEqual(calls, ["/v1/market-wallet/transfer-quotes/quote-only/close"]);
    pendingTransferQuote("alice", null);
    assert.equal(entries.size, 0);
    Object.defineProperty(globalThis, "sessionStorage", { configurable: true, get() { throw new Error("blocked"); } });
    assert.equal(pendingTransferQuote("alice"), null);
    pendingTransferQuote("alice", "new");
    assert.equal((await confirmWalletTransfer("new", "once-only", signal)).status, "sent");
    pendingTransferQuote("alice", null);
  } finally {
    if (original) Object.defineProperty(globalThis, "sessionStorage", original);
    else Reflect.deleteProperty(globalThis, "sessionStorage");
  }
});

for (const locale of ["en", "zh-CN"] as const) {
  test(`transfer results, manual retry and duplicate warnings in ${locale}`, () => {
    const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
    const zh = locale === "zh-CN";
    const info = { email: receipt.recipientEmail, amount: "$20.00", time: "10:20", n: 2 };
    assert.equal(t("walletTransfer.success", info), zh
      ? "已将 $20.00 转出给 recipient@example.test。" : "Sent $20.00 to recipient@example.test.");
    assert.equal(t("walletTransfer.notSent"), zh
      ? "没有转出，余额没变。可以重新提交。" : "Nothing was sent. Your balance hasn’t changed. You can submit again.");
    assert.equal(t("walletTransfer.checking"), zh ? "正在核对这笔转账…" : "Checking this transfer…");
    assert.equal(moneyErrorText({ code: "WALLET_TRANSFER_UNRESOLVED" }, t), zh
      ? "还没查到结果，先不要重新转。" : "We still can’t confirm the result. Don’t send again yet.");
    assert.equal(t("walletTransfer.checkAgain"), zh ? "再查一次" : "Check again");
    assert.equal(t("walletTransfer.confirmAgain", info), zh ? "再转 $20.00" : "Send $20.00 again");
    assert.equal(t("walletTransfer.recentOne", info), zh
      ? "10:20 已经给他们转过 $20.00。" : "You already sent them $20.00 on 10:20.");
    assert.equal(t("walletTransfer.recentMany", info), zh
      ? "24 小时内已经给他们转过 2 笔 $20.00，最近一笔 10:20。"
      : "You sent them $20.00 2 times in the last 24 hours. The latest was 10:20.");
  });
}
