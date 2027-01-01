import assert from "node:assert/strict";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { readFile } from "node:fs/promises";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";
import { build } from "esbuild";
import { chromium } from "playwright";

// Real component interaction, with local protocol fixtures; never calls an upstream.
const root = fileURLToPath(new URL("../", import.meta.url));
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider, useLocaleText } from "@/components/i18n/locale-provider";
import { ClientBoard } from "@/components/dashboard/client-board";
import { DashboardDataProvider } from "@/components/dashboard/dashboard-data";
import { DashboardFocusProvider } from "@/components/dashboard/dashboard-focus";
import { DashboardViewStateProvider } from "@/components/dashboard/dashboard-view-state";
import { OperationVerificationProvider } from "@/components/dashboard/operation-verification";
import { ResourcePricesEditor } from "@/components/settings/resource-prices-editor";
import { GrantCapabilityFields } from "@/components/dashboard/share-edit/grant-capability-fields";
import { ShareRequestMetering } from "@/components/dashboard/share-request-metering";
import { changedShareSettings } from "@/lib/share-settings";
import { reviewGrantCapabilities } from "@/lib/share-grant-capabilities";
import { useGrantCapabilityConfirm } from "@/lib/grant-capability-confirm";

const email = "a@example.com";
const op = "tool.web_search";
const saved = {
  [email]: { email, role: "shareto", active: true, revision: 2, policy: { tokenLimit: 1000000, allowedOperations: [] } },
  "b@example.com": { email: "b@example.com", role: "shareto", active: true, revision: 6, policy: { tokenLimit: 1000000, allowedOperations: [] } },
};
let situation = "normal";
let imagesPriced = false;
async function preview(shareId, input) {
  if (situation === "offline" || situation === "offlineSaved") throw new Error("Unreachable");
  return {
    displayVersion: 3, shareId, subject: input.subject, configRevision: input.expectedConfigRevision, ready: true, unavailable: false,
    rows: situation === "images" ? ["image.generate", "image.edit"].map(operation => ({
      operation, available:true,selected:false,needsReconfirm:false,usdAvailable:imagesPriced,
      codexBilling:["claude","codex"].map(app=>({app,binding:"a".repeat(64),routes:[],
        status:imagesPriced ? "ready" : "price", boundedDefaults:imagesPriced})),
    })) : situation === "usd" ? [
      {operation: op, available: true, selected: false, needsReconfirm: false, usdAvailable: true,
        codexBilling: [{app:"codex",binding:"a".repeat(64),status:"ready",boundedDefaults:true,routes:["gpt-6.2-sol · http"]}]},
      {operation:"tool.file_search",available:true,selected:false,needsReconfirm:false,usdAvailable:false,
        codexBilling:[{app:"codex",binding:"b".repeat(64),status:"price",storeScope:"c".repeat(32),routes:[]}]},
      {operation:"tool.code_execution",available:true,selected:false,needsReconfirm:false,usdAvailable:false,
        codexBilling:[{app:"codex",binding:"d".repeat(64),status:"container",routes:[]}]},
    ] : situation === "empty" ? [] : [{operation: op, available: situation !== "gone", selected: situation === "changed" || situation === "gone", needsReconfirm: situation === "changed"}],
    requiredAcknowledgements: Object.keys(input.grantCapabilityEdits).map(scope => ({scope, operation: op, condition: "gap:" + scope})),
    previewCredential: "test-ticket", expiresAt: Date.now() + 60000,
  };
}
const meter = async (_shareId, requestId) => [
  {requestId, attempt: 1, chargeMode:"estimate",settledPicos:"0",meteringStatus:"observed",unpricedReason:"model_unpriced",operations:[],dimensions:[],pricingRevision:"f".repeat(64)},
  {requestId, attempt: 2, chargeMode:"debited",settledPicos:"1",meteringStatus:"observed",operations:[op],dimensions:[]},
  {requestId, attempt: 3, chargeMode:"debited",settledPicos:"30000000000",grossPicos:"200000000000",
    absorbedPicos:"170000000000",fallbackPicos:"10000000000",meteringStatus:"conservative",operations:[op],dimensions:[]},
];
function Harness() {
  const { t } = useLocaleText();
  const confirmation = useGrantCapabilityConfirm({
    title: t("dashboard.grantCapability.confirmTitle"),
    confirm: t("dashboard.grantCapability.confirmAction"),
    cancel: t("common.cancel"),
  });
  const [revision,setRevision] = React.useState(1);
  const [tariff,setTariff] = React.useState("old");
  window.changePrices = (ready, next) => {
    imagesPriced = ready;
    if (next) setTariff(next);
  };
  const [selected,setSelected] = React.useState([]);
  const [reconfirm,setReconfirm] = React.useState([]);
  window.loadScenario = name => {
    situation = name;
    setSelected(name === "changed" || name === "gone" || name === "offlineSaved" ? [op] : []);
    setReconfirm([]);
    setRevision(current => current + 1);
  };
  return <main className="mx-auto grid max-w-lg gap-4 p-4">
    <GrantCapabilityFields shareId="share" revision={revision} email={email} request={preview}
      selected={selected} reconfirm={reconfirm} activePricingRevision={tariff}
      quota={situation === "usd" || situation === "images" ? "usd" : "tokens"} zh={false} onChange={setSelected}
      onReconfirm={operation => setReconfirm([operation])} />
    <button type="button" onClick={async () => {
      const draft = {...saved, [email]: {...saved[email], reconfirmOperations: reconfirm,policy:{...saved[email].policy,allowedOperations:selected}}};
      const patch = changedShareSettings({userGrants:draft},{userGrants:saved},{},{},true);
      const proof = await reviewGrantCapabilities(preview,"share",revision,patch,false,confirmation.confirm);
      if (proof) window.saved = {...patch,capabilityConsent:proof};
    }}>Save</button>
    {confirmation.dialog}
    <ShareRequestMetering requestId="one" shareId="share" load={meter} zh={false} />
  </main>;
}
function DrawerHarness() {
  const share = {
    shareId: "share", subdomain: "mobile-" + "w".repeat(50), description: "A long description " + "x".repeat(55),
    userGrants: saved, shareName: "Fixture", appType: "codex", support: {codex: true}, bindings: {codex: "p"},
    routeState: "active", isOnline: true, shareStatus: "active", createdAt: "2026-01-01T00:00:00Z",
    tokenLimit: 0, parallelLimit: 1, tokensUsed: 0, activeRequests: 0, recentRequests: [],
  };
  return <DashboardDataProvider enabled={false}>
    <DashboardFocusProvider data={null}>
      <DashboardViewStateProvider>
        <OperationVerificationProvider data={null}>
          <ClientBoard clients={[]} shares={[share]} guide={{settled:false,failed:false}} />
        </OperationVerificationProvider>
      </DashboardViewStateProvider>
    </DashboardFocusProvider>
  </DashboardDataProvider>;
}
const screen = location.search === "?prices" ? <ResourcePricesEditor />
  : location.search.startsWith("?drawer") ? <DrawerHarness /> : <Harness />;
