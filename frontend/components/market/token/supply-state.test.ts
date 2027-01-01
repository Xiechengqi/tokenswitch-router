import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { Supply, Words } from "./common";
import type { Schedule } from "./schedule";
import {
  availableText, busyHint, byAvailableRequests, byRequests, demandDetail, extraApiOffers, isListed, lead, listingHint,
  listingChanges, listingMessage, listingParallel, listingSelection, offerNote, offerText, recentOffers, renewalPrompt, rentedClientText, supplyGroups, supplyState, targetId,
} from "./supply-state";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const row = (reason: string, patch: Partial<Supply> = {}) =>
  ({ authorized: true, selected: true, reason, ...patch }) as Supply;

test("offline Token listings show the deadline and the reason for retirement", () => {
  const s = row("offline", { schedule: { restoreByMs: Date.UTC(2027, 0, 9) } as Schedule });
  assert.match(supplyState(zh, "offline", s).fix!, /2027.*前恢复就保留挂售/);
  assert.match(supplyState(en, "offline", s).fix!, /Reconnect before .*2027.*keep your listing/);
  s.schedule = { ended: { reason: "client_gone", atMs: 1 } } as Schedule;
  assert.match(supplyState(zh, "listing_ended", s).fix!, /连续 7 天.*已下架/);
  assert.match(supplyState(en, "listing_ended", s).fix!, /7 consecutive days.*removed/);
});

test("only a missing offer points to the site owner, using the seller’s own model or no example", () => {
  const s = row("market_waiting", { unlistedModels: { first: "claude-opus-5-6", count: 3 } });
  assert.equal(supplyState(zh, s.reason, s).fix, "Token 市场还没卖这份 Share 的模型（Claude Opus 5.6 等 3 个），需要站长上架。");
  assert.equal(supplyState(en, s.reason, s).fix,
    "The Token Market doesn’t offer this Share’s 3 models, including Claude Opus 5.6. The site owner needs to list them.");
  const pending = row(s.reason, { unlistedModels: { first: null, count: 0 }, model: "other", customModels: ["custom"] });
  assert.equal(supplyState(zh, s.reason, pending).fix, "Token 市场还没卖这份 Share 的模型，需要站长上架。");
  const one = row(s.reason, { unlistedModels: { first: "gpt-6.3-astra", count: 1 } });
  assert.equal(supplyState(zh, s.reason, one).fix, "Token 市场还没卖这份 Share 的模型（GPT-6.3 Astra），需要站长上架。");
  for (const reason of ["model_mismatch", "binding_missing", "no_selected_offer", "verification_required"]) {
    assert.deepEqual(supplyState(zh, reason, s), supplyState(zh, reason));
    assert.deepEqual(supplyState(en, reason, s), supplyState(en, reason));
  }
});

test("a listing shows either direction of the recorded list price even with the same discount", () => {
  const atMs = Date.UTC(2026, 11, 1, 14, 50);
  for (const [from, to] of [["$5 / $30", "$4 / $20"], ["$4 / $20", "$5 / $30"]]) {
    const officialChanges = { astra: { atMs, from: { base: from }, to: { base: to } } };
    const s = row("ready", { model: "astra", coefficientPpm: 100000, serverNowMs: atMs,
      schedule: { confirmed: true, officialChanges, scheduleRevision: 1, plan: { mode: "always" }, open: true, windows: [] } });
    assert.deepEqual(listingChanges(zh, s, 1000), [`astra · 官方价 12月1日 从 ${from} 变成 ${to}`]);
    assert.deepEqual(listingChanges(en, s, 1000), [`astra · List price changed from ${from} to ${to} on Dec 1`]);
    assert.ok(offerText(zh, s, 1000).includes(`从 ${from} 变成 ${to}`));
    for (const patch of [{ stopped: true }, { serverNowMs: atMs + 7 * 86400000 }, { schedule: undefined }]) {
      assert.deepEqual(listingChanges(en, { ...s, ...patch }, 1000), []);
    }
  }
});

