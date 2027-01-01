import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

// Exercises current source against a local fake API. Set SHOTS=<dir> to also
// write screenshots there.
const root = fileURLToPath(new URL("../", import.meta.url));
const shots = process.env.SHOTS;
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { ShareCard } from "@/components/dashboard/share-card";
import { MarketShareCard } from "@/components/dashboard/share-market/market-share-card";
import { SubscriptionBudgetsPanel } from "@/components/settings/subscription-budgets-panel";
const M = 1e6, now = Math.floor(Date.now() / 1000);
const use = (planLabel, cycle, used, extra = {}) => ({ apps: ["codex"], providerType: "codex_oauth", planLabel, asOf: now,
  ...(cycle ? { cycleDays: 7, cycleMicros: cycle * M } : {}),
  windows: [7, 30].map((days, i) => ({ days, usedMicros: used[i] * M, ...(cycle ? { budgetMicros: Math.round(cycle * M * days / 7) } : {}), ...extra.window })),
  ...extra.account });
const share = (shareName, subscriptionUsage) => ({ shareId: shareName, shareName, capacityPoolId: "p", subdomain: shareName, freeAccess: false,
  appType: "codex", bindings: { codex: "p" }, support: { claude: false, codex: true, gemini: false }, tokenLimit: -1, parallelLimit: -1,
  tokensUsed: 123456789, requestsCount: 10, shareStatus: "active", createdAt: "2026-10-01T00:00:00Z", expiresAt: "9999-12-31T23:59:59Z",
  isOnline: true, routeState: "active", activeRequests: 1, onlineRate24h: 1, canManage: true, canEditSettings: true, canViewAccountIdentity: true,
  appRuntimes: { codex: { kind: "official_oauth", app: "codex", providerType: "codex_oauth", providerName: "OpenAI", accountEmail: "a@example.com",
    subscriptionLevel: "ChatGPT Pro 20x", models: [] } }, outputTps10mByApp: { codex: 57.5 }, subscriptionUsage });
const cards = [
  share("within", [use("ChatGPT Pro 20x", 2000, [640.4, 3120])]),
  share("over", [use("ChatGPT Pro 5x", 1000, [2310, 5204.5])]),
  share("partial", [use("ChatGPT Pro 5x", 1000, [3.2, 12], { window: { partial: true }, account: { unpricedModels: ["gpt-next-codex"] } })]),
  share("no-total", [use("pro_max_500", 0, [88.5, 12345])]),
  share("two", [use("ChatGPT Plus", 100, [100, 280]), { ...use("Claude Max 20x", 2000, [0, 0]), providerType: "claude_oauth" }]),
  share("visitor", undefined),
];
const listing = { shareId: "seller", shareName: "My Share", subdomain: "seller-sub", shareOnline: true, isOwner: true,
  status: "active", shareStatus: "active", supportedApps: [], appCapabilities: [], seats: [],
  performance: { ttftSampleCount: 0, tpsSampleCount: 0 }, subscriptionUsage: cards[0].subscriptionUsage };
const onOpen = () => { window.opened = true; };
const page = location.pathname === "/settings"
  ? <div style={{ padding: 16, maxWidth: 1100, margin: "0 auto" }}><SubscriptionBudgetsPanel /></div>
  : location.pathname === "/market"
  ? <div className="grid gap-3 p-4 md:grid-cols-3">
      <MarketShareCard workspace="listing" listing={listing} onOpen={onOpen} />
      <MarketShareCard workspace="listing" listing={{ ...listing, shareId: "visitor", subscriptionUsage: undefined }} onOpen={onOpen} />
      <MarketShareCard workspace="catalog" listing={listing} onOpen={onOpen} />
    </div>
  : <div className="grid min-w-0 grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-4" style={{ padding: 16 }}>
      {cards.map(card => <ShareCard key={card.shareId} standalone share={card} onOpen={onOpen} onEdit={() => {}} onConnect={() => {}} />)}</div>;
