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
    if (path.includes("/me/")) personal.push([id, path]);
    const send = json => route.fulfill({ json });
    if (path === "/v1/ui/context") return send({ mode: "router" });
    if (path === "/v1/auth/accounts") return send({ revision: "1", accounts: [] });
    if (path === "/v1/auth/session/me") return send({ authenticated: !!id, isAdmin: false, user: id && { id, email: id + "@example.test" } });
    if (path === "/v1/dashboard") return send({
      generatedAt: new Date().toISOString(), clients: [], shares: id === "seller" ? [share, owned] : [share],
      stats: { clients: 0, activeShares: 1, totalActiveRequests: 0 }, map: { countries: [] },
      mapDisplay: { showFlows: false, showHeat: false, viewport: { visibleStartPx: 0 }, revision: "1" },
    });
    if (path === "/v1/market-guide") return send({ families: [], share: { open: true, offers: 1, from30: 1500 } });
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

  await page.goto(origin);
  await hide.waitFor();
  await shareCard.waitFor();
  await settle();
  assert.equal(await mine.count(), 0);
  assert.deepEqual(personal, []);
  await fits();

  await switchTo("buyer");
  await mine.waitFor();
  await show.waitFor();
  await shareCard.waitFor();
  await settle();
  assert.equal(await saved(guideKey), null);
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
  const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === subscriptions);
  await dialog.getByRole("button", { name: zh ? "测试连接" : "Test connection", exact: true }).click();
  await refreshed;
  await dialog.locator(".modal__close-trigger").click();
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
  for (const narrow of [320, 768]) {
    await page.setViewportSize({ width: narrow, height: 900 });
    await settle();
    await fits();
  }
  await page.setViewportSize({ width, height: 900 });
  await page.evaluate(k => localStorage.removeItem(k), guideKey);
  await switchTo("anna");
  await settle();
  assert.doesNotMatch(await page.locator("main").innerText(), /gemini-ultra|grok-spare/);
  await page.waitForFunction(() => localStorage.getItem("tokenswitch.home-mine") === null);
  await hide.waitFor();
  assert.equal(await mine.count(), 0);

  await switchTo("seller");
  await mine.getByText(zh ? "挂售中 1 个 · 1 个买家" : "1 listing · 1 buyer").waitFor();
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
  await drawer.locator(".drawer__close-trigger").first().click();
  await drawer.waitFor({ state: "detached" });
  await switchTo(null);
  await mine.waitFor({ state: "detached" });
  await hide.waitFor();
  assert.doesNotMatch(await page.locator("main").innerText(), /seller-share|gemini-ultra/);
  assert.deepEqual(errors, []);
  await page.close();
}

const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
try {
  for (const locale of ["zh-CN", "en"]) for (const width of [390, 1360]) await scenario(browser, locale, width);
} finally {
  await browser.close();
}