test("only confirmed listings show a recent change for this source at the audited fee", () => {
  const atMs = Date.UTC(2026, 11, 28, 18, 2);
  const change = { supplier: "router_verified", model: "astra", fromPpm: 500000, toPpm: 100000, feeBps: 1000, atMs };
  const s = row("ready", {
    supplier: change.supplier, model: change.model, coefficientPpm: change.toPpm, serverNowMs: atMs + 1,
    schedule: { confirmed: true, offerChanges: [change] } as Schedule,
  });
  assert.equal(offerText(zh, s, 1000), "到手 0.9 折（12月28日前 4.5 折）");
  assert.equal(offerText(en, s, 1000), "9% of list (45% of list before Dec 28)");
  assert.equal(offerText(zh, s, 2000), "到手 0.8 折（12月28日前 4.5 折）");
  for (const patch of [
    { selected: false }, { stopped: true }, { supplier: "codex_oauth" }, { model: "opus" },
    { serverNowMs: atMs + 7 * 86400000 }, { schedule: { ...s.schedule!, confirmed: false } },
  ]) assert.equal(offerText(zh, { ...s, ...patch }, 1000), "到手 0.9 折");
  change.fromPpm = change.toPpm;
  assert.equal(offerText(zh, s, 1000), "到手 0.9 折");
  change.fromPpm = 50000;
  assert.equal(offerText(zh, s, 1000), "到手 0.9 折（12月28日前 0.45 折）");
  assert.deepEqual(listingChanges(en, s, 1000), ["astra · 9% of list (4.5% of list before Dec 28)"]);
  // A source-wide change stays on one line, however many models it has.
  const all = (models: string[], toPpm: number | null) => ({ ...s, schedule: { ...s.schedule!,
    offerChanges: models.map((model) => ({ ...change, model, toPpm })) } });
  assert.deepEqual(listingChanges(zh, all(["a", "b", "c", "d"], 100000), 1000),
    ["a、b 等 4 个模型 · 到手 0.9 折（12月28日前 0.45 折）"]);
  assert.deepEqual(listingChanges(en, all(["a", "b", "c", "d"], null), 1000),
    ["The site admin stopped sales of a, b and 2 more models"]);
  assert.deepEqual(listingChanges(zh, all(["a", "b"], null), 1000), ["站长已停售 a、b"]);
  const stop = { ...change, toPpm: null };
  s.schedule!.offerChanges = [stop];
  assert.deepEqual(listingChanges(zh, s, 1000), ["站长已停售 astra"]);
  assert.deepEqual(listingChanges(en, s, 1000), ["The site admin stopped sales of astra"]);
  assert.deepEqual(recentOffers({ ...s, serverNowMs: atMs + 7 * 86400000 }), []);
});

const offer = (model: string, requests7d?: number) => row("eligible", {
  model, requests7d, api: "chat", supplier: "openai", quote: model, coefficientPpm: 50000,
  available: true, eligible: true, selected: false,
});
const listed = (demand: Partial<NonNullable<Schedule["demand"]>> = {}, dailyListed = false) =>
  row("ready", { schedule: {
    scheduleRevision: 1, plan: null, open: true, windows: [], dailyListed,
    demand: { days: 7, requests: 120, mine: 3, lower: 0, same: 117, other: 0, topLower: null, ...demand },
  } });
const hint = (w: Words, s: Supply, others: Supply[] = []) =>
  listingHint(w, s, [s, ...others], supplyState(w, s.reason, s).fix, true);
const topLower = { supplier: "openai", coefficientPpm: 50000, requests: 100 };