createRoot(document.getElementById("root")).render(<React.StrictMode><LocaleProvider>{page}</LocaleProvider></React.StrictMode>);
`;
const bundle = await build({
  stdin: { contents: source, loader: "tsx", resolveDir: root }, absWorkingDir: root, bundle: true, write: false,
  format: "iife", platform: "browser", define: { "process.env.NODE_ENV": '"production"', "process.env": "{}" }, tsconfig: root + "tsconfig.json",
  plugins: [{ name: "no-app-shell", setup(b) {
    b.onResolve({ filter: /\/dashboard-focus$/ }, () => ({ path: "focus", namespace: "focus" }));
    b.onLoad({ filter: /.*/, namespace: "focus" }, () => ({ contents:
      "export const useDashboardFocus=()=>({target:null,setFocus(){},clear(){},isFocused:()=>false,isRelated:()=>false})" }));
    b.onResolve({ filter: /\/auth-provider$/ }, () => ({ path: "auth", namespace: "fixture" }));
    b.onLoad({ filter: /.*/, namespace: "fixture" }, () => ({ contents: "export function useAuth(){return {session:null,loading:false}}" }));
  } }],
});
// With the real styles: an unstyled meter has no height and counts as hidden.
if (shots) await mkdir(shots, { recursive: true });
const [{ default: postcss }, { default: tailwind }] = await Promise.all([import("postcss"), import("@tailwindcss/postcss")]);
const from = root + "app/globals.css";
const { css } = await postcss([tailwind({ base: root })]).process(await readFile(from, "utf8"), { from });

const tier = (providerType, planKey, planLabel, shares, extra = {}) =>
  ({ providerType, planKey, planLabel, recognized: true, shares, measuredDailyMicros: [], ...extra });
const api = { canEdit: true, edits: [], conflict: false, tiers: [
  tier("claude_oauth", "max_20x", "Claude Max 20x", 3),
  tier("codex_oauth", "plus", "ChatGPT Plus", 0),
  tier("codex_oauth", "pro_20x", "ChatGPT Pro 20x", 4, { measuredDailyMicros: [270e6, 291e6, 300e6],
    budget: { planLabel: "ChatGPT Pro 20x", cycleDays: 7, usdMicros: 2e9, updatedMs: 5 } }),
  tier("codex_oauth", "pro_max_500", "pro_max_500", 1, { recognized: false }),
] };
const server = createServer(async (request, response) => {
  if (request.url === "/app.js") { response.setHeader("Content-Type", "text/javascript"); return response.end(bundle.outputFiles[0].text); }
  if (request.url === "/app.css") { response.setHeader("Content-Type", "text/css"); return response.end(css); }
  if (request.url === "/v1/admin/subscription-budgets") {
    response.setHeader("Content-Type", "application/json");
    if (request.method === "PUT") {
      let body = ""; for await (const chunk of request) body += chunk;
      const edit = JSON.parse(body); api.edits.push(edit);
      if (api.conflict) {
        response.statusCode = 409;
        return response.end(JSON.stringify({ code: "SUBSCRIPTION_BUDGET_CHANGED", error: "This budget was changed by someone else", message: "This budget was changed by someone else" }));
      }
      const target = api.tiers.find(t => t.planKey === edit.planKey && t.providerType === edit.providerType);
      if (edit.usdMicros == null) delete target.budget;
      else target.budget = { planLabel: edit.planLabel, cycleDays: edit.cycleDays, usdMicros: edit.usdMicros, updatedMs: (edit.version ?? 0) + 1 };
    }
    return response.end(JSON.stringify({ canEdit: api.canEdit, tiers: api.tiers }));
  }
  if (request.url.startsWith("/v1/")) { response.statusCode = 404; return response.end("{}"); }
  response.setHeader("Content-Type", "text/html");
  response.end('<!doctype html><html><head><meta name="viewport" content="width=device-width"><link rel="stylesheet" href="/app.css"></head><body><div id="root"></div><script src="/app.js"></script></body></html>');
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const base = `http://127.0.0.1:${server.address().port}`;
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  for (const [locale, width] of [["en-US", 1280], ["zh-CN", 1280], ["zh-CN", 375], ["en-US", 375]]) {
    const context = await browser.newContext({ locale, viewport: { width, height: 900 }, hasTouch: width === 375 });
    context.setDefaultTimeout(5000);
    const page = await context.newPage();
    const errors = []; page.on("pageerror", (error) => { errors.push(error.message); console.error(error.message); });
    const shot = (name) => shots && page.screenshot({ path: `${shots}/${name}-${locale}-${width}.png`, fullPage: true });
    const zh = locale === "zh-CN";

    await page.goto(base + "/cards");
    const card = (id) => page.locator(`[data-share-id="${id}"]`);
    const usageButton = (id) => card(id).getByRole("button", { name: zh ? /^用量/ : /^Usage/ });
    const speedButton = (id) => card(id).getByRole("button", { name: /^TTFT\/TPS/ });
    const dialog = page.getByRole("dialog");
    const meters = dialog.getByRole("meter");
    // Escape on odd calls, the close button on even ones: both must work.
    let closes = 0;
    const close = async () => {
      if (closes++ % 2) await dialog.getByRole("button").first().click(); else await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "detached" });
    };
    const inUsage = async (id, check) => {
      await usageButton(id).click();
      await dialog.waitFor();
      await check(await dialog.innerText());
      await close();
    };
    await usageButton("within").waitFor();
    // The card itself carries neither block.
    assert.equal(await page.locator("[data-subscription-usage]").count(), 0);
    assert.equal(await page.getByText(/57\.5 tok\/s/).count(), 0);
    await shot("cards");
    await inUsage("within", async (text) => {
      assert.equal(await meters.count(), 2);
      assert.match(text, /\$640 \/ \$2,000\s*32%/);
      assert.match(text, /\$3,120 \/ \$8,571\s*36%/);
      assert.equal(await meters.first().getAttribute("data-over"), null);
      if (shots) await page.waitForTimeout(400);
      await shot("usage");
    });
    await inUsage("over", async (text) => {
      assert.match(text, /\$2,310 \/ \$1,000\s*231%/);
      assert.equal(await meters.first().getAttribute("data-over"), "true");
    });
    await inUsage("partial", async (text) => {
      assert.match(text, /≥\$3\.20/);
      assert.match(text, /gpt-next-codex/);
      assert.match(await meters.first().getAttribute("aria-valuetext"), zh ? /至少 \$3\.20/ : /at least \$3\.20/);
    });
    await inUsage("no-total", async (text) => {
      assert.equal(await meters.count(), 0);
      assert.match(text, /\$12\.3K/);
    });
    await inUsage("two", async (text) => {
      assert.equal(await meters.count(), 4);
      assert.match(text, /ChatGPT Plus/); assert.match(text, /Claude Max 20x/);
      if (shots) await page.waitForTimeout(400);
      await shot("usage-two");
    });
    // Nothing more to show: the metric stays plain text.
    assert.equal(await usageButton("visitor").count(), 0);
    await speedButton("visitor").click();
    await dialog.waitFor();
    assert.match(await dialog.innerText(), zh ? /Share 总吞吐（近 10 分钟）\s*57\.5 tok\/s/ : /Share throughput \(10 min\)\s*57\.5 tok\/s/);
    if (shots) await page.waitForTimeout(400);
    await shot("speed");
    await dialog.getByText("TPS", { exact: true }).click();
    await close();
    assert.equal(await page.evaluate(() => window.opened), undefined, "the dialog must not open the Share drawer");
    if (shots) assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, "no sideways scroll");

    await page.goto(base + "/market");
    const title = zh ? "订阅用量" : "Subscription use";
    const subscriptionButton = (id) => page.locator("#share-market-" + id).getByRole("button", { name: title });
    const trigger = subscriptionButton("listing-seller");
    await trigger.waitFor();
    assert.match(await trigger.innerText(), zh ? /近 7 天 32%/ : /Last 7 days 32%/);
    assert.equal(await page.locator("[data-subscription-usage]").count(), 0);
    assert.equal(await page.getByRole("meter").count(), 0);
    assert.equal(await subscriptionButton("listing-visitor").count(), 0);
    assert.equal(await subscriptionButton("catalog-seller").count(), 0);
    if (width === 375) await trigger.tap(); else await trigger.click();
    await dialog.getByRole("heading", { name: title + " · seller-sub" }).waitFor();
    assert.equal(await meters.count(), 2);
    await dialog.getByText(zh ? /经此 Share 的请求/ : /What requests through this Share/).click();
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "detached" });
    await trigger.press("Enter");
    await dialog.waitFor();
    await page.waitForFunction(() => document.querySelector("[role=dialog]")?.contains(document.activeElement));
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "detached" });
    assert.equal(await page.evaluate(() => window.opened), undefined, "subscription details must not open the listing");

    api.canEdit = true; api.conflict = false; api.edits.length = 0;
    delete api.tiers[1].budget;
    await page.goto(base + "/settings");
    const row = (name) => page.getByRole("form", { name, exact: true });
    const usd = (name) => row(name).getByRole("textbox").nth(1);
    const save = (name) => row(name).getByRole("button", { name: zh ? "保存" : "Save" });
    await usd("ChatGPT Plus").waitFor();
    assert.deepEqual(await page.locator("h3").allInnerTexts().then((all) => all.map((text) => text.toLowerCase())), ["openai", "claude"]);
    assert.match(await row("ChatGPT Pro 20x").innerText(), /\$8,571\.43/);
    assert.match(await row("ChatGPT Pro 20x").innerText(), /\$2,037/);
    assert.equal(await save("ChatGPT Plus").count(), 0);
    await usd("ChatGPT Plus").fill("0");
    assert.equal(await row("ChatGPT Plus").getByRole("alert").count(), 1);
    await usd("ChatGPT Plus").fill("250");
    if (shots) await page.waitForTimeout(400);
    await shot("settings");
    if (shots) assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, "no sideways scroll");
    await usd("ChatGPT Plus").press("Enter");
    await row("ChatGPT Plus").getByRole("status").waitFor();
    assert.deepEqual(api.edits, [{ providerType: "codex_oauth", planKey: "plus", planLabel: "ChatGPT Plus", cycleDays: 7, usdMicros: 250e6 }]);
    await usd("ChatGPT Plus").fill("");
    await save("ChatGPT Plus").click();
    await row("ChatGPT Plus").getByRole("status").waitFor();
    assert.deepEqual(api.edits[1], { providerType: "codex_oauth", planKey: "plus", planLabel: "ChatGPT Plus", cycleDays: 7, version: 1 });
    api.conflict = true;
    await usd("pro_max_500").fill("5000");
    await save("pro_max_500").click();
    await row("pro_max_500").getByRole("alert").waitFor();
    assert.equal(await usd("pro_max_500").inputValue(), "5000", "a refused edit stays on screen");

    api.canEdit = false;
    await page.reload();
    await row("ChatGPT Pro 20x").waitFor();
    assert.equal(await page.getByRole("textbox").count(), 0);
    assert.match(await row("ChatGPT Pro 20x").innerText(), /\$2,000/);
    assert.deepEqual(errors, []);
    await context.close();
  }
  console.log("subscription usage browser test ok");
} finally {
  await browser.close();
  server.close();
}
