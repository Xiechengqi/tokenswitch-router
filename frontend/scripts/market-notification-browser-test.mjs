import { installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

// Exported UI + local API mocks only. No screenshots, real emails or writes.
const output = fileURLToPath(new URL("../out/", import.meta.url));
const server = createServer(async (request, response) => {
  try {
    const pathname = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
    const path = resolve(output, `.${pathname.endsWith("/") ? `${pathname}index.html` : pathname}`);
    if (!path.startsWith(`${resolve(output)}${sep}`)) return response.writeHead(403).end();
    const body = await readFile(path);
    const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".txt": "text/plain", ".svg": "image/svg+xml", ".ttf": "font/ttf", ".woff2": "font/woff2" };
    response.writeHead(200, { "Content-Type": types[extname(path)] || "application/octet-stream", "Cache-Control": "no-store" });
    response.end(body);
  } catch { response.writeHead(404).end(); }
});
await new Promise((ready, reject) => { server.once("error", reject); server.listen(0, "127.0.0.1", ready); });
const base = `http://127.0.0.1:${server.address().port}`;
const at = "2026-10-27T00:00:00Z";
const row = (id, providerStatus) => ({ id, eventId: `event-${id}`, recipientId: "buyer", channel: "email", purpose: "service_paused",
  submissionStatus: "sent", providerStatus, providerMessageId: `provider-${id}`, attempts: 1, createdAt: at,
  firstAttemptAt: at, acceptedAt: at, providerStatusAt: at, providerCheckedAt: at, suppressionReason: null,
  submissionError: null, providerError: null, objectId: `contract-${id}`, eventKind: "contract_suspended", targetMasked: "bu***@example.test" });
const result = (items, nextCursor = null) => ({ items, nextCursor, webhookConfigured: true,
  limits: { pauseCooldownSecs: 1800, pauseDailyLimit: 3, userHourlyLimit: 10, emailDailyLimit: 50, maxAgeSecs: 3600 },
  overview: { events: { sent: 410, suppressed: 1227 }, submissions: { sent: 410 }, provider: { delivered: 385, delayed: 19, failed: 6 },
    suppressions: { service_pause_cooldown: 20 }, pause: { eventCreatedAt: at, acceptedAt: at, pending: 0 },
    tracking: { lastPollAt: at, lastWebhookAt: at, pollErrorCode: null, pollBackoffUntil: null } } });