test("listing settings add only new APIs for the same supplier and model", () => {
  const schedule = { confirmed: true, declined: [["chat", "other"]] } as Schedule;
  const chat = { ...offer("m", 10), schedule };
  const messages = { ...chat, api: "messages" as const };
  const sold = { ...chat, api: "responses" as const, selected: true, follow: true, reason: "ready" };
  const rows = [sold, messages, chat, { ...chat, supplier: "other" }, { ...chat, model: "different" }];
  const extra = extraApiOffers(rows);
  assert.deepEqual(extra, [messages, chat]);
  const initial = [targetId(sold)];
  const chosen = [...initial, ...extra.map(targetId)];
  const { choices, changed } = listingSelection(rows, initial, chosen, ["responses"]);
  assert.equal(changed, true);
  assert.deepEqual(choices.map((r) => [r.api, r.follow]), [["responses", true], ["messages", false], ["chat", false]]);
  assert.deepEqual(extraApiOffers([sold, { ...chat, selected: true }]), [], "already authorized");
  assert.deepEqual(extraApiOffers([sold]), [], "API not published");
  assert.deepEqual(extraApiOffers([sold, { ...chat, eligible: false }]), [], "unsupported by Share");
  assert.deepEqual(extraApiOffers([sold, { ...chat, quote: undefined }]), [], "no live quote");
  assert.deepEqual(extraApiOffers([sold, { ...chat, needsConsent: true }]), [], "reconfirmation first");
  assert.deepEqual(extraApiOffers([sold, { ...chat, schedule: { ...schedule, confirmed: false } }]), []);
  const declined = { ...chat, schedule: { ...schedule, declined: [["chat", "m"]] } as Schedule };
  assert.deepEqual(extraApiOffers([sold, messages, declined]), [messages]);
  assert.deepEqual(extraApiOffers([sold, { ...declined, follow: true }]), []);
  const quiet = listed({ requests: 0 });
  assert.deepEqual(hint(en, quiet, [declined]), hint(en, quiet));
});

test("a partial first day uses the selected APIs' week, without a zero-day share", () => {
  const s = { ...listed({ days: 0, requests: 0, mine: 0, same: 0 }), requests7d: 200 };
  const more = [row("ready", { requests7d: 27 }), offer("other", 900)];
  assert.equal(hint(zh, s, more)?.text, "刚挂出不到一天。最近 7 天市场上这些模型有 227 次请求。");
  assert.match(hint(en, s, more)!.text, /less than a day.*227 requests.*last 7 days/);
  assert.equal(demandDetail(zh, s), undefined);
  assert.equal(hint(zh, { ...s, requests7d: 0 })?.text, "最近 7 天没有买家用过你挂的模型和接口。");
  assert.equal(hint(en, row("ready")), undefined);
});

test("no buyers suggests only the busiest available offer left out", () => {
  const s = listed({ days: 2, requests: 0, mine: 0, same: 0 });
  const more = [
    offer("smaller", 100), offer("gpt-6.3-astra", 227),
    { ...offer("not-for-sale", 500), eligible: false }, { ...offer("already", 900), selected: true },
  ];
  assert.equal(hint(zh, s, more)?.text, "最近 2 天没有买家用过你挂的模型和接口。GPT-6.3 Astra（Chat Completions）有 227 次请求，可在挂售设置里加上。");
  assert.equal(hint(en, s, more)?.text, "No buyers used your listed models and APIs in the last 2 days. GPT-6.3 Astra (Chat Completions) had 227 requests. You can add it in listing settings.");
  assert.equal(hint(en, s, [offer("quiet", 0)])?.text, "No buyers used your listed models and APIs in the last 2 days.");
});

test("a tenant sees a business deadline only for a fixed rental and no daily sales link", () => {
  const rentedClient = { name: "host", endingAt: new Date(2027, 0, 5).getTime() / 1000 };
  assert.equal(rentedClientText(zh, rentedClient), "租用的 Client 到 01-05");
  assert.equal(rentedClientText(en, { name: "host", endingAt: null }), "Rented Client");
  const s = { ...listed({ lower: 100, same: 17, topLower }), rentedClient };
  assert.equal(hint(zh, s)?.link, undefined);
  assert.equal(supplyState(zh, "rental", s).label, "租用的 Client 暂不可用");
  assert.equal(supplyState(zh, "rental").label, "出租中");
});

test("lower prices use the buyer discount and link to daily sales only when needed", () => {
  const lower = { lower: 100, same: 17, topLower };
  const s = listed(lower);
  const text = "最近 7 天有 120 次请求，100 次由价格更低的「OpenAI」（0.5 折）接走。";
  assert.deepEqual(hint(zh, s), {
    text: text + "价格由站长统一定，想自己定价可去 ",
    link: { label: "Share 市场", href: "/share-market/?view=selling" }, after: "按天出租。",
  });
  assert.match(hint(en, s)!.text, /120 requests.*OpenAI handled 100.*95% off.*site owner/);
  assert.equal(hint(en, s)?.link?.label, "Share Market");
  assert.deepEqual(hint(zh, listed(lower, true)), { text });
  assert.equal(hint(en, listed(lower, true))?.link, undefined);
});

