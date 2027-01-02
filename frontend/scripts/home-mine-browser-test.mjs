// Run against the static export. All HTTP requests stay inside the fixture.
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { emptyClientRentalsPage } from "./client-rental-fixtures.mjs";
import { installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";

const origin = "https://router.test";
const output = new URL("../out/", import.meta.url);
const guideKey = "tokenswitch.market-guide.collapsed";
const subscriptions = "/v1/share-daily/me/subscriptions";
const keys = "/v1/token-market/me/keys";
const spend = "/v1/token-market/me/spend";
const seats = "/v1/share-market/me/subscriptions";
const historyReads = [seats, keys, spend];
const model = "gpt-6.1-fixture";
const trial = { model, supplier: "openrouter" };
const dailyTrial = { offerId: "sdo_first", dailyUsd: 35, usdMicros: 1_000_000, count: 1 };
const dailyCatalog = {
  policy: { salesEnabled: true, minDailyUsd: 15, maxBuyers: 10, maxParallel: 10, trialUsdMicros: dailyTrial.usdMicros, trialHours: 24 },
  items: [{
    id: dailyTrial.offerId, shareName: "first-quota", appType: "codex", providerType: "codex_oauth", models: [model],
    trial: true, whole: false, own: false, steady: true, blockedReason: null, subscriptionId: null, fixedModel: null,
    totalDailyUsd: 105, minDailyUsd: 35, availableDailyUsd: 105, soldParts: [], maxBuyers: 10, maxParallel: 10,
    rateMilli: 40, uptimeMilli: 1000, uptimeDays: [], privateDays: 0, capacity: null, allowSevenDays: true,
  }],
};
const tokenCatalog = {
  enabled: true, open: true, minimumUnits: 864000, revision: 1, commissionBps: 1000, baseUrl: origin, email: "",
  models: ["codex_oauth", "openrouter"].map((supplier, i) => ({
    model, supplier, trialAvailable: i === 1, coefficientPpm: i ? 200000 : 100000, quote: "fixture", api: "responses",
    available: 1, busy: 0, requests: 0, successes: 0, sampleMinutes: 0, availableMinutes: 0, busyMinutes: 0,
    windows: Array(24).fill(null), price: { rates: { "standard/base": {
      input: "2000000", output: "10000000", cacheRead: "100000", cacheWrite5m: null, cacheWrite1h: null,
    } }, longContextThreshold: null, longContextInclusive: false },
  })),
};
const units = cents => String(cents * 86_400);
const now = Date.now();
const day = 86_400_000;
const buyer = {
  items: ["regular", "gemini-ultra", "whole", "grok-spare", "other", "another", "trial"].map((name, i) => ({
    id: "sub-" + i, shareId: "share-" + i, shareName: name, providerType: "codex_oauth", appType: "codex",
    subscriptionLevel: "ChatGPT Pro", models: ["example"], status: "active", kind: i === 6 ? "trial" : "paid",
    whole: i === 2, everUsed: i !== 1 && i !== 3, currentDailyUsd: 15, nextDailyUsd: 15, nextPeriodDays: 30,
    usedTodayPicos: i === 0 || i === 4 ? "13000000000000" : "0", resetsAtMs: now + day, trialEndsMs: i === 6 ? now + day : null,
    periodStartMs: now - 5 * day, periodEndMs: now + 25 * day, renewal: { amountUnits: units(3805), rateMilli: 50 },
    buyerEmail: "hidden-buyer@example.test",
  })),
  renewalSummary: { totalUnits: units(22830), availableUnits: units(5069), firstShortfallMs: now + 25 * day, shortfallUnits: units(17761) },
};
const offered = { id: "listing", shareId: "owned", shareName: "seller-share", status: "active", buyers: 1,
  orderWaiting: { count: 1 }, subscriptions: [{ kind: "paid", status: "active", buyerEmail: "hidden-buyer@example.test" }] };
const share = { shareId: "public", shareName: "public", subdomain: "public", ownerEmail: "other@example.test",
  isOnline: true, routeState: "active", appType: "codex", shareStatus: "active", support: { codex: true },
  freeAccess: true, canConnect: true, createdAt: new Date(now).toISOString(), expiresAt: "2099-01-01T00:00:00Z" };
const owned = { ...share, shareId: offered.shareId, subdomain: offered.shareName, shareName: offered.shareName,
  ownerEmail: "seller@example.test", canManage: true, isOnline: false, routeState: "offline" };

async function scenario(browser, locale, width) {
  const zh = locale === "zh-CN";
  const page = await browser.newPage({ locale, viewport: { width, height: 900 } });
  page.setDefaultTimeout(15000);
  const errors = [];
  const personal = [];
  let hold;
  const guideGate = Promise.withResolvers();
  let shop;
  let sellerShare = owned;
  let delayedPath;
  const late = Promise.withResolvers();
  let connectionGate;
  let trials = true;
  let tokenKey;
  const writes = [];
  let connected = false;
  let failRefresh = false;
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => { if (/hydration|did not match|hydrated/i.test(m.text())) errors.push(m.text()); });
  await page.addInitScript(locale => {
    localStorage.setItem("tokenswitch_router_locale_v1", locale);
    if (!localStorage.getItem("tokenswitch_router_auth_v2"))
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ authDeviceId: "test" }));
  }, locale);
  await installFinancialBrowserIdentity(page);
  await page.route("**/*", async route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== origin) return route.abort();
    const path = url.pathname;
    if (!path.startsWith("/v1/")) {
      const asset = new URL(path.slice(1) + (path.endsWith("/") ? "index.html" : ""), output);
      if (!asset.href.startsWith(output.href)) return route.abort();
      return route.fulfill({ path: fileURLToPath(asset) }).catch(() => route.abort());
    }
    const id = /^Bearer test-(\w+)$/.exec(request.headers().authorization ?? "")?.[1];
    if (path === delayedPath) await late.promise;
    if (path.includes("/me/")) personal.push([id, path]);
    if (request.method() !== "GET" && [keys, "/v1/share-daily/trials"].includes(path)) writes.push(path);
    const send = json => route.fulfill({ json });
    if (path === "/v1/ui/context") return send({ mode: "router" });
    if (path === "/v1/auth/accounts") return send({ revision: "1", accounts: [] });
    if (path === "/v1/auth/password/login") return send({
      accessToken: "test-new", expiresAt: "2099-01-01T00:00:00Z", user: { id: "new", email: "new@example.test" },
    });
    if (path === "/v1/auth/session/me") return send({ authenticated: !!id, isAdmin: false, user: id && { id, email: id + "@example.test" } });
    if (path === "/v1/dashboard") return send({
      generatedAt: new Date().toISOString(), clients: [], shares: shop?.shares ?? (id === "seller" ? [share, sellerShare] : [share]),
      stats: { clients: 0, activeShares: shop?.shares.length ?? 1, totalActiveRequests: 0 }, map: { countries: [] },
      mapDisplay: { showFlows: false, showHeat: false, viewport: { visibleStartPx: 0 }, revision: "1" },
    });
    if (path === "/v1/market-guide") {
      if (shop) {
        const current = shop;
        current.reads++;
        await current.gate.promise;
        return current.guide ? send(current.guide) : route.fulfill({ status: 503, json: {} });
      }
      await guideGate.promise;
      return send({ families: [], client: null,
        token: { open: true, models: 1, lowestPpm: 100000, trial: trials ? trial : null },
        share: { open: true, offers: 1, from30: 1500, trial: trials ? dailyTrial : null },
      });
    }
    if (path === "/v1/share-daily/catalog") return send(dailyCatalog);
    if (path === seats) return send(id === "anna"
      ? { subscriptions: [{ id: "old", status: "released" }], historyTotal: 1 }
      : { subscriptions: [], historyTotal: 0 });
    if (path === "/v1/share-market/me/listings") return send({ listings: [] });
    if (path === "/v1/share-daily/me/usual") return send({ dailyUsd: null, usedPicos: [] });
    if (path === "/v1/token-market/models") return send(tokenCatalog);
    if (path === keys) return send({ items: tokenKey ? [tokenKey] : [] });
    if (path === spend) return send({ level: "out", availableUnits: "0", perDayUnits: "0", hoursLeft: null,
      trial: { used: false, expiresMs: null, remainingUnits: "864000" } });
    if (path === subscriptions) {
      if (hold) await hold;
      if (id === "seller" || failRefresh) return route.fulfill({ status: 503, json: { code: "unavailable" } });
      if (id !== "buyer") return send({ items: [], renewalSummary: null });
      return send(connected ? { ...buyer, items: buyer.items.map(s => s.id === "sub-1" ? { ...s, everUsed: true } : s) } : buyer);
    }
    if (path === "/v1/share-daily/me/offers") return send({ items: [offered], summary: { buyers: 1 } });
    if (path === "/v1/share-daily/me/spare") return send(id === "seller"
      ? { accounts: 1, dailyUsd: 45, shareId: offered.shareId } : { accounts: 0, dailyUsd: 0, shareId: null });
    if (path === "/v1/client-market/me/rentals") {
      const list = emptyClientRentalsPage(url);
      if (id !== "seller") return send(list);
      return send({ ...list, total: 1, items: [{
        group: "current", id: "lease:one", installationId: "one", clientSubdomain: "one", providerEmail: null,
        countryCode: null, provenance: "order_snapshot", createdAt: list.serverNow, activatedAt: list.serverNow,
        status: "free", pricingModel: "free", cyclePriceMinor: null, endedAt: null, cleanupConfirmedAt: null,
        contractId: null, cleanupStatus: "not_required", attention: "none", terminationId: null, dailyRateMinor: null,
        offerRevision: 1, trialSecondsRemaining: null, renewalPolicy: null, periodEnd: null, expiresAt: null,
        freeDurationDays: null, contractStatus: null, money: null,
      }] });
    }
    if (path === "/v1/me/model-routing") return send({ routes: [], eligibleShares: [], revision: 1, agentLayers: [] });
    if (path === "/v1/me/share-keys") return send([]);
    if (path.endsWith("/calls")) return send({ nowMs: Date.now(), call: null });
    if (path.endsWith("/test-connection")) {
      if (connectionGate) {
        await connectionGate.promise;
        return send({ success: false });
      }
      connected = true;
      return send({ success: true, durationMs: 125 });
    }
    if (path === "/v1/me/share-favorites") return send({ shareIds: [] });
    if (path === "/v1/client-market/online/leases") return send({ leases: [] });
    if (path === "/v1/share-market/listings") return send({ listings: [] });
    if (path === "/v1/chat/rooms") return send({ rooms: [] });
    if (path.endsWith("/request-logs")) return send({ logs: [] });
    if (path.endsWith("/model-health-calendar")) return send({ days: [], startDate: "2026-12-01", endDate: "2026-12-31" });
    if (path.endsWith("/usage-by-email")) return send({ shareId: "owned", period: url.searchParams.get("period"), days: 1, totalTokens: 0, rows: [] });
    if (path === "/v1/announcement") return send({ enabled: false, revision: "1", contentEn: "", contentZhCn: "" });
    if (path === "/v1/federation/directory") return send({ version: 1, regions: [] });
    if (path === "/v1/notifications") return send({ items: [], nextCursor: null, unread: 0 });
    return send({ items: [] });
  });

  const mine = page.locator('section[aria-labelledby="home-mine-title"]');
  const guide = page.locator('section[aria-labelledby="market-guide-title"]');
  const show = guide.getByRole("button", { name: zh ? "展开" : "Show", exact: true });
  const hide = guide.getByRole("button", { name: zh ? "收起" : "Hide", exact: true });
  const shareCard = page.locator('[data-share-id="public"]').first();
  const buying = page.locator("[data-share-buying-hint]");
  const location = node => node.evaluate(el => el.getBoundingClientRect().top + scrollY);
  const settle = () => page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  const switchTo = id => page.evaluate(id => {
    const key = "tokenswitch_router_auth_v2";
    localStorage.setItem(key, JSON.stringify({ ...JSON.parse(localStorage.getItem(key)),
      email: id && id + "@example.test", accessToken: id && "test-" + id, loginEpoch: id, expiresAt: "2099-01-01T00:00:00Z" }));
    window.dispatchEvent(new Event("router-auth-changed"));
  }, id);
  const saved = key => page.evaluate(k => localStorage.getItem(k), key);
  const fits = async () => assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${locale} at ${page.viewportSize().width}px`);
  const onScreen = async node => {
    const box = await node.boundingBox();
    assert.ok(box && box.y >= 0 && box.y + box.height <= 900);
  };
  const loseFocus = async field => {
    await field.evaluate(el => { el.focus(); el.disabled = true; });
    await page.waitForFunction(() => document.activeElement === document.body);
  };
  const widths = async () => {
    for (const narrow of [320, 768, width]) {
      await page.setViewportSize({ width: narrow, height: 900 });
      await settle();
      await fits();
    }
  };
  const strip = page.locator('section[aria-labelledby="home-first-call"]');
  const tokenCard = guide.locator('a[href^="/token-market/"]').first();
  const dailyCard = guide.locator('a[href="/share-market/"]').first();
  const tokenBadge = tokenCard.getByText(zh ? "新用户免费试 $0.10" : "$0.10 free for new users");
  const dailyBadge = dailyCard.getByText(zh ? "可免费试 $1" : "$1 free trial");
  const shareAction = strip.getByRole("link", { name: zh ? "免费试 $1 每日额度" : "Try $1 of daily quota free" });
  const tokenAction = strip.getByRole("link", { name: zh ? "免费试 $0.10" : "Try $0.10 free" });
  const offer = trial.supplier + "/" + model;

  await page.goto(origin, { waitUntil: "domcontentloaded" });
  await hide.waitFor();
  await shareCard.waitFor();
  await settle();
  const cardHeights = () => guide.locator("#market-guide-region > div:first-child > a").evaluateAll(cards => cards.map(c => c.offsetHeight));
  const placeholder = await cardHeights();
  const shareCount = page.locator(zh ? '[title="已开启的 Share 数，包括不对外卖的。"]' : '[title="Shares that are turned on, including those not for sale."]');
  assert.equal(await shareCount.textContent(), zh ? "1 个 Share" : "1 Share");
  guideGate.resolve();
  await tokenBadge.waitFor();
  await dailyBadge.waitFor();
  await settle();
  assert.deepEqual(await cardHeights(), placeholder);
  for (const badge of [tokenBadge, dailyBadge]) await onScreen(badge);
  assert.equal(new URL(await tokenCard.getAttribute("href"), origin).searchParams.get("offer"), offer);
  assert.equal(await mine.count(), 0);
  assert.equal(await strip.count(), 0);
  assert.deepEqual(personal, []);
  await widths();

  // No overlay: the page still gets exactly one ordinary, unhandled Escape.
  await page.evaluate(() => {
    document.activeElement.blur();
    window.escapes = [];
    window.addEventListener("keydown", e => { if (e.key === "Escape") window.escapes.push(e.defaultPrevented); });
  });
  await page.keyboard.press("Escape");
  assert.deepEqual(await page.evaluate(() => window.escapes), [false]);
  await tokenCard.click();
  const modelDrawer = page.locator(".drawer__dialog").filter({ hasText: model });
  const selected = modelDrawer.getByRole("group", { name: zh ? "选择供应商" : "Choose a supplier" })
    .getByRole("button", { name: /OpenRouter/, pressed: true });
  const getKey = modelDrawer.getByRole("button", { name: zh ? "获取 API Key" : "Get an API key" });
  await selected.waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), offer);
  assert.deepEqual(personal, []);
  await getKey.click();
  const login = page.getByRole("dialog").filter({ has: page.locator('input[name="email"]') });
  await loseFocus(login.locator('input[name="email"]'));
  await page.evaluate(() => document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, isComposing: true })));
  await settle();
  assert.ok(await login.isVisible());
  await page.keyboard.press("Escape");
  await login.waitFor({ state: "detached" });
  await selected.waitFor();

  await getKey.click();
  await login.getByRole("button", { name: zh ? "密码登录" : "Password", exact: true }).click();
  await login.locator('input[name="email"]').fill("new@example.test");
  await login.locator('input[name="current-password"]').fill("fixture-password");
  await login.locator('button[type="submit"]').click();
  await login.waitFor({ state: "detached" });
  await selected.getByText(zh ? "可试用" : "Free trial", { exact: true }).waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), offer);

  // An unsaved prompt disables keyboard dismissal on the real model drawer.
  await modelDrawer.getByRole("button", { name: zh ? "体验" : "Try", exact: true }).click();
  const prompt = modelDrawer.locator("textarea");
  await prompt.fill("unsaved");
  await loseFocus(prompt);
  await page.keyboard.press("Escape");
  await settle();
  assert.equal(await prompt.inputValue(), "unsaved");
  await prompt.evaluate(el => { el.disabled = false; });
  await prompt.fill("");
  await page.keyboard.press("Escape");
  await modelDrawer.waitFor({ state: "detached" });

  personal.length = 0;
  await page.goto(origin);
  await shareAction.waitFor();
  await tokenAction.waitFor();
  await hide.waitFor();
  await settle();
  assert.equal(await strip.locator("h2").textContent(), zh ? "先免费调用一次" : "Make your first call for free");
  assert.match(await strip.innerText(), zh ? /不用充值/ : /No top-up needed/);
  assert.ok(await location(strip) < await location(guide));
  assert.equal(await strip.getByRole("link").first().innerText(), await shareAction.innerText());
  for (const el of [strip, shareAction, tokenAction]) await onScreen(el);
  await widths();
  const summaries = page.waitForResponse(r => new URL(r.url()).pathname === subscriptions);
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await summaries;
  await settle();
  assert.deepEqual(personal.map(([, path]) => path).filter(path => historyReads.includes(path)).sort(), historyReads);
  const previous = JSON.parse(await saved("tokenswitch.home-mine"));
  assert.ok(previous.firstCall && previous.height > 0);
  const reloadGate = Promise.withResolvers();
  hold = reloadGate.promise;
  await page.reload({ waitUntil: "domcontentloaded" });
  await tokenCard.waitFor();
  await shareCard.waitFor();
  await settle();
  const reserved = await location(guide);
  assert.equal(await strip.count(), 0);
  reloadGate.resolve();
  hold = undefined;
  await shareAction.waitFor();
  await settle();
  const movement = Math.abs(await location(guide) - reserved);
  assert.ok(movement <= 8, `${locale} at ${width}px moved ${movement}px on first call`);
  await shareAction.click();
  const checkout = page.getByRole("dialog").filter({ hasText: "first-quota" });
  await checkout.getByRole("button", { name: zh ? "开始试用" : "Start the trial" }).waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), dailyTrial.offerId);
  await page.keyboard.press("Escape");
  await checkout.waitFor({ state: "detached" });
  await page.goto(origin);
  await tokenAction.click();
  await selected.waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), offer);
  assert.deepEqual(writes, []);

  tokenKey = { id: "first", state: "active", lastUsedMs: null };
  await page.goto(origin);
  await strip.getByRole("link", { name: zh ? "查看接入方法" : "Show the setup" }).waitFor();
  tokenKey.lastUsedMs = Date.now();
  await page.reload();
  await page.waitForFunction(() => localStorage.getItem("tokenswitch.home-mine") === null);
  await hide.waitFor();
  assert.equal(await strip.count(), 0);
  assert.equal(await tokenBadge.count(), 0);
  assert.equal(await dailyBadge.count(), 0);
  tokenKey = undefined;
  await switchTo("dismiss");
  await shareAction.waitFor();
  await strip.getByRole("button", { name: zh ? "不再显示" : "Do not show again" }).click();
  await strip.waitFor({ state: "detached" });
  await page.reload();
  await tokenBadge.waitFor();
  assert.equal(await strip.count(), 0);
  await switchTo("fresh");
  await shareAction.waitFor();
  trials = false;
  await page.reload();
  await tokenCard.getByText(zh ? /1 个模型可用/ : /1 model available/).waitFor();
  await page.waitForFunction(() => localStorage.getItem("tokenswitch.home-mine") === null);
  assert.equal(await strip.count(), 0);
  assert.equal(await tokenCard.getAttribute("href"), "/token-market/?use=calls");
  assert.equal(await tokenBadge.count(), 0);
  assert.equal(await dailyBadge.count(), 0);
  trials = true;
  await page.reload();
  await shareAction.waitFor();

  await switchTo("buyer");
  await mine.waitFor();
  assert.equal(await buying.count(), 0);
  await show.waitFor();
  await shareCard.waitFor();
  await settle();
  assert.equal(await saved(guideKey), null);
  assert.equal(await strip.count(), 0);
  assert.ok(!personal.some(([id, path]) => id === "buyer" && historyReads.includes(path)));
  assert.match(await mine.locator("h2").innerText(), zh ? /我的订阅\s*7/ : /my subscriptions\s*7/i);
  assert.equal(await mine.locator("article").count(), 3);
  assert.doesNotMatch(await mine.innerText(), /hidden-buyer@/);
  const gap = mine.getByRole("status");
  assert.match(await gap.innerText(), zh ? /还差 \$177\.61/ : /need \$177\.61 more/);
  const topup = mine.getByRole("link", { name: zh ? "充值 $177.61" : "Top up $177.61" });
  assert.match(await topup.getAttribute("href"), /^\/account\/wallet\/\?/);
  const first = mine.locator("article").first();
  assert.match(await first.innerText(), /gemini-ultra/);
  assert.match(await first.innerText(), zh ? /还没有调用过/ : /No calls yet/);
  assert.equal(await first.getByRole("link").getAttribute("href"), "/share-market/?view=mine&daily=sub-1");
  const trigger = first.getByRole("button", { name: zh ? "接入工具" : "Connect a tool" });
  for (const el of [mine.locator("h2"), gap, topup, trigger]) await onScreen(el);
  assert.ok(await location(shareCard) <= (width === 390 ? 1140 : 1033));
  assert.ok(!personal.some(([, path]) => path.endsWith("/me/offers")));
  await fits();

  const opener = await trigger.elementHandle();
  await trigger.click();
  const dialog = page.getByRole("dialog").filter({ hasText: "gemini-ultra" });
  await dialog.waitFor();
  const testConnection = dialog.getByRole("button", { name: zh ? "测试连接" : "Test connection", exact: true });
  connectionGate = Promise.withResolvers();
  const testing = page.waitForRequest(request => request.url().endsWith("/test-connection"));
  await testConnection.click();
  await testing;
  const busy = dialog.getByRole("button", { name: zh ? "正在测试…" : "Testing…", exact: true });
  assert.ok(await busy.isDisabled());
  await page.waitForFunction(() => document.activeElement === document.body);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  await page.waitForFunction(el => document.activeElement === el, opener);
  const stopped = page.waitForResponse(response => response.url().endsWith("/test-connection"));
  connectionGate.resolve();
  await stopped;
  connectionGate = undefined;

  await trigger.click();
  const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === subscriptions);
  await testConnection.click();
  await refreshed;
  await dialog.getByText(zh ? /Share 可以用/ : /Share is ready/).waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  await page.waitForFunction(el => document.activeElement === el, opener);
  await page.keyboard.press("Tab");
  await mine.getByText("gemini-ultra", { exact: true }).waitFor({ state: "detached" });
  connected = false;
  assert.equal(new URL(page.url()).pathname, "/");

  const remembered = await saved("tokenswitch.home-mine");
  assert.equal(JSON.parse(remembered).login, "buyer");
  assert.doesNotMatch(remembered, /@|gemini/);
  let release;
  hold = new Promise(resolve => { release = resolve; });
  const started = page.waitForRequest(req => new URL(req.url()).pathname === subscriptions);
  await page.reload({ waitUntil: "domcontentloaded" });
  await started;
  await show.waitFor();
  await shareCard.waitFor();
  await settle();
  assert.equal(await mine.count(), 0);
  const before = await location(guide);
  release();
  hold = undefined;
  await mine.waitFor();
  await settle();
  const shift = Math.abs(await location(guide) - before);
  assert.ok(shift <= 8, `${locale} at ${width}px moved ${shift}px`);
  failRefresh = true;
  const failed = page.waitForResponse(r => new URL(r.url()).pathname === subscriptions && r.status() === 503);
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await failed;
  await settle();
  assert.equal(await mine.locator("article").count(), 3);
  assert.equal(await mine.getByRole("alert").count(), 0);
  failRefresh = false;
  await show.click();
  await hide.waitFor();
  await page.reload();
  await mine.waitFor();
  await hide.waitFor();
  assert.equal(await saved(guideKey), "0");
  await hide.click();
  await page.reload();
  await mine.waitFor();
  await show.waitFor();
  assert.equal(await saved(guideKey), "1");
  await widths();
  await page.evaluate(k => localStorage.removeItem(k), guideKey);
  await switchTo("anna");
  await settle();
  assert.doesNotMatch(await page.locator("main").innerText(), /gemini-ultra|grok-spare/);
  await page.waitForFunction(() => localStorage.getItem("tokenswitch.home-mine") === null);
  await hide.waitFor();
  assert.equal(await mine.count(), 0);
  assert.equal(await strip.count(), 0);

  await switchTo("seller");
  await mine.getByText(zh ? "挂售中 1 个 · 1 个买家" : "1 listing · 1 buyer").waitFor();
  assert.equal(await buying.count(), 0);
  const rental = mine.getByRole("link", { name: zh ? "租用中的 Client 1 台" : "Renting 1 Client" });
  assert.equal(await rental.getAttribute("href"), "/client-market/?view=catalog&scope=mine");
  const issue = mine.getByRole("link", { name: /seller-share/ });
  assert.equal(await issue.getAttribute("href"), "/share-market/?view=selling&focus=owned");
  await show.click();
  await hide.waitFor();
  const idle = page.getByText(zh ? /每天约闲着 \$45/ : /about \$45 of quota/);
  await idle.first().waitFor();
  assert.equal(await idle.count(), 1);
  assert.equal(personal.filter(([id, path]) => id === "seller" && path.endsWith("/me/spare")).length, 1);
  assert.doesNotMatch(await mine.innerText(), /hidden-buyer@/);
  await mine.getByRole("button", { name: /seller-share/ }).click();
  await page.waitForURL(u => u.searchParams.get("drawerId") === "owned");
  const drawer = page.getByRole("dialog");
  await drawer.waitFor();
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  await switchTo(null);
  await mine.waitFor({ state: "detached" });
  await hide.waitFor();
  assert.doesNotMatch(await page.locator("main").innerText(), /seller-share|gemini-ultra/);
  trials = false;
  await page.reload();
  await tokenCard.getByText(zh ? /1 个模型可用/ : /1 model available/).waitFor();
  assert.equal(await tokenCard.getAttribute("href"), "/token-market/?use=calls");
  assert.equal(await tokenBadge.count() + await dailyBadge.count(), 0);
  assert.ok(personal.every(([id]) => !!id));

  const shares = Array.from({ length: 15 }, (_, i) => {
    const name = ["a-sale", "b-listed", "c-private"][i] ?? "other-" + i;
    return { ...share, shareId: name, subdomain: name, shareName: name, canConnect: false, freeAccess: false,
      serviceReadiness: { ready: i !== 14, additionalBlockerCount: 0 },
      ...(i === 0 && { appRuntimes: { codex: { app: "codex", modelPolicy: { mode: "single", upstreamModel: "gpt-6.3-astra" } } } }) };
  });
  const card = name => page.locator(`[data-share-id="${name}"]`);
  const buy = zh ? "去购买" : "Buy";
  const buyLinks = page.locator("[data-share-id]").getByRole("link", { name: buy, exact: true });
  const sale = { shareId: "a-sale", offerId: "sdo_first", dailyUsd: 35, monthlyCents: 1500, trial: false, whole: false, more: true };
  const countCopy = zh ? "其中 1 份能买，排在前面。其余现在不能直接买。" : "1 of these can be bought and comes first. The rest can't be bought directly right now.";
  const none = zh ? "这些 Share 现在都不能直接买。" : "None of these Shares can be bought directly right now.";
  const tokenCopy = none + (zh ? "想马上用，可以去 Token 市场按用量付费。" : " To start now, pay as you go in the Token Market.");
  const openDetail = async name => {
    await card(name).locator("strong").first().click();
    await drawer.waitFor();
  };
  const closeDetail = async () => {
    await fits();
    await page.keyboard.press("Escape");
    await drawer.waitFor({ state: "detached" });
  };
  // Keep the independent price comparison collapsed while measuring the board.
  await page.evaluate(key => localStorage.setItem(key, "1"), guideKey);
  for (const size of width === 390 ? [390, 320] : [width]) {
    await page.setViewportSize({ width: size, height: 900 });
    for (const [kind, copy, link] of [
      ["sale", countCopy],
      ["token", tokenCopy, zh ? "去 Token 市场" : "Go to Token Market"],
      ["trial", tokenCopy, zh ? "免费试 $0.10" : "Try $0.10 free"],
      ["empty", none, zh ? "有货时通知我" : "Notify me when available"],
      ["failed", zh ? "没写价格的 Share，现在不能直接买。" : "Shares without a price can't be bought directly right now."],
    ]) {
      const available = kind === "sale";
      const tokens = kind === "token" || kind === "trial";
      shop = { shares, reads: 0, gate: Promise.withResolvers(), guide: kind === "failed" ? null : {
        families: [], client: null,
        share: { open: true, offers: 0, from30: null, apps: available ? ["codex"] : [],
          listed: ["b-listed"], items: available ? [sale] : [] },
        token: { open: true, models: tokens ? 2 : 0, lowestPpm: null, apps: tokens ? ["codex"] : [], trial: kind === "trial" ? trial : null },
      } };
      await page.reload({ waitUntil: "domcontentloaded" });
      await show.waitFor();
      await card("a-sale").waitFor();
      await settle();
      assert.equal(await buying.count(), 0);
      const before = await location(page.locator("[data-share-id]").first());
      shop.gate.resolve();
      await buying.waitFor();
      await settle();
      assert.equal(shop.reads, 1);
      assert.equal(await location(page.locator("[data-share-id]").first()), before, `${locale} ${size}px ${kind}`);
      assert.equal(await buying.textContent(), copy + (link ? " " + link : ""));
      assert.equal(await buyLinks.count(), available ? 1 : 0);
      const next = buying.getByRole("link");
      if (link) {
        const url = new URL(await next.getAttribute("href"), origin);
        assert.equal(url.pathname, tokens ? "/token-market/" : "/share-market/");
        if (kind === "trial") {
          assert.equal(url.searchParams.get("offer"), offer);
          assert.equal(url.searchParams.get("use"), "calls");
        } else assert.equal(url.search, "");
      } else assert.equal(await next.count(), 0);
      const main = await page.locator("main").innerText();
      assert.doesNotMatch(main, /个可用 Share|active shares/i);
      assert.match(main, zh ? /15 个 Share/ : /15 Shares/);
      assert.match(main, zh ? /14\/15 正常/ : /14\/15 working/);
      assert.match(main, zh ? /1 异常/ : /1 not working/);
      await fits();
      if (kind === "trial" && size === width) {
        await switchTo("fresh");
        await tokenAction.waitFor();
        assert.equal(await next.getAttribute("href"), await tokenAction.getAttribute("href"));
        await switchTo("anna");
        await strip.waitFor({ state: "detached" });
        await buying.getByRole("link", { name: zh ? "去 Token 市场" : "Go to Token Market" }).waitFor();
        assert.equal(await next.getAttribute("href"), "/token-market/");
        await switchTo(null);
        await buying.getByRole("link", { name: link }).waitFor();
      }
      if (!available) continue;
      const search = page.getByRole("textbox", { name: zh ? "搜索 Share、模型、供应商" : "Search share, model, provider" });
      await search.fill("c-private");
      await card("a-sale").waitFor({ state: "detached" });
      assert.equal(await buying.count(), 0);
      await search.fill("gpt 6.3 astra");
      await card("a-sale").waitFor();
      await card("c-private").waitFor({ state: "detached" });
      assert.equal(await buying.count(), 0);
      await fits();
      await search.fill("");
      await buying.waitFor();
      assert.equal(await buying.textContent(), copy);
      const buyHref = await buyLinks.getAttribute("href");
      await openDetail("a-sale");
      assert.equal(await drawer.getByRole("link", { name: buy, exact: true }).getAttribute("href"), buyHref);
      await closeDetail();
      await openDetail("b-listed");
      assert.ok((await drawer.innerText()).includes(zh ? "有挂售，但现在不能直接买。" : "Listed, but can't be bought directly right now."));
      assert.equal(await drawer.getByRole("link", { name: zh ? "去看看" : "View", exact: true }).getAttribute("href"), "/share-market/");
      await closeDetail();
      await openDetail("c-private");
      await drawer.getByText(zh ? "不对外卖，只有主人允许的人能用。" : "Not for sale. Only people its owner allows can use it.").waitFor();
      await closeDetail();
      const views = page.getByRole("group", { name: zh ? "视图" : "View", exact: true });
      await views.getByRole("button", { name: "Client" }).click();
      assert.equal(await buying.count(), 0);
      await views.getByRole("button", { name: "Share" }).click();
      await buying.waitFor();
      if (size === width) {
        await switchTo("fresh");
        const scopes = page.getByRole("group", { name: zh ? "资源范围" : "Resource scope" });
        await scopes.waitFor();
        assert.equal(await buying.textContent(), countCopy);
        assert.equal(await buyLinks.count(), 1);
        await scopes.getByRole("button", { name: zh ? /我的/ : /Mine/ }).click();
        await buying.waitFor({ state: "detached" });
        await scopes.getByRole("button", { name: zh ? /全部/ : /All/ }).click();
        await buying.waitFor();
        await switchTo(null);
        await scopes.waitFor({ state: "detached" });
      }
    }
  }
  shop = undefined;
  sellerShare = { ...owned, isOnline: true, routeState: "active", operationalSummary: { state: "degraded", additionalReasonCount: 0 } };
  await page.setViewportSize({ width, height: 900 });
  await switchTo("seller");
  await page.evaluate(key => {
    scrollTo(0, 0);
    localStorage.setItem(key, "1");
    localStorage.removeItem("tokenswitch.home-frame");
  }, guideKey);
  await page.goto(origin);
  await issue.waitFor();
  await settle();
  await page.waitForFunction(() => localStorage.getItem("tokenswitch.home-frame"));
  const frame = JSON.parse(await saved("tokenswitch.home-frame"));
  const baseline = await mine.boundingBox();
  assert.equal(frame[0], width);
  assert.equal(frame[4].length, 3);
  for (const [i, node] of [mine, guide, page.locator("#home-live-map")].entries())
    assert.ok(Math.abs(frame[4][i][1] - await location(node)) <= 2);
  assert.equal(JSON.parse(await saved("tokenswitch.home-mine")).height, baseline.height);

  await page.addInitScript(() => {
    window.__routerUiContext = { mode: "router" };
    const trace = window.sellerTrace = { heights: [], reserved: false, button: false, footer: false };
    const sample = () => {
      const mine = document.querySelector('section[aria-labelledby="home-mine-title"]');
      const slot = mine?.parentElement || document.querySelector('#main-content main > div[style*="min-height"]');
      if (slot) {
        trace.reserved ||= !mine;
        const height = slot.getBoundingClientRect().height;
        if (trace.heights.at(-1) !== height) trace.heights.push(height);
        trace.button ||= !!mine?.querySelector("button");
      }
      if (document.querySelector('main[aria-busy="true"] > [role="status"]'))
        trace.footer ||= document.querySelector("footer")?.getBoundingClientRect().top < innerHeight;
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  });
  delayedPath = width === 390 ? "/v1/dashboard" : "/v1/share-daily/me/offers";
  const waiting = page.waitForRequest(req => new URL(req.url()).pathname === delayedPath);
  const others = width === 390 ? [] : [subscriptions, "/v1/share-daily/me/spare", "/v1/client-market/me/rentals"]
    .map(path => page.waitForResponse(res => new URL(res.url()).pathname === path));
  await page.reload({ waitUntil: "domcontentloaded" });
  await Promise.all([waiting, ...others]);
  await page.waitForTimeout(500);
  assert.equal(await mine.count(), 0);
  if (width === 390) {
    const loading = page.locator('main[aria-busy="true"] > [role="status"]');
    assert.ok(await loading.isVisible());
    assert.equal(await loading.evaluate(node => node.previousElementSibling.offsetHeight), 44);
    assert.ok((await page.locator("footer").boundingBox()).y >= 900);
  }
  late.resolve();
  await issue.waitFor();
  await settle();
  const trace = await page.evaluate(() => window.sellerTrace);
  assert.ok(trace.reserved && !trace.button, JSON.stringify(trace));
  assert.ok(trace.heights.every(height => Math.abs(height - baseline.height) <= 1), JSON.stringify(trace.heights));
  assert.ok(Math.abs((await mine.boundingBox()).height - baseline.height) <= 1);
  if (width === 390) assert.ok(!trace.footer);
  assert.deepEqual(errors, []);
  await page.close();
}

const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
try {
  for (const locale of ["zh-CN", "en"]) for (const width of [390, 1360]) await scenario(browser, locale, width);
} finally {
  await browser.close();
}