let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", headless: true, args: ["--no-sandbox"] });
  const page = await browser.newPage();
  page.setDefaultTimeout(10_000);
  const errors = [];
  const writes = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", "en");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ authDeviceId: "test", publicKey: "test", privateKey: "test",
      accessToken: "test-diagnostics", expiresAt: "2099-01-01T00:00:00Z" }));
  });
  let admin = true;
  let fail = false;
  const requests = [];
  const json = (route, body, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
  await page.route("**/v1/**", async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    if (route.request().method() !== "GET") { writes.push(path); return json(route, {}, 405); }
    if (path === "/v1/ui/context") return json(route, { mode: "router" });
    if (path === "/v1/auth/session/me") return json(route, { authenticated: true, isAdmin: admin,
      user: { id: "admin", email: "admin@example.test" }, password: { hasPassword: true, version: 1 } });
    if (path === "/v1/admin/market-notifications") {
      requests.push(url.search);
      assert.equal(route.request().headers().authorization, "Bearer test-diagnostics");
      if (!admin) return json(route, { message: "Forbidden" }, 403);
      if (fail) return json(route, { message: "Diagnostics unavailable" }, 503);
      if (url.searchParams.get("status") === "failed") return json(route, result([row("failed-filter", "failed")]));
      if (url.searchParams.get("cursor")) return json(route, result([row("second-page", "bounced")]));
      return json(route, result([row("first-page", "delayed"), row("delivered", "delivered")], "page-2"));
    }
    if (path === "/v1/federation/directory") return json(route, { version: 1, generatedAt: Date.now() / 1000, regions: [] });
    if (path === "/v1/market-wallet") return json(route, { assetCode: "USD", availableUnits: "0", postedUnits: "0", heldUnits: "0", mode: "shadow", version: 0 });
    if (path === "/v1/market/config") return json(route, { usdCnyRateMicros: 7_000_000, fxRateFresh: true });
    if (path === "/v1/announcement") return json(route, { enabled: false, revision: "1", contentEn: "", contentZhCn: "" });
    if (path.endsWith("/deliveries") || path.endsWith("/overview")) return json(route, { deliveries: [] });
    if (path.endsWith("/rooms")) return json(route, { rooms: [], totalUnread: 0 });
    if (path.endsWith("inbox-summary")) return json(route, { pendingRequests: 0 });
    if (path === "/v1/notifications") return json(route, { items: [], nextCursor: null, unread: 0, readThrough: null });
    return json(route, {});
  });
  await installFinancialBrowserIdentity(page);
  await page.goto(`${base}/operations/?section=deliveries`);
  const panel = page.getByText("Marketplace email delivery", { exact: true }).locator("xpath=ancestor::*[.//table][1]");
  await panel.getByText("contract-first-page", { exact: true }).waitFor();
  for (const [label, value] of [["Gateway accepted", "410"], ["Delivered", "385"], ["Delayed", "19"], ["Failed / rejected", "6"]]) {
    assert.equal(await panel.locator("dl > div").filter({ has: page.locator("dt", { hasText: label }) }).locator("dd").textContent(), value);
  }
  const firstRow = panel.getByRole("row").filter({ hasText: "contract-first-page" });
  assert.match(await firstRow.textContent(), /Gateway accepted/);
  assert.match(await firstRow.textContent(), /Delivery delayed/);
  assert.ok(!(await firstRow.textContent()).includes("Delivered to mail server"));
  assert.equal(await panel.getByRole("button", { name: "Previous", exact: true }).isDisabled(), true);
  await panel.getByRole("button", { name: "Next", exact: true }).click();
  await panel.getByText("contract-second-page", { exact: true }).waitFor();
  assert.ok(requests.some((query) => query.includes("cursor=page-2")));
  assert.equal(await panel.getByRole("button", { name: "Next", exact: true }).isDisabled(), true);
  await panel.getByRole("button", { name: "Previous", exact: true }).click();
  await panel.getByText("contract-first-page", { exact: true }).waitFor();
  console.log("PASS API acceptance vs final delivery, counts and cursor navigation");

  // The HeroUI Select is a button/listbox, not an HTML select.
  await panel.getByRole("button").filter({ hasText: "All statuses" }).click();
  await page.getByRole("option", { name: "Failed", exact: true }).click();
  await panel.getByText("contract-failed-filter", { exact: true }).waitFor();
  assert.ok(requests.at(-1).includes("status=failed"));
  assert.ok(!requests.at(-1).includes("cursor="), "status changes reset pagination");
  fail = true;
  await panel.getByRole("button", { name: "Reload", exact: true }).click();
  await panel.getByText("Diagnostics unavailable", { exact: true }).waitFor();
  fail = false;
  await panel.getByRole("button", { name: "Reload", exact: true }).click();
  await panel.getByText("Diagnostics unavailable", { exact: true }).waitFor({ state: "hidden" });
  await panel.getByText("contract-failed-filter", { exact: true }).waitFor();
  console.log("PASS server-side filtering, page reset and failed-read recovery");

  await page.getByRole("group", { name: "Site preferences", exact: true }).getByRole("button", { name: /Switch to 中文/ }).click();
  await page.getByText("市场邮件投递", { exact: true }).waitFor();
  await page.getByText("已配置签名回调", { exact: false }).waitFor();
  admin = false;
  const beforeNonAdmin = requests.length;
  await page.reload();
  await page.getByText("Admin access required", { exact: true }).waitFor();
  assert.equal(requests.length, beforeNonAdmin, "non-admins do not even load diagnostics");
  assert.equal(await page.getByText("Marketplace email delivery", { exact: true }).count(), 0);
  assert.deepEqual(writes, []);
  assert.deepEqual(errors, []);
  console.log("PASS bilingual copy, admin-only visibility and read-only interaction");

  // Owner configuration determines visibility, independently of a user's binding or choice.
  let notificationSettings;
  await page.route("**/v1/me/notifications", route => json(route, notificationSettings));
  for (const [telegram, bark, preferred] of [
    ["disabled", false, "telegram"],
    ["ready", false, "email"],
    ["disabled", true, "email"],
    ["reconciling", true, "bark"],
  ]) {
    const configured = telegram !== "disabled";
    notificationSettings = {
      email: "admin@example.test", deliveryChannel: preferred,
      telegramBotConfigured: configured, telegramBotStatus: telegram,
      telegramBotUsername: telegram === "ready" ? "TestBot" : undefined,
      channels: ["email", "telegram", "bark"].map(channel => ({
        channel, enabled: channel === preferred,
        available: channel === "email" || (channel === "telegram" ? telegram === "ready" : bark),
        state: channel === "email" || channel === preferred ? "ready" : "unbound",
      })),
    };
    await page.goto(base + "/account/notifications/?tab=channels");
    const group = page.getByRole("radiogroup", { name: "Delivery channel" });
    await group.waitFor();
    const expected = ["email", ...(configured ? ["telegram"] : []), ...(bark ? ["bark"] : [])];
    assert.deepEqual(await group.locator("input").evaluateAll(inputs => inputs.map(input => input.value)), expected);
    assert.equal(await group.locator("input:checked").inputValue(), expected.includes(preferred) ? preferred : "email");
    assert.equal(await page.locator("#notify-telegram").count(), Number(configured));
    assert.equal(await page.locator("#notify-bark").count(), Number(bark));
    assert.equal(await page.getByText(/alerts are temporarily delivered/).count(), Number(!expected.includes(preferred)));
  }
  assert.deepEqual(errors, []);
  console.log("PASS account delivery options and binding sections follow Router channel configuration");

  // The shared navbar is exercised separately from the operator delivery view.
  const inbox = await browser.newPage({ viewport: { width: 375, height: 900 } });
  inbox.setDefaultTimeout(10_000);
  // HeroUI's toast region drops a view transition when the next one starts early. Chrome reports that; nothing breaks.
  inbox.on("pageerror", error => { if (!error.message.startsWith("Transition was skipped")) errors.push(error.message); });
  await inbox.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", sessionStorage.getItem("noticeLocale") || "en");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ authDeviceId: "test", publicKey: "test", privateKey: "test",
      accessToken: "test-center", expiresAt: "2099-01-01T00:00:00Z" }));
  });
  const notice = (id, category, eventKind, payload = {}) => ({ id, category, eventKind, objectKind: "client",
    objectId: "client-one", payload, readAt: null, createdAt: at });
  let actor = "buyer", feedError = false, malformed = false, holdFeed = false, releaseFeed;
  const notices = [notice("market:wallet", "wallet", "topup_credited", { amountMinor: 100 }),
    notice("market:service", "service", "contract_suspended"),
    notice("client:offline", "client", "client_offline", { clientLabel: "<script>not-html</script>" })];
  const older = notice("client:older", "client", "client_recovered", { clientLabel: "older-client" });
  const system = notice("alert:owner", "system", "operator_alert_firing", { title: "FD pressure", titleZh: "FD 压力告警", summaryZh: "FD 用量已达进程上限的 75%。" });
  const centerWrites = [], feedRequests = [];
  await inbox.route("**/v1/**", async route => {
    const url = new URL(route.request().url()), path = url.pathname;
    if (path === "/v1/ui/context") return json(route, { mode: "router" });
    if (path === "/v1/auth/session/me") return json(route, { authenticated: !!actor, isAdmin: false,
      user: actor ? { id: actor, email: `${actor}@example.test` } : null, password: { hasPassword: true, version: 1 } });
    if (path === "/v1/market-todos") return json(route, { items: [], total: 0 });
    if (path === "/v1/notifications") {
      feedRequests.push(url.search);
      const rows = actor === "owner" ? [system] : [...notices, older];
      const body = { items: url.searchParams.has("cursor") ? [older] : rows.slice(0, actor === "owner" ? 1 : 3),
        nextCursor: actor !== "owner" && !url.searchParams.has("cursor") ? "older-page" : null,
        unread: rows.filter(n => !n.readAt).length, readThrough: "v1.mock-snapshot" };
      if (holdFeed) { holdFeed = false; await new Promise(ready => { releaseFeed = ready; }); }
      if (feedError) return json(route, { message: "secret raw upstream error" }, 503);
      if (malformed) return json(route, { ...body, items: [...body.items, null, { ...older, createdAt: "bad" }] });
      return json(route, body);
    }
    if (path.startsWith("/v1/notifications/") && path.endsWith("/read")) {
      assert.equal(route.request().method(), "POST");
      const id = decodeURIComponent(path.split("/")[3]);
      centerWrites.push({ id, body: route.request().postDataJSON() });
      const rows = actor === "owner" ? [system] : [...notices, older];
      for (const row of rows) if (id === "all" || row.id === id) row.readAt = at;
      return json(route, { unread: rows.filter(n => !n.readAt).length, readAt: at });
    }
    if (path === "/v1/federation/directory") return json(route, { version: 1, generatedAt: Date.now() / 1000, regions: [] });
    if (path === "/v1/market-wallet") return json(route, { assetCode: "USD", availableUnits: "0", postedUnits: "0", heldUnits: "0", version: 0 });
    if (path === "/v1/market/config") return json(route, { usdCnyRateMicros: 7_000_000, fxRateFresh: true });
    if (path === "/v1/announcement") return json(route, { enabled: false, revision: "1", contentEn: "", contentZhCn: "" });
    if (path.endsWith("/rooms")) return json(route, { rooms: [], totalUnread: 0 });
    if (path.endsWith("inbox-summary")) return json(route, { pendingRequests: 0 });
    return json(route, {});
  });
  {
    actor = "link-reader";
    const posts = [];
    let releaseRead;
    const heldRead = new Promise(resolve => { releaseRead = resolve; });
    const readRoute = "**/v1/notifications/*/read";
    await inbox.route(readRoute, async route => {
      const request = route.request();
      posts.push([request.method(), decodeURIComponent(new URL(request.url()).pathname), request.postDataJSON()]);
      await heldRead;
      return json(route, { unread: 3, readAt: at });
    });
    await inbox.goto(`${base}/settings/`);
    const counts = n => inbox.getByRole("button", { name: `Notifications, 0 to do, ${n} unread`, exact: true });
    const dot = counts(4).locator("span.bg-sky-600");
    const panel = inbox.getByRole("region", { name: "Notification center", exact: true });
    await dot.waitFor();
    await counts(4).click();
    await dot.waitFor({ state: "hidden" });
    await counts(4).waitFor();
    assert.equal(await panel.getByRole("button", { name: "Mark as read", exact: true }).count(), 3);
    assert.equal(await panel.getByRole("button", { name: "Mark all read" }).isEnabled(), true);
    await inbox.reload();
    await counts(4).waitFor();
    assert.equal(await dot.count(), 0);
    assert.deepEqual(posts, []);
    assert.deepEqual(centerWrites, []);
    console.log("PASS opening the bell clears only the dot and preserves unread counts across reload");

    await counts(4).click();
    await panel.getByRole("button", { name: "Reload", disabled: false }).waitFor();
    const details = panel.locator("li").filter({ hasText: "Wallet & trading" }).getByRole("link", { name: "View details" });
    await details.dispatchEvent("auxclick", { button: 2 });
    assert.equal(await counts(4).isVisible(), true);
    assert.deepEqual(posts, []);
    const response = inbox.waitForResponse(readRoute);
    // Both native navigations must finish while the single read receipt is still pending.
    for (const options of [{ modifiers: ["ControlOrMeta"] }, { button: "middle" }]) {
      const [tab] = await Promise.all([inbox.context().waitForEvent("page"), details.click(options)]);
      await tab.waitForURL(`${base}/account/wallet/`);
      await tab.close();
      await counts(3).waitFor();
    }
    releaseRead();
    await response;
    assert.deepEqual(posts, [["POST", "/v1/notifications/market:wallet/read", {}]]);
    assert.deepEqual(centerWrites, []);
    console.log("PASS opening notification links does not wait for or duplicate the single read request");
    await inbox.unroute(readRoute);
    actor = "buyer";
  }
  {
    // An all-past first page can be shorter than the scroll container.
    const past = (id, kind, payload) => ({ ...notice(id, "service", kind, payload), ended: true,
      objectKind: kind.startsWith("client") ? "client_lease" : "share_daily", objectId: id });
    const oldLease = past("lease", "client_lease_expiring", { leaseId: "lease", term: "trial", title: "Rental".repeat(60) });
    const oldQuota = past("sub", "share_daily_quota_used", { overflowLimitUsd: 0, title: "Quota" });
    const oldRenewal = past("renewal", "share_daily_renewal_short", { shortfallUnits: "10000000", title: "Renewal" });
    const feedRoute = "**/v1/notifications*";
    await inbox.route(feedRoute, route => {
      const more = new URL(route.request().url()).searchParams.has("cursor");
      return json(route, { items: more ? [oldRenewal] : [oldLease, oldQuota], unread: 0,
        readThrough: "v1.past", nextCursor: more ? null : "tail" });
    });
    await inbox.goto(`${base}/settings/`);
    const trigger = inbox.getByRole("button", { name: "Notifications, 0 to do, 0 unread", exact: true });
    await trigger.click();
    const panel = inbox.getByRole("region", { name: "Notification center" });
    await panel.getByRole("button", { name: "Reload", disabled: false }).waitFor();
    const fold = panel.getByRole("button", { name: "Show 2 past notifications" });
    await fold.waitFor();
    assert.equal(await trigger.locator("span.bg-sky-600").count(), 0);
    assert.equal(await panel.getByRole("button", { name: "Mark all read" }).isDisabled(), true);
    assert.equal(await panel.getByRole("link", { name: "View details" }).count(), 0);
    assert.equal(await fold.getAttribute("aria-expanded"), "false");
    await fold.press("Enter");
    const hide = panel.getByRole("button", { name: "Hide", exact: true });
    await hide.waitFor();
    assert.equal(await hide.evaluate(el => el === document.activeElement), true);
    assert.equal(await hide.getAttribute("aria-expanded"), "true");
    await inbox.keyboard.press("Tab");
    assert.equal(await panel.getByRole("link", { name: "View details" }).first().evaluate(el => el === document.activeElement), true);
    await panel.getByRole("link", { name: "View details" }).first().evaluate(link => {
      link.addEventListener("click", e => e.preventDefault(), { once: true });
      link.click();
    });
    await panel.getByRole("button", { name: "Load more", exact: true }).click();
    await panel.getByText("3 past", { exact: true }).waitFor();
    assert.equal(await hide.count(), 1);
    assert.equal(await panel.getByRole("button", { name: "Mark as read", exact: true }).count(), 0);
    const links = await panel.locator("li a").evaluateAll(nodes => nodes.map(n => [n.textContent, n.getAttribute("href")]));
    assert.equal(links.length, 3);
    for (const [label, href] of links) {
      assert.equal(label, "View details");
      assert.doesNotMatch(href, /[?&](adjust|amount|leaseAction|claim)=/);
    }
    for (const width of [360, 390, 1360]) {
      await inbox.setViewportSize({ width, height: 900 });
      assert.equal(await panel.evaluate(el => el.scrollWidth <= el.clientWidth && el.firstElementChild.scrollWidth <= el.firstElementChild.clientWidth), true);
    }
    await hide.press("Space");
    await panel.getByRole("button", { name: "Show 3 past notifications" }).waitFor();
    assert.equal(await panel.getByRole("link", { name: "View details" }).count(), 0);
    assert.equal(await panel.getByRole("button", { name: "Show 3 past notifications" }).evaluate(el => el === document.activeElement), true);
    assert.deepEqual(centerWrites, []);
    await inbox.unroute(feedRoute);
    await inbox.setViewportSize({ width: 375, height: 900 });

    const oneUnread = inbox.getByRole("button", { name: "Notifications, 0 to do, 1 unread", exact: true });
    for (const failSecondPage of [false, true]) {
      const cursors = [];
      await inbox.route(feedRoute, route => {
        const cursor = new URL(route.request().url()).searchParams.get("cursor");
        if (!cursor) return json(route, { items: [oldLease, oldQuota], unread: 1, readThrough: "v1.past", nextCursor: "tail" });
        cursors.push(cursor);
        if (failSecondPage) return json(route, { message: "Page failed" }, 500);
        return json(route, { items: [older], unread: 1, readThrough: "v1.past", nextCursor: null });
      });
      await inbox.goto(`${base}/settings/`);
      await oneUnread.waitFor();
      assert.deepEqual(cursors, [], "a closed bell must not fetch the next page");
      await oneUnread.click();
      await fold.waitFor();
      if (failSecondPage) {
        await panel.getByRole("alert").filter({ hasText: "Notifications are temporarily unavailable" }).waitFor();
        await inbox.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
        assert.equal(await panel.getByRole("button", { name: "Load more", exact: true }).isEnabled(), true);
      } else {
        await panel.getByText("older-client", { exact: true }).waitFor();
        assert.equal(await panel.getByRole("button", { name: "Mark as read", exact: true }).count(), 1);
      }
      assert.deepEqual(cursors, ["tail"]);
      await inbox.unroute(feedRoute);
    }
    console.log("PASS the open bell finds unread notifications past a collapsed page and stops on a failed request");
  }
  await inbox.goto(`${base}/settings/`);
  const bell = () => inbox.getByRole("button", { name: /^Notifications, \d+ to do, \d+ unread$/ });
  await bell().click();
  const center = inbox.getByRole("region", { name: "Notification center", exact: true });
  await center.getByText(/^Client is offline/).waitFor();
  await center.getByText("Wallet & trading", { exact: true }).waitFor();
  await center.getByText("Rental services", { exact: true }).waitFor();
  await center.getByText("<script>not-html</script>", { exact: true }).waitFor();
  assert.equal(await center.locator("script").count(), 0);
  assert.equal(await center.getByText("Owner alerts", { exact: true }).count(), 0);
  for (const width of [320, 375, 768, 1440]) {
    await inbox.setViewportSize({ width, height: 900 });
    await inbox.waitForFunction(() => {
      const el = document.querySelector('[role="region"][aria-label="Notification center"]');
      const rect = el.getBoundingClientRect();
      return rect.left >= 15 && rect.right <= innerWidth - 15;
    });
  }
  // The panel scrolls as a whole; the list is inside it.
  const list = center.locator("ul").locator("..");
  await list.evaluate((node) => { node.scrollTop = node.scrollHeight; node.dispatchEvent(new Event("scroll")); });
  await center.getByText("older-client", { exact: true }).waitFor();
  assert.ok(feedRequests.includes("?cursor=older-page"));
  const oldCount = await center.locator("li").count();
  await center.locator("li").filter({ hasText: "Client is offline" }).getByRole("button", { name: "Mark as read", exact: true }).click();
  await center.locator("li").filter({ hasText: "Client is offline" }).getByRole("button", { name: "Mark as read", exact: true }).waitFor({ state: "hidden" });
  assert.equal(await center.locator("li").count(), oldCount);
  await center.getByRole("button", { name: "Mark all read", exact: true }).click();
  await center.getByRole("button", { name: "Mark as read", exact: true }).first().waitFor({ state: "hidden" });
  await center.getByRole("button", { name: "Reload", exact: true }).waitFor({ state: "visible" });
  await inbox.waitForFunction(() => !document.querySelector('[role="region"][aria-label="Notification center"] button[aria-label="Reload"]').disabled);
  assert.deepEqual(centerWrites.at(-1), { id: "all", body: { through: "v1.mock-snapshot" } });
  assert.equal(await center.getByRole("button", { name: "Mark as read", exact: true }).count(), 0);
  await inbox.keyboard.press("Escape");
  assert.equal(await bell().evaluate(el => el === document.activeElement), true);
  await bell().click();
  await center.getByText(/^Client is offline/).waitFor();
  feedError = true;
  await center.getByRole("button", { name: "Reload", exact: true }).click();
  await center.getByRole("alert").waitFor();
  assert.doesNotMatch(await center.textContent(), /secret raw upstream/);
  feedError = false; malformed = true;
  await center.getByRole("button", { name: "Reload", exact: true }).click();
  await center.getByRole("alert").waitFor({ state: "hidden" });
  assert.equal(await center.locator("li").count(), 3);
  malformed = false;
  holdFeed = true;
  await center.getByRole("button", { name: "Reload", exact: true }).click();
  const heldDeadline = Date.now() + 5000;
  while (!releaseFeed && Date.now() < heldDeadline) await new Promise(ready => setTimeout(ready, 10));
  assert.equal(typeof releaseFeed, "function");
  actor = "owner";
  await inbox.evaluate(() => window.dispatchEvent(new Event("router-auth-changed")));
  // The avatar menu trigger names the signed-in account.
  await inbox.getByRole("button", { name: /^User menu · owner@example\.test/ }).waitFor();
  await bell().click();
  await center.getByText(/^FD pressure · unread$/).waitFor();
  releaseFeed();
  await center.getByText("Owner alerts", { exact: true }).waitFor();
  assert.equal(await center.getByRole("link", { name: "View details", exact: true }).count(), 0,
    "Owner identity alone does not grant access to the administrator metrics page");
  assert.equal(await center.getByText(/^Client is offline/).count(), 0, "old-account response cannot repopulate the new inbox");
  await inbox.getByRole("group", { name: "Site preferences", exact: true }).getByRole("button", { name: /Switch to 中文/ }).click();
  await inbox.getByRole("button", { name: /^通知中心，/ }).click();
  await inbox.getByRole("region", { name: "通知中心", exact: true }).getByText(/^FD 压力告警 · 未读$/).waitFor();
  actor = "";
  await inbox.evaluate(() => window.dispatchEvent(new Event("router-auth-changed")));
  await inbox.getByRole("button", { name: /^通知/ }).waitFor({ state: "hidden" });
  assert.deepEqual(errors, []);
  console.log("PASS unified event categories, scoped account changes, read boundaries, pagination, recovery, keyboard, bilingual copy and four viewport widths");

  actor = "seller";
  const policy = { salesEnabled: true, minDailyUsd: 5, maxBuyers: 10, trialUsdMicros: 1000000, trialHours: 1 };
  const buyerEmail = `${"buyer".repeat(12)}@example.test`;
  const subscriptions = Array.from({ length: 10 }, (_, i) => ({
    id: `sub-${i}`, kind: "paid", status: "active", buyerEmail: i === 9 ? buyerEmail : `person${i}@example.test`,
    currentDailyUsd: 20, nextDailyUsd: 20, usedTodayPicos: "0", refundedUnits: "0", periodEndMs: null,
  }));
  const offer = { id: "night", shareId: "sh-night", shareName: "night-pro--dailynode", status: "active", revision: 1,
    providerType: "codex_oauth", appType: "codex", models: [], whole: false, totalDailyUsd: 300, minDailyUsd: 10,
    rateMilli: 22, buyers: 10, soldParts: subscriptions.map(() => 20), soldDailyUsd: 200, availableDailyUsd: 100,
    uptimeMilli: null, escrowUnits: "0", creditedUnits: "0", refundedUnits: "0" };
  // Enough collapsed rows to keep the target below the first screen.
  const others = Array.from({ length: 12 }, (_, i) => ({ ...offer, id: `offer-${i}`, shareId: `sh-${i}`,
    shareName: `day-${i}`, buyers: 0, soldParts: [], soldDailyUsd: 0, availableDailyUsd: 300 }));
  const sale = { ...notice("market:sale", "service", "share_daily_sold", {
    role: "provider", shareId: offer.shareId, share: offer.shareName, subscriptionId: "sub-9", buyerEmail,
    dailyUsd: 20, amountUnits: "26611200", title: "Share quota sold", summaryEn: "$20 a day for 7 days. The buyer paid $3.08.",
  }), objectKind: "share_daily", objectId: "sub-9", readAt: at };
  const clientSettlement = { ...notice("market:client-settled", "service", "client_termination_settled", {
    role: "provider", reason: "voluntary", terminationId: "term-1", clientReference: "hempro", amountUnits: "0",
    titleZh: "hempro 的租约已结束", title: "Rental of hempro has ended",
    summaryZh: "租客主动退租。", summaryEn: "The renter ended the rental.",
  }), objectKind: "client_termination", objectId: "term-1", readAt: at };
  const clientClaim = { ...notice("market:client-claim", "service", "client_termination_claim", {
    role: "provider", action: "opened", terminationId: "term-2", clientReference: "hempro", responseDeadline: "2027-01-01T12:00:00Z",
    titleZh: "hempro 的租客申请减免退租补偿", title: "The renter of hempro requested a lower exit fee",
    summaryZh: "请在 2027-01-01 12:00 UTC 前减免补偿或申请站长裁决。逾期未回复，剩余补偿自动免除。",
    summaryEn: "By 2027-01-01 12:00 UTC, reduce or waive the exit fee, or ask the site owner to decide. Otherwise the remaining fee is waived.",
  }), objectKind: "client_termination", objectId: "term-2", readAt: at };
  const overflowLimit = { ...notice("market:overflow", "service", "token_key_limit_used", {
    subscriptionId: "sub/1", share: offer.shareName, label: "Share sds_old", limitUnits: "43200000",
    title: `Pay-as-you-go for ${offer.shareName} hit today's limit`,
    summaryEn: "You have reached today's $5 limit. New requests fail while your daily quota is used up or the Share is down. Raise the limit to resume now, or wait for the reset at 2026-12-30 00:00 UTC.",
  }), objectKind: "token_key", objectId: "k", readAt: at };
  let gone = false, details, above;
  const listingRequests = [];
  await inbox.route("**/v1/**", async route => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/v1/notifications") return json(route, { items: [sale, clientSettlement, clientClaim, overflowLimit], unread: 0 });
    if (path === "/v1/market-maintenance/clients") return json(route, { items: [] });
    if (path.startsWith("/v1/share-market/me/")) return json(route, { listings: [], subscriptions: [] });
    if (!path.startsWith("/v1/share-daily/")) return route.fallback();
    if (path.endsWith("/me/offers")) return json(route, { items: gone ? [{ ...offer, status: "closed", buyers: 0 }] : [...others, offer] });
    if (path.endsWith("/me/candidates")) return json(route, { policy, items: [{ ...offer, offerId: gone ? null : offer.id, pricedModels: [] }] });
    if (path.includes("/me/offers/")) listingRequests.push(path.split("/").at(-1));
    if (path.endsWith("/me/offers/night")) {
      await details;
      return json(route, { ...offer, subscriptions });
    }
    if (path.endsWith("/me/offers/offer-0")) {
      await above;
      return json(route, { ...others[0], subscriptions: subscriptions.map(s => ({ ...s, buyerEmail: "above@example.test" })) });
    }
    return json(route, { policy, items: [], subscriptions: [] });
  });
  const card = inbox.locator("article.ring-sky-200").filter({ hasText: offer.shareName });
  const selected = inbox.locator('tr[aria-current="true"]');
  const listing = base + "/share-market/?view=selling&focus=sh-night";
  const listingMissing = "This listing isn't in the current account. It may be taken down or belong to another account of yours.";
  const noOverflow = async () => assert.ok(await inbox.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  for (const [width, height] of [[1360, 900], [390, 844]]) {
    await inbox.setViewportSize({ width, height });
    gone = false;
    listingRequests.length = 0;
    let release, releaseAbove;
    above = new Promise(resolve => { releaseAbove = resolve; });
    details = new Promise(resolve => { release = resolve; });
    await inbox.goto(base + "/settings/");
    await bell().click();
    const entry = center.locator("li").filter({ hasText: buyerEmail });
    await entry.getByText(`${offer.shareName} · ${buyerEmail}`, { exact: true }).waitFor();
    const text = await entry.innerText();
    assert.equal(text.split("$20").length, 2);
    assert.equal(text.split("$3.08").length, 2);
    assert.ok(await entry.evaluate(el => el.scrollWidth <= el.clientWidth));
    const settlementEntry = center.locator("li").filter({ hasText: "Rental of hempro has ended" });
    await settlementEntry.getByText("The renter ended the rental.", { exact: false }).waitFor();
    assert.doesNotMatch(await settlementEntry.innerText(), /\$0\.00/);
    assert.ok(await settlementEntry.evaluate(el => el.scrollWidth <= el.clientWidth));
    const claimEntry = center.locator("li").filter({ hasText: "The renter of hempro requested a lower exit fee" });
    await claimEntry.getByText("By 2027-01-01 12:00 UTC", { exact: false }).waitFor();
    assert.doesNotMatch(await claimEntry.innerText(), /\$0\.00|PRIVATE/);
    assert.ok(await claimEntry.evaluate(el => el.scrollWidth <= el.clientWidth));
    const limitEntry = center.locator("li").filter({ hasText: overflowLimit.payload.title });
    await limitEntry.getByText(overflowLimit.payload.title, { exact: true }).waitFor();
    await limitEntry.getByText(overflowLimit.payload.summaryEn, { exact: true }).waitFor();
    assert.equal(await limitEntry.getByRole("link").getAttribute("href"), "/share-market/?view=mine&daily=sub%2F1&adjust=overflow");
    assert.doesNotMatch(await limitEntry.innerText(), /sds_|API key|\$5\.00/i);
    assert.ok(await limitEntry.evaluate(el => el.scrollWidth <= el.clientWidth));
    await noOverflow();
    await entry.getByRole("link").click();
    await inbox.waitForURL(listing + "&buyer=sub-9");
    await card.waitFor();
    // Not every browser keeps its place when content above grows.
    await inbox.addStyleTag({ content: "* { overflow-anchor: none !important }" });
    assert.equal(await selected.count(), 0);
    release();
    await selected.waitFor();
    assert.equal(await selected.locator("[title]").getAttribute("title"), buyerEmail);
    // The frame leaves room around the text.
    assert.ok(await selected.evaluate(el => el.querySelector("[title]").getBoundingClientRect().left - el.getBoundingClientRect().left >= 8));
    assert.ok(await selected.evaluate(el => el.classList.contains("ring-inset") && el.classList.contains("ring-sky-200")));
    await inbox.waitForFunction(el => {
      const { top, bottom } = el.getBoundingClientRect();
      return top >= 0 && bottom <= innerHeight;
    }, await selected.elementHandle());
    const before = await inbox.evaluate(() => document.body.scrollHeight);
    assert.deepEqual([...new Set(listingRequests)], ["night"]);
    // Programmatic expansion grows the page without a user scroll gesture.
    await inbox.getByRole("button", { name: "Expand day-0", exact: true }).evaluate(button => button.click());
    releaseAbove();
    await inbox.getByTitle("above@example.test").first().waitFor();
    assert.deepEqual([...new Set(listingRequests)], ["night", "offer-0"]);
    assert.ok(await inbox.evaluate(() => document.body.scrollHeight) > before + 300);
    await inbox.waitForFunction(el => {
      const { top, bottom } = el.getBoundingClientRect();
      return top >= 0 && bottom <= innerHeight;
    }, await selected.elementHandle());
    await noOverflow();

    // Scrolling away while the table is pending is respected. The row is still marked.
    details = new Promise(resolve => { release = resolve; });
    await inbox.goto(listing + "&buyer=sub-9");
    await card.waitFor();
    await inbox.waitForFunction(() => scrollY > 0);
    await inbox.mouse.move(width / 2, height / 2);
    await inbox.mouse.wheel(0, -20000);
    await inbox.waitForFunction(() => scrollY === 0);
    release();
    await selected.waitFor();
    await inbox.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert.ok(await card.evaluate(el => el.getBoundingClientRect().top > innerHeight));

    await inbox.goto(listing + "&buyer=ended");
    await card.getByTitle(buyerEmail).waitFor();
    assert.equal(await selected.count(), 0);
    await inbox.waitForFunction(el => {
      const { top } = el.getBoundingClientRect();
      return top >= 0 && top < innerHeight;
    }, await card.elementHandle());
    gone = true;
    await inbox.goto(listing + "&buyer=ended");
    await inbox.getByRole("status").and(inbox.getByText(listingMissing, { exact: true })).waitFor();
    assert.equal(await inbox.getByText("This listing has been taken down.", { exact: true }).count(), 0);
    await inbox.getByRole("button", { name: "Start a group", exact: true }).waitFor();
    assert.equal(await inbox.locator("#daily-create").count(), 0);
    await inbox.getByRole("button", { name: "Sell a Share", exact: true }).click();
    await inbox.locator("#daily-share").waitFor();
    await noOverflow();
  }
  assert.deepEqual(errors, []);
  console.log("PASS Share seller notices locate late buyer rows, respect manual scroll and handle ended or delisted subscriptions at both widths");

  // Follow the original external URL through the real topbar dialogs, using local accounts only.
  await installFinancialBrowserIdentity(inbox);
  const account = id => ({ id, email: id + "@example.test", active: actor === id, expired: false });
  const ownSubscription = { ...offer, ...subscriptions[0], periodDays: 30, nextPeriodDays: 30, periodSeq: 1,
    periodEndMs: Date.parse("2099-01-01T00:00:00Z"), lockedRateMilli: 22, overflow: { revision: 1 } };
  const ownKey = { id: "edit-one", label: "Editor fixture", state: "active", revision: 1, paused: false,
    limitUnits: null, limitPeriod: "month", spentUnits: "0", heldUnits: "0", monthUnits: "0", scope: null };
  await inbox.route("**/v1/**", route => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/v1/auth/accounts") return json(route, { revision: "one", accounts: ["other", "seller"].map(account) });
    if (path === "/v1/auth/accounts/switch") {
      assert.equal(route.request().postDataJSON().id, "seller");
      actor = "seller";
      return json(route, { user: account(actor), accessToken: "test-switch", expiresAt: "2099-01-01T00:00:00Z" });
    }
    if (path === "/v1/share-daily/me/subscriptions") return json(route, { items: actor === "seller" ? [ownSubscription] : [] });
    if (actor === "other" && path === "/v1/share-daily/me/offers") return json(route, { items: others });
    if (path === "/v1/token-market/models") return json(route, { models: [], open: true, enabled: true, baseUrl: "https://example.test" });
    if (path === "/v1/token-market/me/keys") return json(route, { items: actor === "seller" ? [ownKey] : [], nowMs: Date.now() });
    if (path === "/v1/token-market/me/orders") return json(route, { items: [], summary: [], hasMore: false });
    if (path === "/v1/token-market/me/spend") return json(route, { level: "ok", availableUnits: "864000", perDayUnits: "0", hoursLeft: null });
    if (path === "/v1/client-market/online/listings") return json(route, { listings: [] });
    return route.fallback();
  });
  const subscriptionUrl = base + "/share-market/?view=mine&daily=sub-0&adjust=overflow";
  const saleUrl = listing + "&buyer=sub-9";
  const editUrl = base + "/token-market/?view=keys&edit=edit-one&focus=price";
  const orderUrl = base + "/token-market/?view=usage&order=tm_" + "f".repeat(32);
  const settlementUrl = base + "/client-market/?terminationId=term-1";
  const settlementMessage = "Sign in to see this rental's settlement.";
  const main = inbox.locator("#main-content");
  const loginButtons = main.getByRole("button", { name: /^(登录|Sign in)/ });
  actor = "";
  for (const zh of [true, false]) {
    await inbox.evaluate(locale => sessionStorage.setItem("noticeLocale", locale), zh ? "zh-CN" : "en");
    const login = zh ? "登录" : "Sign in";
    for (const width of [1360, 390]) {
      await inbox.setViewportSize({ width, height: 900 });
      for (const [url, message] of [
        [subscriptionUrl, zh ? "登录后即可查看你的订阅。" : "Sign in to see your subscriptions."],
        [saleUrl, zh ? "登录后即可查看你的挂售和买家。" : "Sign in to see your listings and buyers."],
        [editUrl, zh ? "登录后即可查看你的 API Key。" : "Sign in to see your API keys."],
        [orderUrl, zh ? "登录后即可查看你的用量和订单。" : "Sign in to see your usage and orders."],
        [settlementUrl, zh ? "登录后即可查看这次退租。" : settlementMessage],
        [base + "/client-market/?scope=mine", zh ? "登录后即可查看你租用的 Client。" : "Sign in to see the Clients you rent."],
        [base + "/account/wallet/?amount=20.00&returnTo=%2Ftoken-market%2F%3Fview%3Dkeys", zh ? "登录后可管理账户。" : "Sign in to manage your account."],
      ]) {
        await inbox.goto(url);
        await main.getByText(message, { exact: true }).waitFor();
        await main.getByRole("button", { name: login, exact: true }).waitFor();
        assert.equal(await loginButtons.count(), 1);
        assert.equal(await inbox.getByRole("dialog").count(), 0);
        assert.equal(inbox.url(), url);
        await noOverflow();
        await loginButtons.click();
        await inbox.getByRole("dialog", { name: login, exact: true }).waitFor();
        assert.equal(inbox.url(), url);
      }
    }
    for (const [market, label] of [
      ["share", zh ? "登录后购买或挂售" : "Sign in to buy or sell"],
      ["token", zh ? "登录后调用或挂售" : "Sign in to call or sell"],
      ["client", zh ? "登录后租用或挂售" : "Sign in to rent or sell"],
    ]) {
      await inbox.goto(base + "/" + market + "-market/");
      await main.locator("header").getByRole("button", { name: label, exact: true }).waitFor();
      assert.equal(await loginButtons.count(), 1);
      assert.equal(await inbox.getByRole("dialog").count(), 0);
    }
  }

  await inbox.goto(settlementUrl);
  const settlementNotice = main.getByText(settlementMessage, { exact: true });
  await settlementNotice.waitFor();
  await main.locator("header").getByRole("tab", { name: "Sell", exact: true }).click();
  await main.getByRole("heading", { name: "Start selling", exact: true }).waitFor();
  assert.equal(await settlementNotice.count(), 0);
  assert.equal(new URL(inbox.url()).searchParams.has("terminationId"), false);

  gone = false;
  const switchButton = main.getByRole("button", { name: "Switch account", exact: true });
  for (const [url, message, destination] of [
    [subscriptionUrl, "This subscription isn't in the current account. It may belong to another account of yours.",
      inbox.getByRole("dialog", { name: "When quota runs out or the seller is unavailable" })],
    [saleUrl, listingMissing, selected],
    [editUrl, "This API key isn't in the current account. It may be revoked or belong to another account of yours.",
      inbox.getByRole("dialog", { name: "Manage key" })],
    [orderUrl, "Order not found for this account."],
  ]) {
    actor = "other";
    await inbox.goto(url);
    await main.getByText(message, { exact: true }).waitFor();
    assert.equal(await switchButton.count(), 1);
    assert.equal(inbox.url(), url);
    assert.doesNotMatch(await main.innerText(), /This listing has been taken down|这个挂售已下架|not allowed to view this termination/);
    await noOverflow();
    if (url === orderUrl) {
      // Hold the ledger refresh independently of the order lookup by id.
      const orders = "**/v1/token-market/me/orders?offset=*";
      const hold = Promise.withResolvers();
      await inbox.route(orders, async route => {
        await hold.promise;
        return route.fallback();
      }, { times: 1 });
      const reload = disabled => main.getByRole("button", { name: "Reload", exact: true, disabled });
      const orderNotice = main.getByText(message, { exact: true });
      const [request] = await Promise.all([inbox.waitForRequest(orders), reload(false).click()]);
      try {
        await reload(true).waitFor();
        assert.ok(await orderNotice.isVisible());
      } finally { hold.resolve(); }
      assert.ok((await request.response())?.ok());
      await reload(false).waitFor();
      assert.ok(await orderNotice.isVisible());
    }
    await switchButton.click();
    const accounts = inbox.getByRole("dialog", { name: "Switch account", exact: true });
    await accounts.waitFor();
    assert.equal(inbox.url(), url);
    if (!destination) continue;
    await accounts.getByRole("button", { name: "seller@example.test", exact: true }).click();
    await destination.waitFor();
    assert.equal(await switchButton.count(), 0);
    assert.equal(await main.getByText(message, { exact: true }).count(), 0);
    if (url === editUrl) assert.equal(new URL(inbox.url()).search, "?view=keys");
    if (url === subscriptionUrl) assert.equal(new URL(inbox.url()).search, "?view=mine&daily=sub-0");
  }
  assert.deepEqual(errors, []);
  console.log("PASS personal market links, guest sign-in, account selection and public shops");
} finally {
  await browser?.close();
  await new Promise((closed) => server.close(closed));
}