test("half of the other requests qualifies, exactly one fifth of all requests does not", () => {
  const split = (mine: number, lower: number) => listed({
    mine, lower, same: 120 - mine - lower, topLower: { ...topLower, requests: 30 },
  });
  assert.match(hint(zh, split(20, 50))!.text, /30 次由价格更低/);
  assert.match(hint(zh, split(20, 49))!.text, /同价来源轮流/);
  assert.match(hint(zh, split(23, 60))!.text, /价格更低/);
  assert.equal(hint(zh, split(24, 60)), undefined);
  assert.equal(hint(zh, split(24, 0)), undefined);
  assert.equal(hint(zh, listed({ same: 0, other: 117 })), undefined);
  assert.equal(hint(zh, listed())?.text, "最近 7 天有 120 次请求，你接了 3 次。同价来源轮流接单，离线时分不到单，进行中的对话会留在原来的账号。");
  assert.match(hint(en, listed())!.text, /3 of 120 requests.*same price take turns.*same account/);
  assert.deepEqual(demandDetail(zh, listed()), ["最近 7 天请求", "3 / 120 次"]);
  assert.deepEqual(demandDetail(en, listed({ days: 1 })), ["Requests in the last day", "3 / 120"]);
});

test("a fix takes precedence over busy advice, then demand is limited to selling states", () => {
  const s = listed();
  const small = { ...s, busyToday: 5, policy: { tokenPeriod: "day" as const, parallelLimit: 1 } };
  assert.equal(hint(zh, { ...small, reason: "offline" })?.text, supplyState(zh, "offline").fix);
  assert.equal(hint(en, small)?.text, busyHint(en, small));
  for (const reason of ["ready", "busy", "schedule_waiting"])
    assert.match(hint(zh, { ...s, reason })!.text, /同价来源/);
  for (const reason of ["syncing", "eligible", "paused", "cooldown"])
    assert.equal(hint(zh, { ...s, reason }), undefined);
});

test("listing and offer counts use available APIs and after-fee prices, omitting zero counts", () => {
  const a = [offer("a", 200), offer("b", 27), { ...offer("off", 500), available: false }];
  const b = [offer("c", 210)];
  const empty = [offer("none", 0), offer("unknown")];
  assert.deepEqual([empty, b, a].sort(byAvailableRequests), [a, b, empty]);
  assert.equal(availableText(zh, a), "最近 7 天市场上有 227 次请求");
  assert.equal(availableText(en, a), "227 requests across the market in the last 7 days");
  assert.equal(availableText(zh, empty), undefined);
  assert.equal(offerText(zh, a[0], 1000), "到手 0.45 折 · 200 次");
  assert.equal(offerText(en, offer("m", 1), 1000), "4.5% of list · 1 request");
  assert.equal(offerText(zh, empty[0], 1000), "到手 0.45 折");
  assert.equal(offerNote(zh, a), "价格是扣除服务费后的到手价，次数是最近 7 天全市场的请求数。");
  assert.match(offerNote(en, b), /after the service fee.*last 7 days/);
  assert.equal(offerNote(zh, empty), "各模型显示的是扣除服务费后的到手价。");
  assert.equal(offerNote(en, empty), "Each model shows what you receive after the service fee.");
});

test("sorting and reselecting offers leaves the quote payload and unchanged flag intact", () => {
  const rows = [offer("a", 0), offer("b", 227), offer("c", 3)];
  const initial = rows.map(targetId);
  const sorted = byRequests(rows);
  assert.deepEqual(sorted.map((r) => r.model), ["b", "c", "a"]);
  const original = listingSelection(rows, initial, initial, []);
  assert.deepEqual(listingSelection(rows, initial, sorted.map(targetId), []), original);
  assert.deepEqual(original.choices.map((r) => r.quote), ["a", "b", "c"]);
  assert.equal(original.changed, false);
  assert.equal(listingSelection(rows, initial, initial.slice(1), []).changed, true);
  assert.equal(listingSelection(rows, initial, initial, ["chat"]).changed, true);
});

