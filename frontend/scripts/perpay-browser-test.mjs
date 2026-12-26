// Local static export and synthetic HTTP responses only. No merchant requests.
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { financeSettingsSchema, installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";
import { serveWalletExport } from "./serve-wallet-export.mjs";

const { server, baseUrl } = await serveWalletExport();
let browser, page;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", headless: true, args: ["--no-sandbox"] });
  const context = await browser.newContext({ viewport: { width: 375, height: 860 } });
  page = await context.newPage();
  page.on("pageerror", err => console.error(err.message));
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", "en");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
      authDeviceId: "buyer", accessToken: "perpay-test", expiresAt: "2099-01-01T00:00:00Z",
    }));
  });
  await installFinancialBrowserIdentity(page);
  const origin = "https://pay.example.org";
  const checkout = origin + "/checkout/pct1_" + "q".repeat(43);
  const expiresAt = new Date(Date.now() + 300_000).toISOString();
  const channel = { id: "pp", displayName: "Alipay", gatewayKind: "perpay", methodCategory: "alipay", orderMode: "cashier", methods: [],
    minCreditMinor: 500, maxCreditMinor: 100000, minTopupMinor: 500, maxTopupMinor: 100000,
    maintenanceFeeBps: 500, policyVersion: 1, channelRevision: 1, channelSettingsVersion: 1 };
  const order = { id: "topup", status: "pending", amountMinor: 1000, creditAmountMinor: 950, platformFeeMinor: 50, checkoutUrl: null,
    buyerAbandonedAt: null, channelId: "pp", createdAt: new Date().toISOString(), buyerView: { state: "awaiting_payment", canPay: true, canClose: true, payUntil: expiresAt },
    perpay: { expiresAt, cnyAmountFen: 7200, receivedFen: null, review: false } };
  let active = false, unsafe = false, visits = 0, preflights = 0;
  const writes = [];
  const keys = new Set();
  let configured = false, credited = false, recorded = false, reversed = false, ownerAccess = true;
  const queries = [];
  await context.route("**/*", async route => {
    const req = route.request();
    const url = new URL(req.url()), path = url.pathname;
    if (url.href === checkout) {
      visits++;
      assert.equal(req.headers().referer?.includes("topup=") ?? false, false);
      return route.fulfill({ contentType: "text/html", body: "<title>Alipay</title>" });
    }
    if (url.origin !== baseUrl) return route.abort();
    if (!path.startsWith("/v1/")) return route.continue();
    const send = (json, status = 200) => route.fulfill({ json, status });
    if (path === "/v1/map-display") return send({ showFlows: true, showHeat: true, viewport: { visibleStartPx: 90 }, revision: "1" });
    if (path === "/v1/ui/context") return send({ mode: "router" });
    if (path === "/v1/auth/session/me") return send({ authenticated: true, isAdmin: true, canManageFinance: ownerAccess, user: { id: "buyer", email: "buyer@example.invalid" } });
    if (path === "/v1/market-wallet") return send({ assetCode: "USD", availableUnits: "0", postedUnits: "0", heldUnits: "0", mode: "enabled", canTopup: true, version: 1 });
    if (path === "/v1/market-wallet/channels") return send([channel]);
    if (path === "/v1/market-wallet/topup-quotes") {
      const { amountMinor } = req.postDataJSON();
      const feeMinor = Math.round(amountMinor * 0.05);
      return send({ ...channel, id: "q" + amountMinor, payMinor: amountMinor, feeBps: 500, feeMinor, creditMinor: amountMinor - feeMinor,
        cnyAmountFen: Math.round(amountMinor * 7.2), rateMicros: 7200000, rateSourceTimestamp: 1800000000, expiresAt });
    }
    if (path === "/v1/market-wallet/topups") {
      if (req.method() === "GET") return send({ items: active ? [order] : [], nextCursor: null });
      const input = req.postDataJSON();
      assert.ok(req.headers()["x-router-request-signature"]);
      keys.add(req.headers()["idempotency-key"]);
      assert.equal(input.tokenId, undefined);
      if (input.amountMinor === 2000) return send({ code: "PERPAY_AMOUNT_BUSY", message: "busy", details: { retryAfterSeconds: 60 } }, 503);
      assert.equal(input.amountMinor, 1000);
      active = true;
      return send(order);
    }
    if (path === "/v1/market-wallet/topups/topup") return send(order);
    if (path.endsWith("/gateway-status")) {
      preflights++;
      return send({ gatewayStatus: "OPEN", canPay: true, payabilityReason: "payable", serverNow: new Date().toISOString(),
        checkoutOrigin: origin, checkoutUrl: unsafe ? checkout + "?bad" : checkout, expiresAt });
    }
    if (path === "/v1/admin/settings") return send({ schema: financeSettingsSchema, revision: "1", generatedAt: new Date().toISOString(), values: [], envPath: "/tmp/test", pendingRestartKeys: [], unrecognizedKeys: [] });
    if (path.startsWith("/v1/admin/market-perpay")) {
      if (req.method() !== "GET") {
        assert.ok(req.headers()["x-router-request-signature"]);
        const input = req.postDataJSON();
        writes.push(input);
        configured = true;
        if (input.action === "credit" && !input.dryRun) credited = true;
        if (input.action === "refund" && !input.dryRun) recorded = true;
        if (input.action === "reverse") {
          if (!input.dryRun) reversed = true;
          return send({ principalMinor: 950, feeMinor: 50, fromWalletMinor: 700, shortfallMinor: 250 });
        }
        return send({ ready: true });
      }
      queries.push(url.searchParams.get("order"));
      return send({ routerOrigin: "https://router.example.org", channel: configured ? { ...channel, version: 3, currentRevision: 2, rolloutState: writes.some(item => item.mode === "canary") ? "canary" : "off", verifiedLiveTopupsCurrentRevision: 0, webhookVerified: true } : null,
        config: configured ? { origin, siteId: "site", clientId: "merchant", webhookKeyId: "webhook" } : null,
        health: { due: 2, oldestSeconds: 5, lastLookupMs: 30, rejected: 1, sourceAgeSeconds: 3600, fetchedAgeSeconds: 300, fxReady: true },
        stats: { requests: 1, busy: 0, unknown: 0, review: 1 },
        orders: configured ? [{ ...order, gatewayId: "pay-demo", journalId: credited ? "journal-demo" : null,
          basis: "MANUAL", checkout: "CLOSED", refund: "NONE", checkedAt: new Date().toISOString(), status: credited ? "credited" : "review_required", review: recorded && !reversed ? "perpay_external_refund" : credited ? null : "perpay_manual",
          refundRef: recorded && !reversed ? "test-refund-123" : null, refundMinor: recorded && !reversed ? 1000 : null, payment: "CONFIRMED", version: 3, merchantNo: "router-demo",
          payMinor: 1000, creditMinor: 950, availableMinor: credited && !reversed ? 700 : 0, failures: 0, notifiedVersion: 3, cnyFen: 7200, payableFen: 7200, receivedFen: 7199, reversedMinor: reversed ? 1000 : 0, rateMicros: 7200000, userId: "buyer" }] : [] });
    }
    if (path === "/v1/admin/market-finance/readiness") return send({ mode: "enabled", paymentChannelBlockers: [] });
    if (path === "/v1/admin/market-finance/topups") return send({ items: [], nextCursor: null });
    if (path.startsWith("/v1/admin/")) return send([]);
    return send({ items: [], nextCursor: null });
  });
  await page.goto(baseUrl + "/account/wallet/");
  await page.locator("#market-wallet-topup-amount").fill("20");
  const pay = page.getByRole("button", { name: "Pay ¥144.00 with Alipay" });
  await pay.waitFor();
  await page.getByText(/1 USD = 7.2 CNY/).waitFor();
  assert.match(await page.locator("#market-wallet-topup-amount-help").innerText(), /\$19\.00/);
  for (const width of [320, 375, 768]) {
    await page.setViewportSize({ width, height: 860 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
  }
  await pay.click();
  await page.getByText(/All collection accounts are busy/).waitFor();
  assert.ok(await page.getByRole("button", { name: /Retry in/ }).isDisabled());
  await page.locator("#market-wallet-topup-amount").fill("10");
  const opened = context.waitForEvent("page");
  await page.getByRole("button", { name: "Pay ¥72.00 with Alipay" }).click();
  const popup = await opened;
  await popup.waitForURL(checkout, { timeout: 12000 });
  assert.equal(keys.size, 2);
  assert.equal(visits, 1);
  await popup.close();
  unsafe = true;
  await page.goto(baseUrl + "/wallet-checkout/?topup=topup");
  await page.getByText(/cannot be safely opened for payment/i).waitFor();
  assert.equal(visits, 1);
  assert.equal(preflights, 2);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto(baseUrl + "/settings/?section=payment_channels");
  const owner = page.locator("section").filter({ has: page.getByRole("heading", { name: "Alipay via PerPay" }) }).last();
  for (const [key, value] of Object.entries({ origin, siteId: "site", clientId: "merchant", webhookKeyId: "webhook", apiSecret: "A".repeat(43), webhookSecret: "B".repeat(43) })) {
    await owner.locator('input[name="' + key + '"]').fill(value);
  }
  await owner.getByRole("button", { name: "Verify and save" }).click();
  await owner.getByText(/Credentials verified and saved/).waitFor();
  assert.equal(writes[0].expectedVersion, 0);
  assert.ok(await owner.getByRole("button", { name: "Live", exact: true }).isDisabled());
  await owner.getByRole("button", { name: "Owner only" }).click();
  await page.waitForFunction(() => document.body.innerText.includes("Check the latest status below"));
  assert.deepEqual(writes[1], { mode: "canary", expectedVersion: 3 });
  await owner.getByText(/Rate published 60 min ago/).waitFor();
  await owner.locator("summary").click();
  await owner.getByText(/Difference −¥0.01/).waitFor();
  await owner.getByRole("button", { name: "Approve credit" }).click();
  await owner.locator('input[name="evidence"]').fill("test-payment-123");
  await owner.locator('input[name="reason"]').fill("difference");
  await owner.getByRole("checkbox", { name: /original bank record/ }).check();
  await owner.getByRole("button", { name: "Preview" }).click();
  await owner.getByRole("button", { name: "Confirm decision" }).waitFor();
  assert.equal(writes[2].dryRun, true);
  assert.equal(writes[2].expectedReceivedFen, 7199);
  assert.equal(writes[2].unassignedConfirmed, true);
  const press = async (name) => owner.getByRole("button", { name, exact: true }).click();
  await press("Confirm decision");
  await press("Record external refund");
  await owner.locator('input[name="evidence"]').fill("test-refund-123");
  await owner.locator('input[name="reason"]').fill("buyer_refund");
  await press("Preview");
  assert.equal(recorded, false);
  await press("Confirm decision");
  await press("Preview wallet reversal");
  assert.equal(writes[5].action, "refund");
  assert.equal(writes[5].amountMinor, 1000);
  assert.equal(await owner.locator('input[name="evidence"]').inputValue(), "test-refund-123");
  assert.equal(await owner.locator('input[name="amount"]').isEditable(), false);
  await owner.locator('input[name="reason"]').fill("buyer_refund");
  await press("Preview");
  await owner.getByText(/Shortfall .*2.50/).waitFor();
  assert.equal(reversed, false);
  await press("Confirm decision");
  await owner.getByRole("button", { name: "Preview wallet reversal" }).waitFor({ state: "hidden" });
  assert.equal(writes[7].action, "reverse");
  assert.equal(writes[7].expectedShortfallMinor, 250);
  assert.equal(writes[7].dryRun, false);
  assert.equal(reversed, true);
  await page.setViewportSize({ width: 375, height: 900 });
  await page.goto(baseUrl + "/settings/?section=payment_channels&perpayOrder=topup#perpay");
  await owner.getByText(/Difference −¥0.01/).waitFor();
  assert.equal(queries.at(-1), "topup");
  assert.ok(await owner.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  const beforeRoleChange = queries.length;
  ownerAccess = false;
  await page.goto(baseUrl + "/settings/?section=payment_channels");
  await page.waitForLoadState("networkidle");
  assert.equal(await owner.count(), 0);
  assert.equal(queries.length, beforeRoleChange);
  assert.deepEqual(errors, []);
  console.log("PerPay checkout, exact-price refusal, preflight, safe redirect and signed Owner credit, refund and reversal passed");
} catch (err) {
  if (page) console.error((await page.locator("body").innerText({ timeout: 2000 })).slice(-1200));
  throw err;
} finally {
  await browser?.close();
  server.close();
}
