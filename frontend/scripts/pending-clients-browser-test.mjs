// Run after npm run build. The exported Router UI only sees browser-local fixtures.
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";

const origin = "https://router.test";
const output = new URL("../out/", import.meta.url);
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
try {
  const page = await browser.newPage({ locale: "zh-CN", viewport: { width: 1280, height: 900 } });
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(12000);
  const pending = ["lima", "tokyo", "a".repeat(63), "berlin"].map((subdomain, i) => ({
    installationId: "test-" + i, subdomain, online: i !== 1, createdAt: Date.now() - i * 86400000,
  }));
  let items = pending;
  const otherItems = [{ ...pending[0], installationId: "test-other", subdomain: "other-host" }];
  await page.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", "zh-CN");
    localStorage.setItem("tokenswitch_router_home_map_collapsed_v1", "true");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
      email: "owner@example.test", loginEpoch: "owner", accessToken: "test-owner", authDeviceId: "test",
      privateKey: "fixture", publicKey: "fixture", expiresAt: new Date(Date.now() + 3600000).toISOString(),
    }));
  });
  await installFinancialBrowserIdentity(page);
  await page.route("**/*", async route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    const path = url.pathname;
    if (path === "/v1/ui/context") return route.fulfill({ json: { mode: "router" } });
    if (path === "/v1/auth/accounts") return route.fulfill({ json: { revision: "1", accounts: [] } });
    if (path === "/v1/me/share-favorites") return route.fulfill({ json: { shareIds: [] } });
    if (path === "/v1/client-market/online/leases") return route.fulfill({ json: { leases: [] } });
    if (path === "/v1/share-market/listings") return route.fulfill({ json: { listings: [] } });
    if (path === "/v1/market-guide") return route.fulfill({ json: { families: [] } });
    if (path === "/v1/chat/rooms") return route.fulfill({ json: { rooms: [] } });
    if (path === "/v1/announcement") return route.fulfill({ json: { enabled: false, revision: "1", contentEn: "", contentZhCn: "" } });
    if (path === "/v1/federation/directory") return route.fulfill({ json: { version: 1, regions: [] } });
    if (path === "/v1/notifications") return route.fulfill({ json: { items: [], nextCursor: null, unread: 0 } });
    const account = /^Bearer test-(owner|other)$/.exec(route.request().headers().authorization ?? "")?.[1];
    if (path === "/v1/auth/session/me") return route.fulfill({ json: account ? {
      authenticated: true, isAdmin: account === "other", user: { id: account, email: account + "@example.test" },
    } : { authenticated: false, isAdmin: false } });
    const claims = account === "owner" ? items : account === "other" ? otherItems : [];
    if (path === "/v1/dashboard") return route.fulfill({ json: {
      generatedAt: new Date().toISOString(), clients: [], shares: [],
      pendingClients: claims.length ? claims : undefined,
      stats: { clients: 0, activeShares: 0, totalActiveRequests: 0 }, map: { countries: [] },
      mapDisplay: { showFlows: false, showHeat: false, viewport: { visibleStartPx: 0 }, revision: "test" },
    } });
    if (path.startsWith("/v1/")) return route.fulfill({ json: { items: [] } });
    const asset = new URL(path.slice(1) + (path.endsWith("/") ? "index.html" : ""), output);
    if (!asset.href.startsWith(output.href)) return route.abort();
    return route.fulfill({ path: fileURLToPath(asset) }).catch(() => route.abort());
  });
  await page.goto(origin);
  const panel = page.locator('section[aria-labelledby="pending-clients-title"]');
  const rows = panel.getByRole("listitem");
  await panel.getByText("等待连接").waitFor();
  assert.equal(await rows.count(), 4);
  const first = rows.first();
  assert.equal(await first.getByRole("link", {name: /验证并认领/}).getAttribute("href"), "/client-login/?id=test-0&client=lima&claim=1");
  assert.equal(await rows.nth(1).getByRole("link").getAttribute("href"), "/client-login/?id=test-1&client=tokyo&claim=1&reject=1");
  assert.ok(await rows.nth(1).getByRole("button", { name: "验证并认领" }).isDisabled());
  const tab = page.getByRole("button", {name: /^重连中 · 0/});
  await tab.waitFor();
  const box = await panel.boundingBox();
  assert.ok(box.y + box.height <= (await tab.boundingBox()).y);
  await tab.click();
  for (const scope of [/^收藏/, /^我的/, /^全部\s*0$/]) {
    const button = page.getByRole("button", { name: scope });
    await button.click();
    await page.locator('button[aria-pressed="true"]').filter({hasText: scope}).first().waitFor();
    assert.equal(await rows.count(), 4);
  }
  await page.getByRole("button", {name: "Client", exact: true}).first().click();
  await page.locator('main input[placeholder]').first().fill("no-such-client");
  assert.equal(await rows.count(), 4);
  await page.setViewportSize({ width: 375, height: 800 });
  assert.ok(await panel.evaluate(node => node.scrollWidth <= node.clientWidth));
  items = [];
  await panel.waitFor({ state: "detached" });
  items = pending.slice(0, 1);
  await first.waitFor();
  assert.equal(await rows.count(), 1);
  const switchAccount = account => page.evaluate(id => {
    const key = "tokenswitch_router_auth_v2";
    const auth = JSON.parse(localStorage.getItem(key));
    localStorage.setItem(key, JSON.stringify({
      ...auth, email: id && id + "@example.test", loginEpoch: id, accessToken: id && "test-" + id,
    }));
    window.dispatchEvent(new Event("router-auth-changed"));
  }, account);
  await switchAccount("other");
  await panel.getByRole("link", { name: "验证并认领 other-host" }).waitFor();
  assert.equal(await rows.count(), 1);
  assert.doesNotMatch(await panel.innerText(), /lima/);
  await switchAccount("owner");
  await panel.getByRole("link", { name: "验证并认领 lima" }).waitFor();
  assert.doesNotMatch(await panel.innerText(), /other-host/);
  await switchAccount(null);
  await panel.waitFor({ state: "detached" });
  await tab.waitFor();
  assert.equal(await panel.count(), 0);
  assert.deepEqual(errors, []);
  console.log("Pending Client visibility, sign-in links, refresh and account isolation passed");
} finally {
  await browser.close();
}