test("only a new listing starts at three or the Share's lower limit", () => {
  for (const [limit, expected] of [[0, "3"], [1, "1"], [2, "2"], [8, "3"]] as const)
    assert.equal(listingParallel(row("eligible", { authorized: false, shareParallelLimit: limit })), expected);
  const existing = row("ready", { policy: { tokenPeriod: "day", parallelLimit: 1 } });
  assert.equal(listingParallel(existing), "1");
  assert.equal(listingParallel(row("ready", { policy: { tokenPeriod: "day" } })), "");
});

test("only small listings show today's market-wide missed requests", () => {
  const listing = (parallelLimit: number) =>
    row("ready", { busyToday: 4, policy: { tokenPeriod: "day", parallelLimit } });
  assert.match(busyHint(zh, listing(1))!, /市场.*4 次请求.*调高并发/);
  assert.match(busyHint(en, listing(2))!, /market missed 4 requests.*all sellers were busy/);
  assert.equal(busyHint(en, listing(3)), undefined);
  assert.equal(busyHint(en, { ...listing(1), busyToday: 0 }), undefined);
  assert.equal(busyHint(zh, { ...listing(2), authorized: false }), undefined);
});

test("review is no longer a listing state and usage rejection still explains the unpaid order", () => {
  assert.equal(supplyState(zh, "finance_review").tone, "idle");
  for (const w of [zh, en]) {
    assert.equal(supplyState(w, "finance_review").label, "finance_review");
    assert.equal(listingMessage(w, "finance_review"), undefined);
  }
  assert.match(supplyState(zh, "usage_rejected").fix!, /该单未向买家收费/);
  assert.match(supplyState(en, "usage_rejected").fix!, /not charged/);
  for (const w of [zh, en]) {
    for (const code of ["usage_rejected", "account_refused", "provider_unavailable", "health", "listing_ended"]) {
      assert.equal(supplyState(w, code).fix, listingMessage(w, code));
    }
  }
});

test("the scope is explicit only when supplied, including for older Routers", () => {
  const share = row("suspended", { blockScope: "share" });
  const seller = row("suspended", { blockScope: "seller" });
  assert.match(supplyState(zh, share.reason, share).fix!, /这个 Share/);
  assert.match(supplyState(en, seller.reason, seller).fix!, /all your Shares/);
  assert.doesNotMatch(supplyState(zh, "suspended").fix!, /站长|全部|联系/);
  assert.equal(supplyState(en, "future_reason").label, "future_reason");
  assert.equal(listingMessage(en, "unknown"), undefined);
  assert.match(supplyState(zh, "grant_limit", row("grant_limit", { policy: { tokenPeriod: "lifetime" } })).fix!, /累计/);
});

test("an unselected model cannot hide a stop, but one selected model can take orders", () => {
  const denied = row("model_denied");
  const other = row("eligible", { selected: false });
  assert.equal(lead([other, denied]).reason, "model_denied");
  assert.equal(lead([denied, row("ready")]).reason, "ready");
  assert.equal(lead([row("reconfirm", { selected: false, schedule: {
    scheduleRevision: 1, plan: null, open: false, windows: [], ended: { reason: "source_changed", atMs: 1 },
  } })]).reason, "listing_ended");
});

test("renewal text follows the server flag without changing the selling status", () => {
  const createdMs = Date.UTC(2026, 11, 29);
  const verification = { expiring: true, listed: true, expiresMs: Date.UTC(2027, 0, 24, 6, 30), models: ["astra", "sol"], explanation: "OK" };
  const s = row("ready", { verification, serverNowMs: createdMs, customModels: ["not-verified"] });
  assert.deepEqual(renewalPrompt(zh, s), { text: "来源核验 1月24日到期，到期停止接单", action: "申请续期", models: verification.models });
  assert.equal(renewalPrompt(en, s)?.text, "Source verification expires on Jan 24. Orders will stop then.");
  assert.equal(renewalPrompt(en, s)?.action, "Request renewal");
  assert.deepEqual(supplyState(zh, s.reason, s), { tone: "ok", label: "接单中" });
  s.review = { state: "open", createdMs };
  assert.equal(renewalPrompt(zh, s)?.text, "已于 12月29日 申请续期，结果会通知你");
  assert.match(renewalPrompt(en, s)!.text, /Renewal requested on Dec 29.*notify/);
  s.review = { state: "declined", createdMs, reason: "请补充说明。" };
  assert.equal(renewalPrompt(zh, s)?.text, "续期未通过：请补充说明。1月24日前照常接单");
  s.review.reason = "More details needed";
  assert.equal(renewalPrompt(en, s)?.text, "Renewal declined: More details needed. Orders continue until Jan 24.");
  for (const w of [zh, en]) {
    assert.equal(renewalPrompt(w, { ...s, verification: { ...verification, expiring: false } }), undefined);
    assert.equal(renewalPrompt(w, { ...s, verification: { ...verification, listed: false } }), undefined);
    assert.equal(renewalPrompt(w, { ...s, stopped: true }), undefined);
  }
});

