import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import { ApiError, parseJson } from "./api";
import { interpolate, messages, type AppLocale, type MessageKey, type MessageValues } from "./i18n-all";
import { moneyErrorText } from "./money-errors";
import { loginErrorText } from "./password-auth";

function translator(locale: AppLocale) {
  return (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
}
const zh = translator("zh-CN");
const en = translator("en");

// 正常点不出来。管理端专用的拒绝也不在买家、卖家文案范围内。
const excluded: Record<string, string> = {
  "Invalid transaction time": "时间由平台生成，页面不提交交易时间。",
  "Invalid voucher request": "页面按固定结构序列化卡密请求。",
  "Invalid voucher command": "只有服务器无法序列化已解析的命令才会返回此项。",
  "Invalid card list": "只有服务器无法序列化卡片编号列表才会返回此项。",
  "Invalid voucher denomination or quantity": "制卡页只允许固定面额和范围内的整数张数。",
  "Invalid order quantity": "下单控件把购买张数限制在单批允许的范围内。",
  "Invalid voucher query": "列表页用固定的筛选项和分页参数构造查询。",
  "Invalid history cursor": "历史列表只回传上页给出的游标。",
  "Unknown voucher view": "卡密页面使用固定的视图名称。",
  "A valid Idempotency-Key is required": "卡密写请求自动生成幂等键。",
  "valid Idempotency-Key required": "充值和转账提交时自动生成幂等键。",
  "Idempotency key belongs to different terms": "卡密操作按请求内容区分幂等键，页面不能指定旧键。",
  "Signed wallet request required": "卡密写入前统一由设备签名，页面不能跳过签名。",
  "Unknown voucher finding": "只有管理端核对异常记录时会读取这个类别。",
  "Finance owner or dispute-handler access required": "只检查站长和争议处理人的管理页权限。",
  "Finance owner required": "只有站长管理写入会校验此权限。",
  "Grant only to another existing administrator": "只有站长能授予争议处理权限。",
  "Invalid voucher policy": "仅站长能提交卡密政策。",
  "Dispute-handler grant required": "该权限只用于管理端处理争议。",
  "Choose another seller": "该操作只用于管理端调整卖家资格。",
  "An independent dispute handler is required": "只有处理人裁决争议时会检查是否为交易一方。",
  "There is no active restriction for this order": "只有处理人可以解除订单限制。",
  "Only a disputed order or an open late-payment case can be resolved": "仅处理人可以结案。",
  "The administrator must sign in first": "只在站长授权管理员时检查。",
  "Delegate disputes to an independent administrator": "只在站长委派处理人时检查。",
  "Dispute grant changed; reload": "只有站长可以修改处理权限。",
  "Seller changed; reload": "仅管理端修改卖家资格时校验版本。",
  "choose an amount or transfer all": "转账表单在指定金额和全部转出之间二选一。",
  "transfer session does not own the sender": "付款人由会话确定，页面不能另选付款人。",
  "a reason of 8–1000 characters is required": "新建退回申请的入口已下线。",
  "Transfer return requests were retired. Withdraw a transfer before it credits, or ask the recipient to send it back.": "只为旧版客户端保留了已下线的新建退回接口。",
  "invalid maintenance rate": "维护费率来自平台配置，买家不能填写。",
  "gateway cost overflow": "页面可提交的充值金额和渠道费率不足以造成计算溢出。",
  "currency must be USDT or USDC": "币安付款页只提供这两种币。",
};

const root = new URL("../../src/", import.meta.url);
function rust(path: string) {
  // Remove inline test modules only. A declaration like `#[cfg(test)] mod tests;`
  // near the top of market_vouchers.rs leaves all subsequent code intact.
  return readFileSync(new URL(path, root), "utf8")
    .replace(/#\[cfg\(test\)\]\s*(?:pub\(crate\)\s+)?mod\s+\w+\s*\{[\s\S]*?^\}/gm, "");
}

function functions(path: string, names: string) {
  const source = rust(path);
  return names.split(/\s+/).map(name => {
    const found = source.match(new RegExp(`^([ \\t]*)(?:pub(?:\\([^)]*\\))?\\s+)?(?:async\\s+)?fn\\s+${name}\\s*\\([\\s\\S]*?^\\1}`, "m"));
    assert.ok(found, `Missing ${path} function ${name}`);
    return found[0];
  }).join("\n");
}

function moneySources() {
  const sources: string[] = [];
  for (const name of ["market_vouchers", "market_wallet_transfers"]) {
    sources.push(rust(name + ".rs"));
    for (const file of readdirSync(new URL(name + "/", root), { recursive: true, encoding: "utf8" })) {
      if (file.endsWith(".rs") && !/(^|\/)tests(\/|\.rs$)/.test(file)) sources.push(rust(name + "/" + file));
    }
  }
  const payments = "market_payments/";
  sources.push(
    functions(payments + "mod.rs", [
      "require_session create_topup topup_channel_tx require_new_topups_open_tx ensure_pending_topup_capacity_tx",
      "read_topup save_created_order_tx get_topup recheck_buyer_topup queue_buyer_recheck_tx close_buyer_topup",
      "close_with_stop_tx stop_buyer_topup stop_buyer_topup_tx abandon_buyer_topup mark_buyer_abandoned_tx",
      "cancel_buyer_topup cancel_topup_snapshot_tx cancel_topup_for_actor finish_gateway_cancel_tx",
      "topup_gateway_snapshot get_topup_gateway_status get_payment_instructions",
    ].join(" ")),
    rust(payments + "quotes.rs"), rust(payments + "topup_bounds.rs"),
    functions(payments + "perpay/orders.rs", "prepare create refusal finish_create preflight load"),
    functions(payments + "perpay/mod.rs", "conflict unavailable new"),
    functions(payments + "binance_pay.rs", "reject_channel_tx availability idempotency_key create_order cashier_view_tx"),
    functions("market_security.rs", "confirmation_tx"),
    functions("market_risk.rs", "require_topup_admission_tx require_incoming_tx"),
    ...[rust(payments + "dujiaopay.rs"), rust("market_reconcile.rs")].flatMap(source =>
      source.match(/const (?:ERR_\w+|FINANCE_HOLD_CODE): &str = "[^"]+";/g) ?? []),
  );
  return sources.join("\n");
}

// Match across lines, including compact closures and calls inside match arms.
// Internal errors are sanitized before the response leaves the server.
function refusals(source: string) {
  const result = new Map<string, "message" | "code">();
  for (const match of source.matchAll(/\b(?:invalid|conflict|missing|AppError::(?:BadRequest|Unauthorized|Forbidden|NotFound|Gone|Conflict|UnprocessableEntity|TooManyRequests|ServiceUnavailable))\(\s*"([^"]+)"/g)) {
    result.set(match[1], "message");
  }
  for (const match of source.matchAll(/AppError::RateLimited\s*\{\s*message:\s*"([^"]+)"/g)) result.set(match[1], "message");
  for (const match of source.matchAll(/AppError::Conflict\(\s*if\b[^{]*\{\s*"([^"]+)"\s*\}\s*else\s*\{\s*"([^"]+)"/g)) {
    result.set(match[1], "message");
    result.set(match[2], "message");
  }
  for (const match of source.matchAll(/(?:\b(?:problem|limit|AppError::coded_\w+)\(\s*|\bcode:\s*|const (?:ERR_\w+|FINANCE_HOLD_CODE): &str = )"([^"]+)"/g)) {
    result.set(match[1], "code");
  }
  // Binance uses invalid(code, message). PerPay selects (code, message) in refusal.
  for (const match of source.matchAll(/"(PERPAY_[A-Z_]+|MARKET_BINANCE_PAY_[A-Z_]+)"/g)) result.set(match[1], "code");
  return result;
}

function checkTranslation(literal: string, kind: "message" | "code", catalog = messages) {
  // An unrecognized refusal at this synthetic status must hit the generic fallback.
  const cause = kind === "code" ? new ApiError(418, "unmapped", literal) : new ApiError(418, literal);
  for (const locale of ["zh-CN", "en"] as const) {
    const text = moneyErrorText(cause, (key, values) => {
      assert.notEqual(key, "moneyError.unknown", `Missing mapping for ${literal}`);
      const template = catalog[locale][key];
      assert.ok(template, `Missing ${locale} text for ${literal} (${key})`);
      return interpolate(template, values);
    });
    assert.match(text, locale === "zh-CN" ? /\p{Script=Han}/u : /[a-z]/i, literal);
    assert.doesNotMatch(text, /\{\w+\}/, literal);
  }
}

test("static money error coverage for vouchers, transfers and top-ups", () => {
  const found = refusals(moneySources());
  for (const key of ["Voucher record unavailable", "Order inventory needs reconciliation",
    "VOUCHER_REOPEN_STOCK", "VOUCHER_DECISION_TOO_EARLY", "VOUCHER_QUESTION_LIMIT",
    "WALLET_TRANSFER_QUOTE_EXPIRED", "MARKET_TOPUP_QUOTE_CHANGED",
    "MARKET_TOPUP_PENDING_LIMIT", "PERPAY_RATE_LIMIT", "MARKET_FINANCE_HOLD",
    "top-up changed; refresh before stopping payment", "top-up is already final"]) {
    assert.ok(found.has(key), `Did not scan ${key}`);
  }
  for (const [literal, kind] of found) {
    if (!Object.hasOwn(excluded, literal)) checkTranslation(literal, kind);
  }
  for (const [literal, reason] of Object.entries(excluded)) {
    assert.ok(reason.trim() && found.has(literal), `Stale exception for ${literal}`);
  }
});

test("static money error coverage fails on a missing translation or changed multiline refusal", () => {
  const catalog = { ...messages, "zh-CN": { ...messages["zh-CN"] } };
  Reflect.deleteProperty(catalog["zh-CN"], "walletVoucher.error.unavailable");
  assert.throws(() => checkTranslation("This listing is temporarily unavailable", "message", catalog), /Missing zh-CN/);
  const changed = refusals('conflict(\n    "A different listing refusal",\n)');
  assert.equal(changed.size, 1);
  for (const [value, kind] of changed) assert.throws(() => checkTranslation(value, kind), /Missing mapping/);
});

test("money errors prefer codes and keep the figures supplied with a refusal", () => {
  const byCode = (code: string, details = {}) => new ApiError(409, "Listing terms changed", code, details);
  assert.match(moneyErrorText(byCode("MARKET_FINANCE_HOLD"), zh), /核对.*余额不变/);
  assert.match(moneyErrorText(byCode("MARKET_FINANCE_HOLD"), en), /check the records/);
  assert.equal(moneyErrorText(byCode("MARKET_FINANCE_HOLD"), zh), "账目正在核对，这一步暂时不能做。余额不变，API 照常使用。");
  assert.equal(moneyErrorText(byCode("MARKET_FINANCE_HOLD"), en), "This step is paused while we check the records. Your balance is unchanged and API calls keep working.");
  const until = "2030-06-15T12:00:00Z";
  for (const t of [zh, en]) {
    assert.match(moneyErrorText(byCode("VOUCHER_REOPEN_STOCK", { missingCards: 3, faceMinor: 1000 }), t), /3.*\$10/);
    assert.match(moneyErrorText(byCode("VOUCHER_REVEAL_LIMIT", { remainingMinor: 512 }), t), /\$5\.12/);
    const pause = moneyErrorText(byCode("VOUCHER_BUYER_RESTRICTED", { reason: "unpaid", limit: 7, until }), t);
    assert.ok(pause.includes("7") && pause.includes(new Date(until).toLocaleString()));
    const wait = moneyErrorText(byCode("VOUCHER_DECISION_TOO_EARLY", { role: "buyer", dueAt: until }), t);
    assert.ok(wait.includes(new Date(until).toLocaleString()));
    assert.match(wait, t === zh ? /买家还没回应/ : /buyer hasn't replied/);
    assert.match(moneyErrorText(byCode("VOUCHER_QUESTION_LIMIT"), t), /10/);
    const bounds = byCode("MARKET_TOPUP_AMOUNT_OUT_OF_RANGE", { minCreditMinor: 100, maxCreditMinor: 2500 });
    assert.match(moneyErrorText(bounds, t), /\$1\.00.*\$25\.00/);
    assert.equal(moneyErrorText(byCode("UNKNOWN"), t), t("walletVoucher.error.listing"));
  }
});

test("known time limits and reconciliation explain the next step", () => {
  for (const message of ["Too many order notes in one hour", "Too many purchase attempts",
    "Too many incorrect voucher codes; try again in an hour"]) {
    const cause = new ApiError(429, message);
    assert.match(moneyErrorText(cause, zh), /一小时后/);
    assert.match(moneyErrorText(cause, en), /in an hour/);
  }
  for (const [message, limit] of [["top-up rate limit reached", "12"], ["top-up IP rate limit reached", "60"],
    ["transfer quote limit reached; try later", "30"]]) {
    const cause = new ApiError(429, message);
    for (const t of [zh, en]) assert.ok(moneyErrorText(cause, t).includes(limit));
  }
  for (const message of ["Order inventory needs reconciliation", "Card funding or custody needs reconciliation",
    "Voucher funding needs reconciliation", "Voucher redemption evidence mismatch"]) {
    const cause = new ApiError(409, message);
    assert.match(moneyErrorText(cause, zh), /平台正在核对.*卡密和余额不变/);
    assert.match(moneyErrorText(cause, en), /checking.*unchanged/i);
  }
});

test("fallback status messages keep the original in Chinese and use it directly in English", () => {
  for (const [status, expected] of [
    [401, "登录已失效，请重新登录。"],
    [403, "当前账号不能做这个操作。"],
    [404, "找不到这条记录，请刷新后核对。"],
    [409, "状态刚刚变了，请刷新后再看。"],
    [429, "操作太频繁，请稍后再试。"],
    [400, "提交的内容不对，请检查后再试。"],
    [422, "提交的内容不对，请检查后再试。"],
    [503, "服务暂时出错，请稍后再试。钱有没有动，以余额和订单为准。"],
    [410, "操作未完成，请刷新后核对余额和订单。"],
  ] as const) {
    const cause = new ApiError(status, "Future server message", "NEW_CODE");
    assert.equal(moneyErrorText(cause, zh), expected + "\nFuture server message");
    assert.equal(moneyErrorText(cause, en), "Future server message");
  }
  for (const t of [zh, en]) {
    assert.equal(moneyErrorText(new TypeError("Failed to fetch"), t), t("moneyError.service"));
    for (const privateText of ["password=hidden", "Bearer hidden", "token=hidden", "user@example.test", "192.0.2.1", "2001:db8::1"]) {
      assert.equal(moneyErrorText(new ApiError(409, privateText), t), t("moneyError.conflict"));
    }
  }
});

test("failures raised in the browser keep their own explanation", () => {
  const thrown = [...readFileSync(new URL("./market-vouchers.ts", import.meta.url), "utf8")
    .matchAll(/throw new Error\(\s*"([^"]+)"/g)].map(match => match[1]).filter(text => !text.startsWith("Invalid "));
  assert.ok(thrown.length >= 4);
  for (const t of [zh, en]) {
    for (const text of thrown) assert.notEqual(moneyErrorText(new Error(text), t), t("moneyError.service"), text);
    for (const code of ["password_session_changed", "financial_device_missing"]) {
      assert.notEqual(moneyErrorText(Object.assign(new Error("Sign in again."), { code }), t), t("moneyError.service"));
    }
  }
});

test("API errors retain the reference and retry advice without exposing other details", async () => {
  const failure = (status: number) => parseJson(Response.json({
    message: "Try again", errorId: "ref-123", details: { secret: "hidden" },
  }, { status, headers: { "Retry-After": "61" } })).catch((cause: unknown) => cause);
  const busy = await failure(429);
  assert.equal(moneyErrorText(busy, zh), "操作太频繁，请 2 分钟后再试。\nTry again");
  const short = new ApiError(429, "Slow down", undefined, { retryAfterSeconds: 5 });
  assert.match(moneyErrorText(short, zh), /5 秒后/);
  const hold = new ApiError(503, "Paused", "MARKET_FINANCE_HOLD", {}, "ref-123");
  assert.equal(moneyErrorText(hold, zh), zh("walletError.MARKET_FINANCE_HOLD"));
  const server = await failure(500);
  assert.ok(server instanceof ApiError);
  assert.equal(server.errorId, "ref-123");
  assert.equal(moneyErrorText(server, en), "Try again Error ID ref-123");
  assert.match(moneyErrorText(server, zh), /余额和订单为准。\nTry again 错误编号 ref-123$/);
});

test("only password sign-in offers the email code when the password budget is full", () => {
  for (const [retryAfterSeconds, minutes] of [[1, 1], [60, 1], [61, 2], [900, 15]]) {
    const cause = new ApiError(429, "Too many password attempts. Try again later or use an email code.",
      "PASSWORD_RATE_LIMITED", { retryAfterSeconds });
    assert.equal(moneyErrorText(cause, zh), `密码输错太多次，请 ${minutes} 分钟后再试。`);
    assert.equal(moneyErrorText(cause, en), `Too many incorrect passwords. Try again in ${minutes} minute${minutes === 1 ? "" : "s"}.`);
    for (const code of [cause.code, "password_rate_limited"]) {
      assert.match(loginErrorText({ code }, zh)!, /请稍后重试或使用验证码登录/);
      assert.match(loginErrorText({ code }, en)!, /email code/);
    }
  }
});
