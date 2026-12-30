// Local exported dashboard, synthetic suppliers and an intercepted admin API.
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { financeSettingsSchema, installFinancialBrowserIdentity } from "./financial-browser-fixture.mjs";
import { serveWalletExport } from "./serve-wallet-export.mjs";

const rates = { input: 300000, output: 1200000, cacheRead: 1, cacheWrite5m: 0, cacheWrite1h: null };
const suggestion = { priceKey: "deepseek/flash", displayName: "DeepSeek Flash", ratesMicrosPer1m: rates };
const alternate = { ...suggestion, priceKey: "tencent/flash", displayName: "Tencent Flash" };
const model = "deepseek-" + "v4".repeat(55) + "-sg";
const unpriced = {
  model, displayName: "Flash SG", status: "unpriced", requests7d: 122, priceKey: null, ratesMicrosPer1m: null,
  settingRevision: null, suggestion, quotaConflict: false, anchorMissing: false,
};
const auto = { ...unpriced, status: "auto", suggestion: null, priceKey: "test/auto", ratesMicrosPer1m: rates };
let current = unpriced;
const supplier = "codebuddy_oauth";
const group = {
  supplier, providerType: "codebuddy_oauth", familyId: "family.codebuddy_oauth",
  listFetchedAtMs: 1798000000000, listStale: true,
};
const empty = { ...group, supplier: "workbuddy_oauth", providerType: "workbuddy_oauth", familyId: "family.workbuddy_oauth", listStale: false, listFetchedAtMs: null, models: [] };
const others = Array.from({ length: 30 }, (_, n) => ({
  ...auto, model: `regular-${n}`, displayName: null, requests7d: 300 + n,
}));
let reads = 0, conflict = false;
const writes = [], searches = [], errors = [];
const { server, baseUrl } = await serveWalletExport();
let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
  const page = await browser.newPage({ viewport: { width: 375, height: 812 } });
  page.setDefaultTimeout(12000);
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", "zh-CN");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
      authDeviceId: "owner", accessToken: "fixture", expiresAt: "2099-01-01T00:00:00Z",
    }));
  });
  await installFinancialBrowserIdentity(page);
  await page.route("**/*", route => {
    const request = route.request();
    const url = new URL(request.url()), path = url.pathname;
    if (url.origin !== baseUrl) return route.abort();
    if (!path.startsWith("/v1/")) return route.continue();
    const send = (json, status = 200) => route.fulfill({ json, status });
    if (path === "/v1/ui/context") return send({ mode: "router" });
    if (path === "/v1/auth/session/me") return send({ authenticated: true, isAdmin: true, user: { id: "owner", email: "owner@example.test" } });
    if (path === "/v1/map-display") return send({ showFlows: true, showHeat: true, viewport: { visibleStartPx: 90 }, revision: "1" });
    if (path === "/v1/admin/settings") return send({ schema: financeSettingsSchema, revision: "1", generatedAt: new Date().toISOString(),
      values: [], envPath: "/tmp/test", pendingRestartKeys: [], unrecognizedKeys: [] });
    if (path === "/v1/admin/model-prices") return send({ models: [], total: 0, priced: 0, unpriced: 0, adminOverrides: 0, pricingRevision: "a" });
    if (path === "/v1/admin/resource-prices") return send({ revision: 1, settings: { models: {}, exactAliases: {} } });
    if (path === "/v1/admin/price-entries") {
      searches.push(Object.fromEntries(url.searchParams));
      return send({ entries: url.searchParams.get("q") === "tencent flash" ? [alternate] : [suggestion] });
    }
    if (path !== "/v1/admin/supplier-model-prices") return send({ items: [] });
    if (request.method() === "GET") return send({ revision: String(++reads), suppliers: [empty, { ...group, models: [...others, current] }] });
    const input = request.postDataJSON();
    writes.push([request.method(), input]);
    if (conflict) {
      conflict = false;
      current = { ...current, settingRevision: 8, anchorMissing: true, quotaConflict: true };
      return send({ message: "conflict" }, 409);
    }
    current = request.method() === "DELETE" ? auto : {
      ...current, settingRevision: (current.settingRevision ?? 0) + 1, suggestion: null, anchorMissing: false,
      status: input.kind === "anchor" ? "anchored" : "manual", priceKey: input.priceKey ?? null,
      ratesMicrosPer1m: input.rates ? { ...rates, input: 0, output: 0, cacheRead: 0 } : rates,
    };
    return send(current);
  });

  const button = (parent, name) => parent.getByRole("button", { name, exact: true });
  const panel = page.getByRole("region", { name: "按供应商" });
  const rows = panel.getByRole("listitem");
  const row = rows.filter({ hasText: model });
  const dialog = page.getByRole("dialog", { name: "配置模型价格" });
  const search = panel.getByPlaceholder("搜索模型名或显示名");
  const settings = baseUrl + "/settings/?section=model_prices";
  await page.goto(settings);
  await row.getByText("建议：锚定到 DeepSeek Flash（$0.30 / $1.20）").waitFor();
  assert.equal(await rows.count(), 25);
  assert.match(await rows.first().innerText(), /Flash SG/);
  assert.equal(await row.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").length), 1);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  await button(panel, "下一页").click();
  await rows.getByText("regular-0", { exact: true }).waitFor();
  assert.equal(await rows.count(), 6);
  await search.fill("FLASH sg");
  await row.waitFor();
  assert.equal(await rows.count(), 1);
  await panel.getByRole("button", { name: /WorkBuddy/ }).click();
  await panel.getByText(/还没收到完整模型列表/).waitFor();
  await panel.getByText("没有符合条件的模型。").waitFor();
  await panel.getByRole("button", { name: /CodeBuddy/ }).click();
  await panel.getByText(/上次获取时间/).waitFor();
  await button(row, "采用").click();
  await row.getByText("锚定 → deepseek/flash").waitFor();
  assert.deepEqual(writes, [["PUT", { supplier, model, expectedRevision: null, kind: "anchor", priceKey: suggestion.priceKey }]]);

  await page.setViewportSize({ width: 1440, height: 960 });
  assert.equal(await row.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").length), 5);
  await button(row, "编辑").click();
  await dialog.getByPlaceholder("搜索 LiteLLM 模型").fill("tencent flash");
  await dialog.getByRole("button", { name: /Tencent Flash/ }).click();
  assert.deepEqual(searches.at(-1), { q: "tencent flash", limit: "20" });
  await dialog.getByText(/锚定到 tencent\/flash/).waitFor();
  await button(dialog, "保存").click();
  await row.getByText("锚定 → tencent/flash").waitFor();
  assert.deepEqual(writes.at(-1), ["PUT", { supplier, model, expectedRevision: 1, kind: "anchor", priceKey: alternate.priceKey }]);

  await button(row, "编辑").click();
  await button(dialog, "手动填价").click();
  const fields = dialog.locator('input[inputmode="decimal"]');
  await fields.first().waitFor();
  for (const viewport of [{ width: 390, height: 844 }, page.viewportSize()]) {
    await page.setViewportSize(viewport);
    assert.ok(await fields.evaluateAll(inputs => {
      const body = inputs[0].closest(".modal__body");
      const right = body.getBoundingClientRect().left + body.clientWidth;
      return inputs.every(input => input.getBoundingClientRect().right <= right + 1);
    }), `manual price input exceeds dialog content at ${viewport.width}px`);
  }
  for (let n = 0; n < 4; n++) await fields.nth(n).fill("0");
  await fields.nth(4).fill("-1");
  assert.ok(await button(dialog, "保存").isDisabled());
  await fields.nth(4).fill("");
  const before = reads;
  conflict = true;
  await button(dialog, "保存").click();
  await dialog.getByText(/其他人已修改/).waitFor();
  assert.equal(reads, before + 1);
  const manual = { supplier, model, expectedRevision: 2, kind: "manual",
    rates: { inputUsdPer1m: "0", outputUsdPer1m: "0", cacheReadUsdPer1m: "0", cacheWrite5mUsdPer1m: "0" } };
  assert.equal(writes.length, 3);
  assert.deepEqual(writes.at(-1), ["PUT", manual]);
  assert.deepEqual(await fields.evaluateAll(nodes => nodes.map(el => el.value)), ["0", "0", "0", "0", ""]);
  await button(dialog, "保存").click();
  await row.getByText("手动", { exact: true }).waitFor();
  await row.getByText(/每日额度按较高的价格计算/).waitFor();
  assert.deepEqual(writes.at(-1), ["PUT", { ...manual, expectedRevision: 8 }]);
  await button(row, "恢复自动").click();
  await button(page.getByRole("alertdialog"), "恢复自动").click();
  await row.getByTitle("test/auto").waitFor();
  assert.deepEqual(writes.at(-1), ["DELETE", { supplier, model, expectedRevision: 9 }]);

  await button(page, "全部模型").click();
  await button(page, "新增模型").waitFor();
  await page.reload();
  await button(page, "新增模型").waitFor();
  current = unpriced;
  await page.goto(settings + "&supplier=codebuddy_oauth&status=unpriced");
  await row.waitFor();
  assert.equal(await rows.count(), 1);
  assert.equal(await panel.getByRole("button", { name: /CodeBuddy/ }).getAttribute("aria-pressed"), "true");
  assert.equal(new URL(page.url()).search, "");
  await page.goto(settings + "&supplier=codex_oauth");
  await row.waitFor();
  const allSuppliers = panel.getByRole("group", { name: "供应商" }).getByRole("button", { name: /^全部/ });
  assert.deepEqual([await allSuppliers.getAttribute("aria-pressed"), await rows.count()], ["true", 25]);
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  server.close();
}