test("custom-source review actions and states are written in both languages", () => {
  assert.match(listingMessage(zh, "verification_expired")!, /申请核验」提交给站长/);
  assert.match(listingMessage(en, "verification_expired")!, /Ask for review/);
  assert.match(listingMessage(zh, "verification_revoked")!, /申请核验」重新提交/);
  assert.match(listingMessage(en, "verification_revoked")!, /Ask for review/);
  const seller = readFileSync(new URL("./source-review.tsx", import.meta.url), "utf8");
  for (const text of [
    "申请核验", "Ask for review", "已于 ", "Asked on ",
    " 申请核验，结果会通知你", " for review. We’ll notify you of the result.", "撤回", "Withdraw", "未通过：", "Declined: ",
    "写明上游是谁、怎么证明模型是真的。不要填 API Key。",
    "Say who the upstream is and how the model can be checked. Never enter an API key.",
    "提交申请", "Submit request",
  ]) assert.ok(seller.includes(text), text);
  const owner = readFileSync(new URL("./custom-sources.tsx", import.meta.url), "utf8");
  for (const text of ["待核验", "Needs review", "核验", "Review", "不通过", "Decline", "不通过原因", "Reason"]) {
    assert.ok(owner.includes(text), text);
  }
});

test("only authorized, stopped, syncing and unconfirmed Shares count as listed", () => {
  const available = row("eligible", { authorized: false, available: true, selected: false });
  assert.equal(isListed([available]), false);
  for (const change of [{ authorized: true }, { stopped: true }, { reason: "syncing" }, { reason: "schedule_unconfirmed" }]) {
    assert.equal(isListed([available, { ...available, ...change }]), true);
  }
});

test("both seller views apply schedule problems before grouping models by Share", () => {
  const s = row("eligible", { shareId: "a", authorized: false, available: true, selected: false });
  const schedule = { plan: null, open: false, windows: [], scheduleRevision: 3, problem: "schedule_unconfirmed" };
  const feed = { scheduleVersion: 1, schedules: { a: schedule, b: schedule }, serverNowMs: 123,
    items: [s, { ...s, model: "second" }, { ...s, shareId: "b", syncState: "removed" }] };
  const groups = supplyGroups(feed);
  const mine = [...groups.values()].filter(isListed);
  assert.equal(mine.length, 1);
  assert.equal(mine[0].length, 2);
  const listing = lead(mine[0]);
  assert.equal(listing.reason, "schedule_unconfirmed");
  assert.equal(listing.serverNowMs, 123);
  assert.equal(listing.schedule, schedule);
  assert.ok(supplyState(en, listing.reason, listing).fix);
  assert.equal(s.reason, "eligible");
  assert.equal(isListed(supplyGroups({ ...feed, scheduleVersion: 0 }).get("a")!), false);
});

test("limits that end by themselves ask nothing of the seller", () => {
  assert.deepEqual(supplyState(zh, "quota", row("quota", { capacityReason: "upstream_limited" })), { tone: "warn", label: "上游限流" });
  assert.equal(supplyState(en, "health", row("health", { capacityReason: "limit_recheck" })).fix, undefined);
  assert.ok(supplyState(zh, "health", row("health")).fix);
  // A Share kept for its owner is no free Share.
  assert.match(supplyState(zh, "personal_only").fix!, /先只给自己用/);
  assert.equal(supplyState(zh, "quota", undefined, "upstream_limited").label, "上游限流");
});