createRoot(document.getElementById("root")).render(<LocaleProvider>{screen}</LocaleProvider>);
`;
const bundle = await build({
  stdin: { contents: source, loader: "tsx", resolveDir: root },
  absWorkingDir: root,
  bundle: true,
  write: false,
  format: "iife",
  platform: "browser",
  define: { "process.env.NODE_ENV": '"production"', "process.env": "{}" },
  tsconfig: root + "tsconfig.json",
  plugins: [{
    name: "dashboard-fixtures",
    setup(builder) {
      const fixtures = {
        navigation: "const router = { push(){}, replace(){} }; export const useRouter = () => router, usePathname = () => location.pathname, useSearchParams = () => new URLSearchParams(location.search)",
        "auth-provider": "export const useAuth = () => ({session: null})",
        "client-console": "export const useClientConsole = () => ({windows: []})",
        "client-chat": "export const useClientChat = () => ({unreadByInstallation: new Map()})",
      };
      builder.onResolve({filter: /^(next\/navigation|.*\/(auth-provider|client-console|client-chat))$/},
        ({path}) => ({namespace: "fixture", path: path.split("/").pop()}));
      builder.onLoad({filter: /.*/, namespace: "fixture"}, ({path}) => ({contents: fixtures[path]}));
    },
  }],
});
const css = await postcss([tailwind({ base: root })]).process(
  await readFile(root + "app/globals.css", "utf8"),
  { from: root + "app/globals.css" },
);
const server = createServer((req, res) => {
  if (req.url === "/app.css") {
    res.setHeader("Content-Type", "text/css");
    res.end(css.css);
    return;
  }
  res.setHeader(
    "Content-Type",
    req.url === "/app.js" ? "text/javascript" : "text/html",
  );
  res.end(
    req.url === "/app.js"
      ? bundle.outputFiles[0].text
      : '<!doctype html><html><head><meta name="viewport" content="width=device-width, initial-scale=1"><link rel="stylesheet" href="/app.css"></head><body><div id="root"></div><script src="/app.js"></script></body></html>',
  );
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome",
    headless: true,
    args: ["--no-sandbox"],
  });
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() =>
    localStorage.setItem("tokenswitch_router_locale_v1", new URLSearchParams(location.search).get("locale") || "en"),
  );
  await page.route("**/v1/**", (route) =>
    route.fulfill({ json: { mode: "router" } }),
  );
  await page.goto(`http://127.0.0.1:${server.address().port}`);

  const search = page.getByRole("switch", { name: "Web search" });
  await search.waitFor();
  await search.focus();
  await page.keyboard.press("Space");
  assert.equal(await search.isChecked(), true);
  const confirmation = page.getByRole("alertdialog");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await confirmation.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await page.evaluate(() => window.saved), undefined);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await confirmation.getByRole("button", { name: "Allow and save", exact: true }).click();
  await page.waitForFunction(() => window.saved);
  assert.deepEqual(await page.evaluate(() => window.saved.grantCapabilityEdits), {
    "a@example.com": {expectedRevision:2,operations:["tool.web_search"]},
  });
  assert.equal(await page.evaluate(() => window.saved.userGrantEdits), undefined);
  assert.deepEqual(await page.evaluate(() => window.saved.capabilityConsent.acceptUncovered), ["gap:a@example.com"]);

  await page.evaluate(() => window.loadScenario("empty"));
  await page.getByText("Loading available operations…").waitFor({ state: "hidden" });
  assert.equal(await page.getByText("Media generation and tools", { exact: true }).count(), 0);
  await page.evaluate(() => window.loadScenario("offline"));
  await page.getByRole("button", { name: "Retry" }).waitFor();
  await page.evaluate(() => window.loadScenario("changed"));
  const reconfirm = page.getByRole("button", { name: "Entry points changed. Confirm to allow." });
  await reconfirm.waitFor();
  await reconfirm.click();
  assert.equal(await reconfirm.count(), 0);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await confirmation.getByRole("button", { name: "Allow and save", exact: true }).click();
  await page.waitForFunction(() => window.saved.grantCapabilityEdits["a@example.com"].reconfirm?.length);
  await page.evaluate(() => window.loadScenario("gone"));
  await page.getByText("Unavailable. You can remove permission.").waitFor();
  await search.focus();
  await search.press("Space");
  assert.equal(await search.isDisabled(), true);
  await page.evaluate(() => window.loadScenario("offlineSaved"));
  await page.getByRole("button", { name: "Retry" }).waitFor();
  assert.equal(await search.isEnabled(), true);
  await search.focus();
  await search.press("Space");
  await search.waitFor({ state: "detached" });

  await page.getByText("Usage and USD quota", {exact:true}).click();
  await page.getByText("Estimate only. No USD quota debit.", {exact:false}).waitFor();
  await page.getByText("Debited from USD quota $0.000000000001", {exact:false}).waitFor();
  assert.equal(await page.getByText("Debited from USD quota $0.00", {exact:false}).count(), 1);
  await page.getByText("Debited from USD quota $0.03", {exact:false}).waitFor();
  await page.getByText("Gross usage $0.20 · Covered by Share owner $0.17", {exact:true}).waitFor();
  await page.getByText("Estimated from the frozen quote for missing receipts $0.01", {exact:true}).waitFor();
  await page.evaluate(() => window.loadScenario("usd"));
  await page.getByText("Default rates verified", { exact: false }).waitFor();
  assert.equal(await search.isChecked(), false);
  await search.press("Space");
  assert.equal(await search.isChecked(), true);
  assert.equal(await page.getByRole("switch", {name: "File search"}).isDisabled(), true);
  assert.equal(await page.getByRole("switch", {name: "Hosted code execution"}).isDisabled(), true);
  await page.getByText("Ask the Router administrator", { exact: false }).waitFor();
  await page.locator("fieldset details summary").nth(1).click();
  await page.getByText("c".repeat(32), {exact: true}).waitFor();
  for (const width of [320, 375, 414, 768]) {
    await page.setViewportSize({width,height:750});
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  }
  // The quota readiness poll observes an activation without changing the Share revision.
  await page.evaluate(() => window.loadScenario("images"));
  const generate = page.getByRole("switch", { name: "Image generation" });
  const edit = page.getByRole("switch", { name: "Image editing" });
  const recheck = page.getByRole("button", { name: "Check again" });
  await generate.waitFor();
  assert.equal(await generate.isDisabled(), true);
  assert.equal(await edit.isDisabled(), true);
  await page.evaluate(() => window.changePrices(true, "active"));
  const verified = page.getByText("Default rates verified", { exact: false }).first();
  await verified.waitFor({timeout: 4000});
  assert.equal(await generate.isEnabled(), true);
  assert.equal(await edit.isEnabled(), true);
  assert.equal(await generate.isChecked(), false);
  await generate.press("Space");
  await page.evaluate(() => window.changePrices(false, "withdrawn"));
  await recheck.waitFor({timeout: 4000});
  assert.equal(await generate.isChecked(), true);
  assert.equal(await edit.isDisabled(), true);
  await page.evaluate(() => window.changePrices(true));
  await recheck.click();
  await verified.waitFor({timeout: 4000});
  assert.equal(await generate.isChecked(), true);
  assert.equal(await edit.isEnabled(), true);
  const defaults = { enabled: true, imageOutput: "200000000000", imageReference: "100000000000", webSearch: "30000000000", fileSearch: "10000000000" };
  const priceState = { revision: 2, settings: { models: {}, exactAliases: {}, codexDefaults: defaults }, recommendedCodexDefaults: defaults };
  let saved;
  await page.route("**/v1/admin/resource-prices", route => {
    if (route.request().method() === "PUT") {
      saved = route.request().postDataJSON();
      priceState.settings = saved.settings;
      priceState.revision++;
    }
    return route.fulfill({json: priceState});
  });
  await page.goto("http://127.0.0.1:" + server.address().port + "/?prices");
  const enabled = page.getByLabel("Use default OpenAI OAuth prices");
  assert.equal(await enabled.isChecked(), true);
  const webPrice = page.getByLabel("Web · USD per search");
  assert.equal(await webPrice.inputValue(), "0.03");
  await webPrice.fill("0");
  await page.getByText("Use positive USD prices", { exact: false }).waitFor();
  await enabled.uncheck();
  await page.getByRole("button", { name: "Restore suggested prices" }).click();
  assert.equal(await enabled.isChecked(), false);
  assert.equal(await webPrice.inputValue(), "0.03");
  await webPrice.fill("0.024");
  const file = page.locator("details").filter({ hasText: "Authorize a file search index" });
  await file.locator("summary").click();
  await file.getByLabel("Share and user scope ID").fill("c".repeat(32));
  await file.getByLabel("Vector store ID").fill("vs_example");
  await file.getByLabel("Verified Codex bindings").fill("b".repeat(64));
  const confirm = file.getByLabel("I verified this user's index", {exact: false});
  await confirm.check();
  const filePrice = page.getByLabel("New indexes · USD per search");
  await filePrice.fill("0.02");
  assert.equal(await confirm.isChecked(), false);
  await filePrice.fill("0.01");
  await confirm.check();
  await file.getByLabel("WS", {exact: true}).uncheck();
  assert.equal(await confirm.isChecked(), false);
  await confirm.check();
  await file.getByRole("button", {name:"Add to draft"}).click();
  await page.getByRole("button", {name:"Save", exact:true}).click();
  await page.getByRole("button", {name:"Reload", exact:true}).waitFor();
  assert.equal(saved.expectedRevision, 2);
  assert.deepEqual(saved.settings.codexDefaults, {...defaults, enabled: false, webSearch: "24000000000"});
  const resource = "tool.file_search/codex-v1/http/" + "c".repeat(32) + "/0f18be7112d26ace5517e051e4cee80a4ed96d2d2768d5af64464686e419283e";
  assert.deepEqual(saved.settings.models, { "gpt-6.2-sol": { [resource]: "10000000000" } });
  assert.deepEqual(saved.settings.hostedToolVerifications, [{ model:"gpt-6.2-sol", resource, binding:"b".repeat(64) }]);
  assert.equal(JSON.stringify(saved).includes("vs_example"), false);
  for (const width of [320, 768]) {
    await page.setViewportSize({width, height:750});
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  }
  await checkShareDrawer(page, "http://127.0.0.1:" + server.address().port);
  assert.deepEqual(errors, []);
  console.log("PASS individual media and tool grants, retry, new bindings, stale removal, request metering, default prices and scoped file search");
} finally {
  await browser?.close();
  await new Promise(resolve => server.close(resolve));
}

