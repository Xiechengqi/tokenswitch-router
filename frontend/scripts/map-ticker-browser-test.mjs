import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";

const root = fileURLToPath(new URL("../", import.meta.url));
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { RequestTickerPanel } from "@/components/dashboard/live-map";
const root = createRoot(document.querySelector("main"));
window.update = ({event, provider = true, logs = []}) => {
  const data = {
    tickerShares: [{ shareId: "s1", recentRequests: logs, providerIdentity: provider
      ? { schemaVersion: 1, icon: "devin", displayName: "Devin OAuth" } : undefined }],
    recentRequestEvents: [{
      shareId: "s1", requestId: "r1", shareSubdomain: "ourrug--figode",
      userCountry: "MY", userEmail: "user@example.com", statusCode: 200,
      requestedModel: "gpt-6.2-sol", actualModel: "swe-2-1-max",
      latencyMs: 6550, usageState: "observed", totalTokens: 598, ...event
    }],
  };
  root.render(<LocaleProvider><RequestTickerPanel data={data}/></LocaleProvider>);
};
`;
const bundle = await build({
  stdin: { contents: source, loader: "tsx", resolveDir: root },
  bundle: true, write: false, platform: "browser", tsconfig: root + "tsconfig.json",
  define: { "process.env": "{}", "process.env.NODE_ENV": '"production"' },
});
const globals = root + "app/globals.css";
const css = await postcss([tailwind({ base: root })]).process(await readFile(globals, "utf8"), { from: globals });
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, args: ["--no-sandbox"] });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  page.on("pageerror", error => console.error(error));
  await page.route("http://localhost/", route => route.fulfill({ contentType: "text/html", body: "<main></main>" }));
  await page.goto("http://localhost/");
  await page.addStyleTag({ content: css.css });
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  const update = data => page.evaluate(async data => {
    window.update(data);
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  }, data);
  await update({event: { agentKey: "codex", isInflight: true }});
  await page.locator('[title="Codex"]').waitFor();
  assert.equal((await page.locator('[title="Codex"]').boundingBox()).width, 14);
  const initial = await page.locator("strong").elementHandle();
  await update({event: { agentKey: "codex", clientFamily: "codebuddy", clientVersion: "2.191.1" }});
  assert.ok(await initial.evaluate(el => el.isConnected));
  const client = page.getByRole("img", { name: "CodeBuddy Code 2.191.1" });
  await client.waitFor();
  assert.equal(await page.locator('[title="Codex"]').count(), 0);
  const provider = page.locator('[title="Devin OAuth"]');
  for (const icon of [provider, client]) {
    const box = await icon.boundingBox();
    assert.equal(box.width, 14);
    assert.equal(box.height, 14);
  }
  assert.ok(await provider.evaluate(el => el.parentElement.nextElementSibling.textContent === "ourrug--figode"));
  assert.ok(await client.evaluate(el => el.previousSibling.previousSibling.textContent === "user@example.com"
    && el.nextSibling.textContent === "gpt-6.2-sol -> swe-2-1-max"));
  assert.match(await page.locator("main").innerText(), /6.55s · 598 tokens/);
  await page.setViewportSize({ width: 375, height: 740 });
  await update({logs: [{requestId: "r1", clientFamily: "workbuddy", clientVersion: "1.2"}]});
  await page.locator('[title="WorkBuddy 1.2"]').waitFor();
  // A row is one line on a phone. What does not fit is in the row's title.
  const row = await page.locator("strong").evaluate(el => {
    const line = el.closest('[title*="user@example.com"]');
    return { height: line.getBoundingClientRect().height, title: line.title };
  });
  assert.ok(row.height <= 18, JSON.stringify(row));
  for (const part of ["ourrug--figode", "swe-2-1-max", "6.55s", "598 tokens"]) assert.ok(row.title.includes(part), part);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await update({event: {clientFamily: "gemini-cli"}, logs: [{requestId: "r1", clientFamily: "workbuddy", clientVersion: "1.2"}]});
  await page.locator('[title="Gemini CLI"]').waitFor();
  await update({event: { clientFamily: "unknown", agentKey: "claude-code" }});
  await page.locator('[title="Claude Code"]').waitFor();
  await update({provider: false, event: { clientFamily: "other", requestAgent: "claude" }});
  assert.equal(await provider.count(), 0);
  assert.equal(await page.locator('span[role="img"][title]:not([title="MY"])').count(), 0);
  assert.doesNotMatch(await page.locator("main").innerText(), /claude|other/);
  console.log("Map ticker browser checks passed");
} finally {
  await browser.close();
}
