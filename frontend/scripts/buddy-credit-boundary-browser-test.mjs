import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";

const root = fileURLToPath(new URL("../", import.meta.url));
const quota = await readFile(root + "../tests/fixtures/buddy-credit-boundary-v1.json", "utf8");
const source = `
  import React from "react";
  import { createRoot } from "react-dom/client";
  import { LocaleProvider } from "@/components/i18n/locale-provider";
  import { ShareCard } from "@/components/dashboard/share-card";
  import { ShareProvidersPanel } from "@/components/dashboard/share-providers-panel";
  import { RoutingShareSummary } from "@/components/dashboard/model-hub-share-summary";
  import { MarketShareIdentity } from "@/components/dashboard/share-market/market-share-identity";
  const app = "codex";
  const root = createRoot(document.querySelector("main"));
  function render(quota) {
    const provider = { app, id: "p", kind: "official_oauth", providerType: "codebuddy_oauth", quota };
    const share = {
      shareId: "demo", shareName: "CodeBuddy", subdomain: "demo", appType: app, apps: [app],
      supportedApps: [app], support: {codex: true}, shareStatus: "active", routeState: "active",
      appRuntimes: {codex: provider}, appProviders: {codex: [provider]}, bindings: {codex: "p"},
      appCapabilities: [provider], isOnline: true,
    };
    root.render(<LocaleProvider>
      <ShareCard share={share} onEdit={()=>{}} onOpen={()=>{}} onConnect={()=>{}}/>
      <section id="providers"><ShareProvidersPanel share={share}/></section>
      <section id="market"><MarketShareIdentity source={share} showStatusLine/></section>
      <section id="hub"><RoutingShareSummary share={share} shareId="demo" app={app}
         t={key=>key} locale="zh-CN"/></section>
    </LocaleProvider>);
  }
  const quota = ${quota};
  render(quota);
  window.receiveGrants = () => {
    const grant = (label, used, limit, expiresAt) => ({
      label, used, limit, expiresAt, unit: "credits", scope: "account", source: "codebuddy_billing_resource_v2",
    });
    render({ ...quota, tiers: [
      grant("已用完", 500, 500, "2027-01-01T00:00:00Z"),
      grant("已过期", 20, 100, "2026-12-31T16:00:00Z"),
      grant("注册", 4.25, 300, "2026-12-31T16:00:05Z"),
      grant("签到", 1, 100, "2027-01-01T16:00:05Z"),
    ] });
  };
  window.receiveBill = () => render({
    ...quota, queriedAt: Date.now(), tiers: [{
      ...quota.tiers[0], used: 8.5, utilization: 8.5,
      resetsAt: "2027-01-31T15:59:59Z",
      buddyCreditBoundary: { kind: "reset", at: "2027-01-31T16:00:00Z" },
    }],
  });
`;
const bundle = await build({
  absWorkingDir: root, stdin: { contents: source, loader: "tsx", resolveDir: root },
  bundle: true, write: false, jsx: "automatic", platform: "browser",
  define: { "process.env": "{}", "process.env.NODE_ENV": '"production"' },
  plugins: [{
    name: "fixture-focus",
    setup(b) {
      b.onResolve({ filter: /\/auth-provider$/ }, args => ({ namespace: "auth", path: args.path }));
      b.onLoad({ filter: /.*/, namespace: "auth" }, () => ({ contents: "export const useAuth=()=>({session:null});" }));
      b.onResolve({ filter: /\/dashboard-focus$/ }, args => ({ namespace: "stub", path: args.path }));
      b.onLoad({ filter: /.*/, namespace: "stub" }, () => ({
        contents: "export const useDashboardFocus=()=>({isFocused:()=>false,isRelated:()=>false});",
      }));
    },
  }],
});
const css = await postcss([tailwind({ base: root })]).process(
  await readFile(root + "app/globals.css", "utf8"), { from: root + "app/globals.css" },
);
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || undefined });
try {
  for (const [width, timezoneId] of [[375, "America/Los_Angeles"], [1280, "Asia/Shanghai"]]) {
    const page = await browser.newPage({ timezoneId, locale: "zh-CN", viewport: { width, height: 800 } });
    const errors = [];
    page.on("pageerror", error => { errors.push(error.message); console.error(error.stack); });
    await page.route("**/*", route => route.fulfill(route.request().isNavigationRequest()
      ? { contentType: "text/html", body: "<main></main>" } : { json: {} }));
    await page.clock.install({ time: new Date("2026-12-31T15:59:50Z") });
    await page.clock.pauseAt(new Date("2026-12-31T15:59:59Z"));
    await page.goto("http://localhost/");
    await page.addStyleTag({ content: css.css });
    await page.addScriptTag({ content: bundle.outputFiles[0].text });
    const visibility = state => page.evaluate(value => {
      Object.defineProperty(document, "visibilityState", { configurable: true, value });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
    const card = page.locator('[data-share-id="demo"]');
    const stages = [
      { label: "下次重置 1m", detail: /下次重置 2027-01-01 00:00:00/ },
      { label: "本期已结束，等待额度刷新", detail: /上次采集.*原定重置 2027-01-01 00:00:00/ },
      { label: "8.5/100 credits · 下次重置 31d0h", detail: /下次重置 2027-02-01 00:00:00/ },
    ];
    for (const [stage, { label, detail }] of stages.entries()) {
      if (stage === 1) {
        if (width === 375) await visibility("hidden");
        await page.clock.runFor(1000);
        if (width === 375) {
          assert.match(await card.textContent(), /下次重置 1m/);
          await visibility("visible");
        }
      } else if (stage === 2) {
        await page.evaluate(() => window.receiveBill());
      }
      for (const id of ['[data-share-id="demo"]', "#market", "#providers"]) {
        await page.locator(id).getByText(label, { exact: false }).first().waitFor({ timeout: 4000 });
        const title = await page.locator(id + ' [title*="Free Plan Subscription"]').first().getAttribute("title");
        assert.match(title, detail);
        assert.match(title, /权益到期 2035-02-04 17:36:55.*北京时间/);
        if (stage === 1) assert.doesNotMatch(title, /下次重置/);
        if (stage === 2) assert.doesNotMatch(title, /上次采集|等待额度刷新/);
      }
      await page.locator('#hub [title*="' + label + '"]').waitFor({ timeout: 4000 });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      assert.deepEqual(errors, []);
    }
    await page.evaluate(() => window.receiveGrants());
    for (const [used, balance, expiry] of [["5.25/400", "394.75", "1m"], ["1/100", "99", "1d0h"]]) {
      if (used === "1/100") await page.clock.runFor(5000);
      const label = `已用 ${used} credits · 最近到期 ${expiry}`;
      for (const id of ['[data-share-id="demo"]', "#market", "#providers"]) {
        const panel = page.locator(id);
        await panel.getByText(label, { exact: false }).first().waitFor({ timeout: 4000 });
        const title = await panel.locator(`[title*="剩余 ${balance} credits"]`).first().getAttribute("title", { timeout: 4000 });
        assert.equal(title.match(/最近到期/g)?.length, 1);
        assert.doesNotMatch(title, /已用完|已过期|注册|签到|500\/500/);
      }
      await page.locator(`#hub [title*="${label}"]`).waitFor({ timeout: 4000 });
      assert.deepEqual(errors, []);
    }
    await page.close();
    console.log("Buddy credit boundary passed", width, timezoneId);
  }
} finally {
  await browser.close();
}