async function checkShareDrawer(page, origin) {
  await page.route("**/v1/share-market/listings**", route => route.fulfill({json: {listings: []}}));
  await page.route("**/v1/shares/share/request-logs**", route => route.fulfill({json: {logs: []}}));
  await page.route("**/v1/shares/share/model-health-calendar**", route => route.fulfill({json: {
    shareId: "share", startDate: "2026-01-01", endDate: "2026-12-31", timezone: "UTC",
    expectedChecksPerFullDay: 48, evidenceVersion: 2,
    days: [{date: "2026-12-31", active: true, expectedChecks: 48, successfulChecks: 48,
      observedChecks: 48, successRate: 100, coverageRate: 100, upstreamFailureChecks: 0, monitoringGapChecks: 0}],
  }}));
  await page.route("**/v1/shares/share/usage-by-email**", route => {
    const period = new URL(route.request().url()).searchParams.get("period");
    const days = period === "24h" ? 1 : period === "1w" ? 7 : 30;
    const tokens = {inputTokens: 8160000, outputTokens: 9150000, cacheReadTokens: 1400000000,
      cacheCreationTokens: 100000, totalTokens: 1417410000};
    const price = {equivalentUsdMicros: "12345678901234567890123456789012345678", pricedCoveragePercent: 87.6};
    const count = days === 1 ? 24 : days;
    const empty = {inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0, totalTokens: 0};
    const daily = Array.from({length: count}, (_, i) => ({
      date: new Date(Date.UTC(2026, 11, 32 - days, days === 1 ? i : i * 24)).toISOString().slice(0, days === 1 ? 19 : 10),
      ...(i === count - 1 ? tokens : empty),
    }));
    return route.fulfill({json: {
      shareId: "share", period, days, totalTokens: tokens.totalTokens, ...price,
      rows: [{email: "a" + "x".repeat(62) + "@example.com", role: "shareto", ...tokens, ...price, percent: 100, daily}],
    }});
  });

  const resize = async width => {
    await page.setViewportSize({width, height: 844});
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  };
  const checkPage = async () => {
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), true);
  };
  const position = locator => locator.evaluate(el => el.scrollLeft);
  const checkLatest = async locator => {
    const {left, max} = await locator.evaluate(el => ({left: el.scrollLeft, max: el.scrollWidth - el.clientWidth}));
    assert.ok(max > 0 && Math.abs(left - max) <= 1, `expected right edge ${max}, got ${left}`);
  };
  const scrollLeft = async locator => {
    const before = await position(locator);
    await locator.hover();
    await page.mouse.wheel(-140, 0);
    await page.waitForFunction(({el, before}) => el.scrollLeft <= before - 139, {el: await locator.elementHandle(), before});
    return position(locator);
  };

  for (const locale of ["zh-CN", "en"]) {
    await resize(390);
    await page.goto(`${origin}/?drawer&locale=${locale}`);
    await page.locator('[data-share-id="share"] strong').first().click();
    const drawer = page.locator(".drawer__dialog");
    const list = drawer.locator('ul[role="list"]').filter({hasText: "@example.com"});
    const calendar = drawer.locator("section .overflow-x-auto").filter({has: page.locator("span.bg-emerald-600[title]")});
    await list.waitFor();
    await calendar.waitFor();
    assert.equal(await calendar.evaluate(el => {
      const day = el.querySelector("span.bg-emerald-600[title]").getBoundingClientRect();
      const view = el.getBoundingClientRect();
      return day.left >= view.left && day.right <= view.right + 1;
    }), true);
    for (const width of [390, 320]) {
      if (width === 320) await calendar.evaluate(el => { el.scrollLeft -= 80; });
      await resize(width);
      await checkLatest(calendar);
      await checkPage();
      const overlaps = await drawer.evaluate(dialog => {
        const close = dialog.querySelector(".drawer__close-trigger").getBoundingClientRect();
        const texts = dialog.querySelectorAll(".drawer__heading, .drawer__header p");
        return [...texts].map(el => {
          const range = document.createRange();
          range.selectNodeContents(el);
          return [...range.getClientRects()].some(r =>
            r.top < close.bottom && r.bottom > close.top && r.left < close.right && r.right > close.left);
        });
      });
      assert.deepEqual(overlaps, [false, false]);
      assert.equal(await list.locator("dd").count(), 10);
      assert.equal(await list.getByText("100%", {exact: true}).isVisible(), true);
      const overflow = await list.evaluate(el => {
        const panel = el.parentElement;
        const edge = el.closest(".drawer__body").getBoundingClientRect().right;
        return [panel, el, ...panel.querySelectorAll("li,dl,dl div,dd,span")]
          .filter(node => node.clientWidth && !node.closest(".sr-only") &&
            (node.scrollWidth > node.clientWidth || node.getBoundingClientRect().right > edge + 1))
          .map(node => node.textContent);
      });
      assert.deepEqual(overflow, [], `${locale} ${width}px`);
    }
    if (locale === "en") {
      const headers = drawer.locator("table").filter({hasText: "Percent"}).locator("th");
      for (const width of [768, 1360]) {
        await resize(width);
        await checkPage();
        assert.equal(await position(calendar), 0);
        assert.equal(await headers.count(), 9);
        assert.deepEqual(await headers.evaluateAll(cells => cells.filter(cell => {
          const box = cell.getBoundingClientRect();
          const range = document.createRange();
          range.selectNodeContents(cell);
          return !box.width || cell.scrollWidth > cell.clientWidth ||
            [...range.getClientRects()].some(r => r.left < box.left - 1 || r.right > box.right + 1);
        }).map(cell => cell.textContent)), []);
      }
    }
    await resize(390);
    await drawer.getByRole("button", {name: locale === "en" ? "Trend" : "趋势", exact: true}).click();
    const chart = drawer.locator(".overflow-x-auto:has(> svg[role=img])");
    await chart.waitFor();
    for (const width of [390, 350, 390]) {
      await resize(width);
      await checkLatest(calendar);
      await checkLatest(chart);
      await checkPage();
    }
    const day = await scrollLeft(calendar);
    const bucket = await scrollLeft(chart);
    await resize(350);
    assert.equal(await position(calendar), day);
    assert.equal(await position(chart), bucket);
    await resize(390);
    await drawer.getByRole("button", {name: locale === "en" ? "1w" : "1 周", exact: true}).click();
    await chart.getByText("12-25", {exact: true}).waitFor();
    await checkLatest(chart);
    assert.equal(await position(calendar), day);
    await scrollLeft(chart);
    await drawer.getByRole("button", {name: locale === "en" ? "30d" : "30 天", exact: true}).click();
    await chart.getByText("12-02", {exact: true}).waitFor();
    await checkLatest(chart);
    await drawer.getByRole("button", {name: locale === "en" ? "Expand trend" : "放大趋势图"}).click();
    const expanded = page.locator(".modal__dialog .overflow-x-auto:has(> svg[role=img])");
    await expanded.waitFor();
    await checkLatest(expanded);
    await checkPage();
  }
}
