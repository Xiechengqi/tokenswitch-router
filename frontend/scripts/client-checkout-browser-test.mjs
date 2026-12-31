import { installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";
import { chromium } from "playwright";
import assert from "node:assert/strict";
import { emptyClientRentalsPage, isRetiredClientMarketPath } from "./client-rental-fixtures.mjs";
import { mkdir, readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

// Serve the production export by default. All business APIs are mocked; no
// SSH or payments occur. An explicit URL can still target a development server.
let baseUrl = process.env.CHECKOUT_TEST_URL;
let server;
if (!baseUrl) {
  const output = resolve(fileURLToPath(new URL("../out/", import.meta.url)));
  server = createServer(async (req, res) => {
    try {
      const pathname = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
      const path = resolve(output, `.${pathname.endsWith("/") ? `${pathname}index.html` : pathname}`);
      if (!path.startsWith(output + sep)) return res.writeHead(403).end();
      const body = await readFile(path);
      res.writeHead(200, { "Content-Type": ({ ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".txt": "text/plain", ".svg": "image/svg+xml", ".woff2": "font/woff2" })[extname(path)] || "application/octet-stream", "Cache-Control": "no-store" });
      res.end(body);
    } catch { res.writeHead(404).end(); }
  });
  await new Promise((ready, reject) => { server.once("error", reject); server.listen(0, "127.0.0.1", ready); });
  baseUrl = `http://127.0.0.1:${server.address().port}`;
}
const artifacts =
  process.env.CHECKOUT_ARTIFACTS || "/tmp/client-checkout-review";
const captureScreenshots = process.env.CHECKOUT_SCREENSHOTS === "1";
if (captureScreenshots) await mkdir(artifacts, { recursive: true });
(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome",
    headless: true,
    args: ["--no-sandbox"],
  });
  try {
    const page = await browser.newPage({
      viewport: { width: 768, height: 900 },
    });
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (message) => {
      // HTTP failures are deliberately exercised below; application errors are not.
      if (message.type() === "error" && !message.text().startsWith("Failed to load resource:")) errors.push(message.text());
    });
    let available = "0";
    let quoteRequests = 0;
    let ttl = 120;
    let authenticated = true;
    let canSell = false;
    let delistRequests = 0;
    let rejectNextQuote = false;
    let loseNextReply = false;
    let failNextQuote = false;
    const commits = [];
    const leases = [];
    let hideWorkspaces = false;
    const receipts = new Map();
    const listing = {
      installationId: "online-client", providerId: "provider", label: "Test online Client",
      revision: 7, state: "listed", owned: false, cyclePriceMinor: 1000, freeDays: null,
      trialHours: 24, country: "JP", egressIp: "192.0.2.xx", egressDiffers: true,
      hardware: { arch: "aarch64", cpu: 2, memoryBytes: 2 ** 32, diskBytes: 32 * 2 ** 30 },
      ownerRental: true, exclusiveManagement: true, onlineRate24h: 98.75, observedMinutes24h: 80, observationCoverage24h: 5.56,
      healthy: true, occupied: false, observedAt: Math.floor(Date.now()/1000), availability: "available",
    };
    let retiredMoneyRequests = 0;
    await page.addInitScript(() => {
      if (location.hostname.endsWith(".example.test")) return;
      localStorage.setItem(
        "tokenswitch_router_locale_v1",
        new URL(location.href).searchParams.get("testLocale") || "zh-CN",
      );
      if (!localStorage.getItem("tokenswitch_router_client_market_shop_browse_v1"))
        localStorage.setItem("tokenswitch_router_client_market_shop_browse_v1", JSON.stringify({ scope: "mine", country: "JP", rentableOnly: true }));
      localStorage.setItem(
        "tokenswitch_router_auth_v2",
        JSON.stringify({
          authDeviceId: "test",
          publicKey: "test",
          privateKey: "test",
          accessToken: "test",
          expiresAt: "2099-01-01T00:00:00Z",
        }),
      );
    });
    let launches = 0;
    const clientDist = process.env.CHECKOUT_CLIENT_DIST;
    const providers = [];
    const milestones = [];
    await page.route("https://*.example.test/**", async route => {
      if (clientDist) {
        const request = route.request();
        const url = new URL(request.url());
        if (request.isNavigationRequest()) launches++;
        if (url.pathname === "/web-api/auth/router-exchange") {
          assert.equal(request.postDataJSON().ticket, "a".repeat(48));
          return route.fulfill({json:{token:"test-only", expiresAt:new Date(Date.now()+600000).toISOString()}});
        }
        if (url.pathname === "/web-api/context") {
          assert.equal(request.headers()["x-tokenswitch-client-web-session"], "test-only");
          return route.fulfill({json:{mode:"local-admin", workspaceRole:"tenant",
            leaseId:url.hostname.split(".")[0].slice(5), runtime:{ language:"en", enableWebTerminal:false }}});
        }
        if (url.pathname === "/web-api/invoke/get_provider_bundles") return route.fulfill({ json: providers });
        if (url.pathname.startsWith("/web-api/")) return route.fulfill({json:[]});
        const file = resolve(clientDist, url.pathname === "/" ? "index.html" : "." + url.pathname);
        if (!file.startsWith(resolve(clientDist) + sep)) return route.abort();
        return route.fulfill({path:file});
      }
      if (!route.request().isNavigationRequest()) return route.abort();
      launches++;
      return route.fulfill({ contentType: "text/html", body: `<script>
        const origin = new URLSearchParams(location.search).get("routerOrigin");
        const nonce = crypto.randomUUID();
        parent.postMessage({type:"cc-client-login-request",nonce,workspaceReady:true}, origin);
        onmessage = e => {
          if (e.origin !== origin || e.data.nonce !== nonce || !e.data.ticket) return;
          parent.postMessage({type:"cc-client-workspace-ready",leaseId:location.hostname.split(".")[0].slice(5),nonce}, origin);
        };
      </script>` });
    });
    await page.route("**/v1/**", async (route) => {
      const req = route.request(),
        path = new URL(req.url()).pathname;
      if (isRetiredClientMarketPath(path)) {
        errors.push(path);
        return route.fulfill({ status: 410 });
      }
      let body = {};
      if (path === "/v1/ui/context") body = { mode: "router" };
      else if (path === "/v1/market-guide") body = {
        token: { open: true, models: 0, lowestPpm: null }, share: { open: true, offers: 0, from30: null },
        client: null, families: [],
      };
      else if (path.endsWith("/seller-summary")) body = {canSell, ownedClients: Number(canSell), listed: 0, rented: 0, history: 0};
      else if (path === "/v1/share-market/listings") body = {listings: []};
      else if (path.endsWith("/client-rental-contexts")) body = {items: [], nextCursor: null};
      else if (path === "/v1/public/voucher-listings") body = {items: [], next: null, trading: true, paymentMinutes: 30,
        pricing: {minMultiplierBps: 9000, maxMultiplierBps: 11000, usdCnyRateMicros: null}};
      else if (path === "/v1/market-wallet/vouchers") body = {items: [], next: null};
      else if (path === "/v1/dashboard") body = {
        generatedAt: new Date().toISOString(), clients: [], shares: [], map: { countries: [] },
        mapDisplay: {}, stats: { clients: 0, activeShares: 0, totalActiveRequests: 0 },
      };
      else if (path.endsWith("/onboarding")) milestones.push(req.postDataJSON());
      else if (path === "/v1/auth/client-web-tickets") {
        const { installationId } = req.postDataJSON();
        assert.ok(leases.some(l => l.leaseId === installationId && l.state === "active"));
        body = { origin: "https://rent-" + installationId + ".example.test", ticket: "a".repeat(48) };
      }
      else if (path === "/v1/auth/password/login") {
        authenticated = true;
        body = { user: { id: "buyer", email: "buyer@example.com" }, accessToken: "test", expiresAt: "2099-01-01T00:00:00Z" };
      }
      else if (path === "/v1/auth/session/me")
        body = {
          authenticated,
          isAdmin: false,
          user: authenticated ? { id: "buyer", email: "buyer@example.com" } : null,
        };
      else if (path.startsWith("/v1/market-provider-finance/wallet-conversion") || path.includes("/withdrawals")) {
        retiredMoneyRequests += 1;
        return route.fulfill({ status: 410, contentType: "application/json", body: JSON.stringify({ code: "RETIRED" }) });
      }
      else if (path === "/v1/client-market/termination-workspace") body = { hosts: [], actionRequiredCount: 0, canAdjudicate: false, serverNow: new Date().toISOString() };
      else if (req.method() === "DELETE" && path.endsWith("/listing")) {
        delistRequests += 1;
        body = { state: "unlocking" };
      } else if (path.startsWith("/v1/client-market/me/rentals")) {
        const list = emptyClientRentalsPage(req.url());
        const now = list.serverNow;
        const records = leases.map((lease) => ({
          group: "current", id: "lease:" + lease.leaseId, installationId: lease.leaseId, clientSubdomain: lease.alias,
          providerEmail: "seller@example.com", countryCode: "JP", provenance: "order_snapshot", createdAt: now, activatedAt: now,
          status: lease.cyclePriceMinor ? "paid" : "free", pricingModel: lease.cyclePriceMinor ? "prepaid_calendar_month" : "free",
          cyclePriceMinor: lease.cyclePriceMinor || null, endedAt: null, cleanupConfirmedAt: null, contractId: null,
          cleanupStatus: "not_required", attention: "none", terminationId: null, dailyRateMinor: null, offerRevision: 7,
          trialSecondsRemaining: null, renewalPolicy: null, periodEnd: null, expiresAt: null, freeDurationDays: null,
          contractStatus: null, money: null,
          ...(lease.releasedAt ? {group:"history",status:"ended",endedAt:now} : {}),
        }));
        if (path.endsWith("/rentals")) {
          const focus = new URL(req.url()).searchParams.get("focus");
          const items = records.filter(r => r.group === list.view);
          body = { ...list, items, total: items.length, currentIndex: records.filter(r => r.group === "current"),
            focusedId: items.find(r => r.installationId === focus)?.id ?? null };
        } else {
          const record = records.find((r) => r.id === decodeURIComponent(path.split("/").pop()));
          body = { record, rental: record.endedAt ? null : { leaseId: record.installationId, contractId: null, canDispute: false, openDispute: false },
            periods: [], periodsNextCursor: null, events: [], eventsNextCursor: null, trialConsumedSeconds: 0, serverNow: now, settlement: null };
        }
      }
      else if (path.endsWith("/usage-history")) body = [];
      else if (path === "/v1/notifications") body = { items: [], nextCursor: null, unread: 0, readThrough: null };
      else if (path === "/v1/client-market/online/listings") body = {listings:[listing]};
      else if (path === "/v1/client-market/online/leases") body = {leases:hideWorkspaces ? [] : leases};
      else if (path === "/v1/clients/online-client/online-calendar") {
        body = {
          installationId: listing.installationId,
          timezone: "UTC",
          startDate: "2026-10-01",
          endDate: "2026-10-01",
          days: [{ date: "2026-10-01", onlineMinutes: 79, observedMinutes: 80, onlineRate: 98.75 }],
        };
      }
      else if (path === "/v1/client-market/online/installations/online-client/quote") {
        const input = req.postDataJSON();
        assert.equal(input.revision,listing.revision);
        quoteRequests++;
        if (failNextQuote) {
          failNextQuote = false;
          return route.fulfill({ status: 503, json: { message: "Quote unavailable" } });
        }
        const required = BigInt(listing.cyclePriceMinor) * 86400n;
        body = {
          id: "quote-" + quoteRequests,
          expiresAt: Math.floor(Date.now() / 1000) + ttl,
          expiresInSeconds: ttl,
          terms: {
            selfRental: listing.owned, listingPriceMinor: listing.cyclePriceMinor,
            cyclePriceMinor: listing.owned ? 0 : listing.cyclePriceMinor,
            freeDays: listing.owned ? null : listing.freeDays,
            freeSecondsRemaining: listing.owned || listing.freeDays === null ? null : listing.freeDays * 86_400,
            trialSeconds: !listing.owned && listing.trialHours ? 498 : 0,
            autoRenew: !listing.owned && input.autoRenew,
            terminationPolicy: { version: 1, rateBps: 1000 },
          },
          walletFunding: !listing.owned && listing.cyclePriceMinor
            ? {
                assetCode: "USD",
                availableUnits: available,
                heldUnits: "0",
                committedUnits: "0",
                requiredUnits: required.toString(),
                shortfallUnits: (required > BigInt(available) ? required - BigInt(available) : 0n).toString(),
              }
            : null,
        };
      } else if (path.startsWith("/v1/client-market/online/quotes/") && path.endsWith("/commit")) {
        commits.push({path,input:req.postDataJSON()});
        if (rejectNextQuote) {
          rejectNextQuote=false;
          return route.fulfill({status:409,json:{message:"Client trial allowance changed; request a new quote"}});
        }
        if (!receipts.has(path)) {
          const id="lease-" + leases.length;
          leases.push({
            leaseId: id,
            installationId: listing.installationId,
            alias: "rent-" + id,
            state: id === "lease-0" ? "starting" : "active",
            setup: id === "lease-1" ? { account: false, pending: false, connected: false, called: false } : undefined,
            expiresAt: Math.floor(Date.now() / 1000) + 86400,
            clientUrl: "https://rent-" + id + ".example.test",
            activatedAt: Math.floor(Date.now() / 1000),
            createdAt: Math.floor(Date.now() / 1000),
            cyclePriceMinor: listing.owned ? 0 : listing.cyclePriceMinor,
            events: [],
            terminationId: null,
          });
          receipts.set(path,{leaseId:id,state:"starting"});
        }
        if (loseNextReply) {
          loseNextReply=false;
          return route.fulfill({status:503,json:{message:"Retry this quote"}});
        }
        body=receipts.get(path);
      } else if (path === "/v1/market-wallet")
        body = {
          mode: "enabled",
          assetCode: "USD",
          postedUnits: available,
          availableUnits: available,
          heldUnits: "0",
          version: 1,
          canTopup: true,
        };
      else if (path === "/v1/market-wallet/topups") body = { items: [], nextCursor: null };
      else if (path === "/v1/market-wallet/channels") body = [];
      else if (path === "/v1/federation/directory") body = { version: 1, generatedAt: Date.now() / 1000, regions: [] };
      else if (path.includes("inbox-summary")) body = { pendingRequests: 0 };
      else if (path.includes("rooms")) body = { rooms: [], totalUnread: 0 };
      else if (path === "/v1/announcement")
        body = { enabled: false, revision: "1", contentEn: "", contentZhCn: "" };
      else if (path.includes("config")) body = {};
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(body),
      });
    });
    await installFinancialBrowserIdentity(page);
    await page.goto(baseUrl + "/client-market/?testLocale=en&country=JP");
    const supply = page.locator("#market-client-online-client");
    await supply.getByRole("img", { name: "Japan" }).waitFor();
    await supply.getByText("Limited observations").waitFor();
    await supply.getByRole("button", { name: "Test online Client" }).click();
    await page.getByRole("dialog").getByText(/2 cores · 4 GiB · aarch64/).waitFor();
    await page.keyboard.press("Escape");
    // The egress network is the card's lead fact; the full IP is shown only to the tenant.
    await supply.getByText("192.0.2.xx", { exact: true }).waitFor();
    assert.equal(await supply.getByText("Network details").count(), 0);
    assert.equal(await page.getByRole("option", { name: "Mine", exact: true }).count(), 0);
    assert.equal(await supply.getByText(/root access|24 h$|running time/i).count(), 0);
    for (const width of [320, 375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      if (captureScreenshots) await page.screenshot({ path: artifacts + "/online-supply-" + width + ".png" });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    }
    await supply.getByRole("button", { name: "Rent", exact: true }).click();
    const checkout = page.getByRole("dialog");
    const consent = checkout.getByRole("checkbox", { name: /seller can read/ });
    await consent.check();
    const startTrial = checkout.getByRole("button", { name: "Start trial" });
    assert.equal(await startTrial.isDisabled(), true);
    await checkout.getByText("Choose one first.").waitFor();
    await checkout.getByRole("radio", { name: "None yet" }).check();
    await checkout.getByRole("link", { name: /Token Market/ }).waitFor();
    await checkout.getByRole("link", { name: /Share Market/ }).waitFor();
    assert.equal(await startTrial.isEnabled(), true);
    const plan = checkout.getByRole("radio", { name: "Claude plan" });
    await plan.check();
    await consent.uncheck();
    // A trial defaults to trial only: no balance, no renewal switch.
    await checkout.getByText(/8 min 18 sec/).first().waitFor();
    assert.equal(await checkout.getByRole("checkbox", { name: /renew/i }).count(), 0);
    await checkout.getByRole("button", { name: "Start trial" }).waitFor();
    await checkout.getByText("Keep after trial", { exact: true }).click();
    assert.equal(await checkout.getByRole("radio", { name: /Keep after trial/ }).isChecked(), true);
    await checkout.getByText(/short\.$/).waitFor();
    assert.equal(await checkout.getByText(/Add .* to continue/).count(), 0);
    if (captureScreenshots) await checkout.screenshot({ path: artifacts + "/paid-checkout.png" });
    assert.equal(await checkout.getByRole("link", { name: "Platform wallet" }).count(), 0);
    const renewal = checkout.getByRole("checkbox", { name: /renew/i });
    await Promise.all([
      page.waitForResponse(
        (r) => r.url().endsWith("/quote") && r.request().postDataJSON().autoRenew === true,
      ),
      renewal.press("Space"),
    ]);
    assert.equal(await renewal.isChecked(), true);
    assert.equal(commits.length, 0);
    await checkout.getByRole("button", { name: "Cover shortfall" }).click();
    await checkout.getByText(/Add .* to continue/).waitFor();
    assert.equal(await plan.count(), 0);
    available = "86400000";
    await page.evaluate(() =>
      window.dispatchEvent(new CustomEvent("router-market-balance-changed", { detail: "buyer" })),
    );
    const confirm = checkout.getByRole("button", { name: "Confirm rental" });
    const ack = checkout.getByRole("checkbox", { name: /seller can read/ });
    await ack.check();
    assert.equal(await plan.isChecked(), true);
    rejectNextQuote = true;
    await confirm.click();
    await checkout.getByText(/quote has been updated/i).waitFor();
    assert.equal(await plan.isChecked(), true);
    assert.equal(await ack.isChecked(), false);
    assert.equal(leases.length, 0);
    await ack.check();
    loseNextReply = true;
    await confirm.click();
    await checkout.getByText(/order receipt has not arrived/i).waitFor();
    assert.equal(await plan.count(), 0);
    await page.clock.setFixedTime(new Date(Date.now() + 180000));
    await page.reload();
    await page
      .getByRole("status")
      .filter({ hasText: /order receipt has not arrived/i })
      .getByRole("button", { name: /Retry/i })
      .click();
    try {
      await page.locator('#my-client-lease-0').waitFor({timeout:10000});
    } catch (cause) {
      console.error({
        url: page.url(),
        commits,
        errors,
        text: (await page.locator("main").allTextContents()).join(" ").slice(-1600),
      });
      throw cause;
    }
    assert.equal(leases.length, 1);
    assert.equal(await page.getByText("Don’t have an account?", { exact: true }).count(), 0);
    assert.equal(commits.at(-1).path, commits.at(-2).path);
    assert.notEqual(commits.at(-1).path, commits[0].path);
    assert.equal(commits.at(-1).input.afterTrial, "continue");
    assert.equal(new URL(page.url()).pathname, "/client-market/");
    assert.equal(new URL(page.url()).searchParams.get("scope"), "mine");
    assert.equal(launches, 0);
    if (captureScreenshots) await page.screenshot({path: artifacts + "/opening.png"});
    leases[0].state = "active";
    await page.locator("#my-client-lease-0").getByRole("button", {name:"Open workspace"}).click();
    await page.locator('[data-workspace-login="ready"]').waitFor();
    assert.equal(new URL(page.url()).searchParams.has("action"), false);
    assert.equal(launches, 1);
    if (clientDist) {
      const frame = page.frameLocator('[data-workspace-login="ready"] iframe');
      const heading = frame.getByRole("heading", { name: "No providers added yet" });
      await heading.waitFor({timeout:8000});
      assert.ok(await heading.evaluate(el => el.checkVisibility({opacityProperty:true,visibilityProperty:true})));
      await frame.getByText("Add provider", { exact: true }).click({trial:true});
      assert.equal(await frame.getByRole("button", { name: "Terminal", exact: true }).count(), 0);

      // A refreshed Provider list should still notify the Router once, without
      // the former guide or any provider details crossing the frame boundary.
      providers.push({ id: "demo", name: "Example Provider", familyId: "family.custom_http",
        testApp: "codex", supportedApps: ["codex"], enabledApps: ["codex"], surfaces: {},
        surfaceTestModels: {}, credentialSlots: [] });
      const refresh = frame.getByRole("button", { name: "Refresh", exact: true });
      await Promise.all([
        page.waitForRequest(r =>
          r.url().endsWith("/leases/lease-0/onboarding") && r.postDataJSON()?.event === "provider",
        ),
        refresh.click(),
      ]);
      await frame.getByRole("article").getByText("Example Provider", { exact: true }).waitFor();
      providers.length = 0;
      await refresh.click();
      await heading.waitFor();
    }
    if (captureScreenshots) {
      await page.waitForTimeout(550);
      await page.screenshot({path: artifacts + "/workspace.png"});
    }
    assert.equal(new URL(page.url()).pathname, "/client-market/");
    await page.goto(baseUrl + "/client-market/?testLocale=en");
    const rentedCard = page.locator("#my-client-lease-0");
    await rentedCard.waitFor();
    for (const width of [320, 375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      assert.ok(await rentedCard.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
      if (captureScreenshots && width === 320) await rentedCard.screenshot({path: artifacts + "/rented-card-mobile.png"});
    }
    if (captureScreenshots) {
      await page.locator("#my-client-lease-0").evaluate(el => el.scrollIntoView({block:"center"}));
      await page.locator("#my-client-lease-0").screenshot({path: artifacts + "/rented-card.png"});
    }
    assert.equal(launches, 1);
    assert.deepEqual(milestones, clientDist ? [{event:"ready"}, {event:"provider"}] : [{event:"ready"}]);
    await page.getByRole("button", { name: /^All 0$/ }).click();
    await page.goto(baseUrl + "/client-market/?testLocale=en");
    await page.getByRole("button", { name: /^All 0$/, pressed: true }).waitFor();
    assert.equal(await supply.getByText(listing.label).count(), 0);
    await page.getByRole("button", { name: /^Mine 1$/ }).click();
    await page.locator("#my-client-lease-0").waitFor();
    leases[0].state = "starting";
    await page.goto(baseUrl + "/?tab=mine&focusKind=clientLease&focusId=lease-0&action=workspace&testLocale=en");
    await page.getByRole("button", { name: "Stay on this page" }).click();
    assert.equal(new URL(page.url()).searchParams.has("action"), false);
    leases[0].state = "active";
    await page.reload();
    await page.locator("#my-client-lease-0").waitFor();
    assert.equal(launches, 1);
    await page.clock.setFixedTime(new Date());
    leases[0].releasedAt = 1;
    listing.cyclePriceMinor = 0;
    listing.trialHours = 0;
    listing.freeDays = 7;
    ttl = 2;
    await page.goto(baseUrl + "/client-market/?testLocale=zh-CN&country=JP");
    await supply.getByRole("button", { name: "租用", exact: true }).click();
    await checkout.getByRole("checkbox").first().waitFor();
    assert.equal(await checkout.getByRole("checkbox").count(), 1);
    const expiredQuoteRequest = quoteRequests;
    ttl = 120;
    failNextQuote = true;
    const refreshQuote = checkout.getByRole("button", { name: "获取报价", exact: true });
    await refreshQuote.waitFor();
    assert.equal(quoteRequests, expiredQuoteRequest + 1);
    assert.equal(await checkout.getByRole("button", { name: "确认免费租用" }).count(), 0);
    await refreshQuote.click();
    await checkout.getByRole("button", { name: "确认免费租用" }).waitFor();
    assert.equal(await checkout.getByRole("radio", { name: "Claude 订阅" }).isChecked(), true);
    await checkout.getByRole("checkbox", { name: /读取这台机器上的数据/ }).check();
    await checkout.getByRole("button", { name: "确认免费租用" }).click();
    await checkout.waitFor({ state: "hidden" });
    await page.locator('#my-client-lease-1').waitFor();
    await page.locator('[data-workspace-login="ready"] iframe[src*="add=1"]').waitFor();
    leases[1].releasedAt = 1;
    listing.cyclePriceMinor = 4200;
    listing.freeDays = null;
    listing.trialHours = 72;
    listing.owned = true;
    listing.onlineRate24h = null;
    listing.observedMinutes24h = 0;
    await page.goto(baseUrl + "/client-market/?testLocale=zh-CN");
    await page.getByRole("button", {name:/^我的/, pressed:true}).waitFor();
    await page.getByRole("button", {name:/^全部 [0-9]+$/}).click();
    await supply.getByText("自租免费").waitFor();
    await supply.getByText("暂无观测").waitFor();
    await page.setViewportSize({ width: 375, height: 720 });
    await supply.getByRole("button", { name: "租用", exact: true }).click();
    await checkout.getByText(/由你的工作区独占/).waitFor();
    assert.equal(await checkout.getByRole("radio").count(), 0);
    assert.equal(await checkout.getByRole("checkbox").count(), 0);
    assert.equal(await checkout.getByText(/42\.00|钱包/).count(), 0);
    if (captureScreenshots) await checkout.screenshot({ path: artifacts + "/self-checkout-mobile.png" });
    await checkout.getByRole("button", { name: "确认免费租用" }).click();
    await page.locator('#my-client-lease-2').waitFor();
    assert.equal(new URL(page.url()).pathname, "/client-market/");
    await page.locator("#my-client-lease-2").getByRole("button", {name:"进入工作区"}).click();
    await page.locator('[data-workspace-login="ready"]').waitFor();
    assert.equal(leases.at(-1).cyclePriceMinor, 0);
    assert.equal(delistRequests, 0);
    leases[2].releasedAt = 1;
    listing.ownerRental = false;
    await page.goto(baseUrl + "/client-market/?testLocale=zh-CN");
    await page.getByRole("button", {name:/^我的/, pressed:true}).waitFor();
    await page.getByRole("button", {name:/^全部 [0-9]+$/}).click();
    await page.getByRole("button", { name: "只看可租" }).click();
    await supply.getByText("Client 升级后可租用").waitFor();
    assert.equal(await supply.getByRole("button", { name: "租用", exact: true }).count(), 0);
    leases[2].releasedAt = null;
    await page.goto(baseUrl + "/client-market/?view=rentals&focus=lease-2");
    await page.waitForURL(u => u.pathname === "/client-market/" && u.searchParams.get("scope") === "mine" && u.searchParams.get("recordId") === "lease-2");
    const row = page.getByTestId("client-rental-detail");
    const enter = row.getByRole("link", { name: "进入工作区" });
    await enter.waitFor();
    assert.ok(await row.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    if (captureScreenshots) await page.screenshot({path: artifacts + "/mobile-rental.png"});
    assert.equal(await enter.getAttribute("href"), "/client-market/leases/lease-2/open");
    await page.keyboard.press("Escape");
    await page.waitForURL(u => !u.searchParams.has("recordId"));
    await page.getByTestId("client-rentals-history").waitFor();
    await page.locator("#my-client-lease-2").getByRole("button", {name:"管理租约"}).click();
    await enter.waitFor();
    await page.goBack();
    await row.waitFor({state:"hidden"});
    await page.locator('[data-record-key="lease:lease-0"]').click();
    await row.getByText("seller@example.com", {exact:false}).first().waitFor();
    assert.equal(await enter.count(), 0);
    // Personal records remain accessible when the workspace list is empty.
    hideWorkspaces = true;
    await page.goto(baseUrl + "/client-market/?scope=mine&view=catalog&testLocale=zh-CN");
    const fallback = page.getByRole("article").filter({hasText:"rent-lease-2"});
    await fallback.getByRole("button", {name:"管理租约"}).click();
    await enter.waitFor();
    await page.keyboard.press("Escape");
    await row.waitFor({state:"hidden"});
    hideWorkspaces = false;
    // A grantee can switch views without leaving Mine or exposing other
    // Shares on the same Client, including when the public row was collapsed.
    const now = new Date().toISOString();
    const ownerEmail = "seller@example.com";
    const installation = {id:"host", ownerEmail, platform:"linux", appVersion:"1.0.0", createdAt:now, lastSeenAt:now};
    const shared = {shareId:"allowed", shareName:"Allowed", installationId:"host", subdomain:"allowed",
      ownerEmail, canManage:false, canConnect:true, shareStatus:"active", isOnline:true, routeState:"active",
      appType:"codex", support:{codex:true}, createdAt:now, expiresAt:"2099-01-01T00:00:00Z",
      parallelLimit:1, tokenLimit:100, onlineRate24h:100,
      userGrants:{"buyer@example.com":{email:"buyer@example.com",role:"shareto",active:true,policy:{tokenPeriod:"day"}}}};
    await page.route("**/v1/dashboard", route => route.fulfill({json:{
      generatedAt:now, clients:[{installation, shareIds:["allowed","private"], shareCount:2}],
      shares:[shared, {...shared,shareId:"private",shareName:"Private",subdomain:"private",canConnect:false,userGrants:{}}],
      map:{countries:[]}, mapDisplay:{}, stats:{clients:1,activeShares:2,totalActiveRequests:0},
    }}));
    await page.evaluate(() => localStorage.setItem("tokenswitch_router_client_expanded_v2", "[]"));
    await page.goto(baseUrl + "/?tab=mine&testLocale=en");
    const host = page.locator("#dashboard-client-host");
    const card = page.locator('[data-share-id="allowed"]');
    const denied = page.locator('[data-share-id="private"]');
    await host.locator('[data-share-id="allowed"]').waitFor();
    await page.locator("#my-client-lease-2").getByRole("button", {name:"Manage rental"}).click();
    await page.getByTestId("client-rental-detail").getByRole("link", {name:"Open workspace"}).waitFor();
    assert.equal(new URL(page.url()).pathname, "/");
    await page.keyboard.press("Escape");
    await page.getByTestId("client-rental-detail").waitFor({state:"hidden"});
    assert.equal(await denied.count(), 0);
    const views = page.getByRole("group", {name:"View", exact:true});
    await views.getByRole("button", {name:"Share",exact:true}).click();
    await host.waitFor({state:"detached"});
    await card.waitFor();
    assert.equal(new URL(page.url()).searchParams.get("tab"), "mine");
    assert.equal(await denied.count(), 0);
    await views.getByRole("button", {name:"Client",exact:true}).click();
    await host.locator('[data-share-id="allowed"]').waitFor();
    assert.equal(new URL(page.url()).searchParams.get("tab"), "mine");
    await host.locator("[aria-expanded][aria-controls='dashboard-client-host-shares']").click();
    await card.waitFor({state:"detached"});
    await page.getByRole("textbox", {name:"Search client, share"}).fill("host");
    await card.waitFor();
    assert.equal(await denied.count(), 0);
    console.log("PASS Mine groups granted Shares under the host and switches views in place");
    listing.owned = false;
    authenticated = false;
    await page.goto(baseUrl + "/client-market/?testLocale=zh-CN&country=JP");
    await supply.getByRole("button", { name: "登录后租用" }).waitFor();
    // A lone Shop tab has no navigation purpose. Refresh belongs beside the filters.
    for (const signedIn of [false, true]) {
      authenticated = signedIn;
      for (const [market, groupName, endpoint] of [
        ["client-market", "Continent", "/v1/client-market/online/listings"],
        ["share-market", "Filter by provider type", "/v1/share-market/listings"],
        ["vouchers", "Card value", "/v1/public/voucher-listings"],
      ]) {
        const voucher = market === "vouchers";
        await page.goto(baseUrl + "/" + market + "/?testLocale=en&scope=all");
        const filters = page.getByRole(voucher ? "tablist" : "group", { name: groupName, exact: true });
        await filters.waitFor();
        assert.equal(await page.getByRole("tab", { name: "Shop", exact: true }).count(), Number(signedIn && voucher));
        assert.equal(await page.getByRole("link", { name: "My rentals" }).count(), 0);
        const refresh = page.getByRole("button", { name: voucher ? "Refresh" : "Reload", exact: true });
        await refresh.waitFor();
        for (const width of [320, 768, 1440]) {
          await page.setViewportSize({width, height: 900});
          const row = await filters.boundingBox(), button = await refresh.boundingBox();
          assert.ok(Math.abs(row.y + row.height / 2 - button.y - button.height / 2) < 4, market + " at " + width);
          assert.ok(button.x + button.width <= width);
        }
        await Promise.all([page.waitForRequest(req => new URL(req.url()).pathname === endpoint), refresh.click()]);
      }
    }
    canSell = true;
    for (const market of ["share-market", "client-market"]) {
      await page.goto(baseUrl + "/" + market + "/?testLocale=en&scope=all");
      await page.getByRole("tab", { name: "Selling", exact: true }).waitFor();
      assert.equal(await page.getByRole("tab", { name: "Shop", exact: true }).count(), 1);
    }
    console.log("PASS market tabs, filter-row refresh and guest layouts");
    hideWorkspaces = true;
    listing.aiReach = { claude: { state: "blocked", checkedAt: Math.floor(Date.now() / 1000) } };
    const browse = baseUrl + "/client-market/?testLocale=en&scope=all";
    const guestRent = { name: "Sign in to rent", exact: true };
    const login = page.getByRole("dialog", { name: "Sign in", exact: true });
    for (const drawer of [false, true]) {
      authenticated = false;
      await page.setViewportSize({ width: drawer ? 1360 : 360, height: 800 });
      await page.goto(browse);
      await page.getByText(/in your chosen region.*your own Claude/).waitFor();
      await page.getByRole("link", { name: "Pay as you go on Token Market" }).waitFor();
      if (!drawer) {
        await supply.getByRole("button", guestRent).click();
        await login.waitFor();
        await page.keyboard.press("Escape");
        await login.waitFor({ state: "hidden" });
        await page.reload();
        await supply.waitFor();
        assert.equal(await checkout.count(), 0);
      } else {
        await supply.getByRole("button", { name: listing.label }).click();
      }
      await (drawer ? checkout : supply).getByRole("button", guestRent).click();
      await login.getByRole("button", { name: "Password", exact: true }).click();
      await login.locator('input[type="email"]').fill("buyer@example.com");
      await login.locator('input[autocomplete="current-password"]').fill("test-password");
      await login.locator('button[type="submit"]').click();
      await login.waitFor({ state: "hidden" });
      await checkout.getByText("Which account will you add?").waitFor();
      await checkout.getByRole("heading", { name: listing.label }).waitFor();
      for (const name of ["rent", "focus"]) assert.equal(new URL(page.url()).searchParams.has(name), false);
      await plan.check();
      await checkout.getByRole("button", { name: "Show machines that can connect" }).click();
      await checkout.waitFor({ state: "hidden" });
      assert.equal(new URL(page.url()).searchParams.get("claude"), "1");
    }
    listing.buyerAction = "request_access";
    await page.evaluate(() => localStorage.removeItem("tokenswitch.client-market.account"));
    await page.goto(browse);
    await supply.getByRole("button", { name: "Request rental" }).click();
    await checkout.getByText(/Once approved, you can try it free for 72 hr/).waitFor();
    assert.equal(await checkout.locator('input[type="radio"]:checked').count(), 0);
    const request = page.waitForRequest(req => req.url().endsWith("/v1/market-access/requests") && req.method() === "POST");
    await checkout.getByRole("button", { name: "Request access" }).click();
    assert.deepEqual((await request).postDataJSON(), { targetKind: "client_host", targetId: listing.installationId });
    await checkout.waitFor({ state: "hidden" });
    assert.equal(retiredMoneyRequests, 0);
    console.log(
      "PASS checkout in both languages, renewal terms, in-place funding, expiry, retry and receipt focus",
    );
    assert.deepEqual(errors, []);
    console.log("free checkout passed; no browser exceptions");
    console.log(captureScreenshots ? `Screenshots: ${artifacts}` : "DOM and interaction checks only; no screenshots");
  } finally {
    await browser.close();
    if (server) await new Promise((done) => server.close(done));
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
