import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

// Serve the same static export as the Router, with deterministic moderation fixtures.
const output = fileURLToPath(new URL("../out/", import.meta.url));
const types = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".css": "text/css",
  ".json": "application/json",
  ".txt": "text/plain",
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
};
function json(res, body, status = 200) {
  res.writeHead(status, { "Content-Type": "application/json", "Cache-Control": "no-store" });
  res.end(JSON.stringify(body));
}
async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null;
}
const user = { id: "operator", email: "operator@example.test" };
const servers = [];
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  for (const locale of ["en", "zh-CN"]) {
    const zh = locale === "zh-CN";
    const errors = [];
    const init = ({ locale, user }) => {
      localStorage.setItem("tokenswitch_router_locale_v1", locale);
      localStorage.setItem(
        "tokenswitch_router_auth_v2",
        JSON.stringify({
          email: user.email,
          accessToken: "fixture",
          loginEpoch: "fixture",
          expiresAt: "2099-01-01T00:00:00Z",
          authDeviceId: "fixture",
          publicKey: "fixture",
          privateKey: "fixture",
        }),
      );
    };

    let evidenceReads = 0;
    let pending = true;
    let reviewed = false;
    let published = false;
    let owner = true;
    const writes = [];
    const events = [];
    const draft = { name: "proposed", tier: "strict", category: "example", match: { kind: "regex", pattern: "abc" }, exclusions: {}, note: "" };
    const rule = {
      ...draft,
      id: 9,
      key: "test",
      name: "rule nine",
      revision: 2,
      liveRevision: 1,
      status: "active",
      trial: draft,
      source: "",
      trialStats: { added: 2, lost: 1, same: 3 },
      stats: null,
      revokeRate: 0,
      updatedMs: Date.now(),
      createdMs: Date.now(),
    };
    const pausedRule = { ...rule, id: 10, key: "paused", name: "paused rule", status: "disabled", trial: { ...draft, name: "proposed edit" } };
    let category = {
      key: "example",
      name: "Example",
      mode: "inherit",
      modelBlockable: false,
      guardCategory: null,
      effectiveMode: "enforce",
      liveRules: 1,
      strictRules: 1,
      signalRules: 0,
      ruleCountPolicy: "manual",
      modelCountPolicy: "auto",
      revision: 1,
    };
    let settings = {
      mode: "enforce",
      forceObserve: false,
      guardUrl: "",
      guardModel: "",
      guardKeySet: false,
      guardScope: "signal",
      revision: 5,
      rulesetVersion: 12,
      enforcedCategories: 1,
      categoryCount: 1,
      timeoutMs: 1500,
      concurrency: 16,
      updatedMs: 0,
      metrics: {
        guardFailures: {},
        checked: 0,
        skipped: 0,
        avgEvalMicros: 0,
        signalOnly: 0,
        guardCalls: 0,
        guardCacheHits: 0,
        guardUnsafe: 0,
        blocked: 0,
        observed: 0,
        eventsCapped: 0,
        eventWriteFailures: 0,
      },
    };
    const event = () => ({
      id: 1,
      createdMs: Date.now(),
      requestId: "test-req",
      userEmail: user.email,
      userId: user.id,
      action: "blocked",
      source: "rule",
      category: "example",
      model: "test",
      method: "POST",
      ingress: "share",
      appType: "codex",
      revokedMs: null,
      appealMs: null,
      appealResolvedMs: null,
      mode: "enforce",
      path: "/v1/responses",
      rulesetVersion: 12,
      counted: !pending,
      countStatus: pending ? "pending" : "counted",
      hasEvidence: true,
      evidenceState: "stored",
      version: 1,
      policy: { defaultMode: "enforce", countPolicy: "manual", guardScope: "signal" },
      decisionReason: "strict",
      decisionRuleId: 9,
      decisionRuleRevision: 1,
      hits: [1, 2].map((v) => ({
        ruleId: 9,
        ruleName: "rule nine",
        tier: "strict",
        ruleRevision: v,
        role: v === 1 ? "primary" : "trial",
        ruleStatus: v === 1 ? "active" : "trial",
        effectiveMode: "enforce",
      })),
    });
    const server = createServer(async (req, res) => {
      const url = new URL(req.url, "http://localhost");
      const path = url.pathname;
      if (path === "/v1/auth/session/me") return json(res, { authenticated: true, isAdmin: true, user });
      if (path === "/v1/ui/context") return json(res, { mode: "router" });
      if (path.startsWith("/v1/admin/request-moderation/")) {
        const route = path.slice("/v1/admin/request-moderation/".length);
        const body = await readBody(req);
        if (body) writes.push([route, body]);
        switch (route) {
          case "feedback":
            return json(res, {
              summary: { total: 1, users: 1, rejections: 1, appealed: 0, confirmed: Number(reviewed) },
              recurring: [],
              nextCursor: null,
              items: [{
                id: 21, version: 1, requestId: "c9f31bf2-5321-42d8-ad95-d73ca3b2da7e",
                userId: "b77afcdf-6d2c-488c-b789-85d4e7db36f9", shareId: "share-1", createdMs: Date.now(),
                kind: "request_policy_rejected", reason: "cyber_policy", review: reviewed ? "confirmed" : "open",
                ingress: "market", repeats: 1, rejections: 1,
              }],
            });
          case "feedback/21/review":
            reviewed = true;
            return json(res, { ok: true });
          case "overview":
            return json(res, {
              since: Date.now() - 86400000,
              trend: [
                [6, 1, 0],
                [3, 0, 0],
              ],
              totals: { full: 9, us250: 9 },
              dimensions: { "share/codex": { full: 9 } },
              categories: { example: 1 },
              sources: { rule: 1 },
              pendingCounts: 1,
              pendingAppeals: 0,
              revoked: 0,
            });
          case "runtime":
            return json(res, {
              storedVersion: 12,
              activeVersion: 12,
              queue: { blocks: 0, observations: 0, retries: 0, dropped: 0, lastWaitMs: 0 },
              metrics: settings.metrics,
            });
          case "settings":
            if (body) settings = { ...settings, ...body, revision: 6, enforcedCategories: 0 };
            return json(res, { ...settings, canManage: owner });
          case "categories/example":
            category = { ...category, ...body, revision: 2 };
            return json(res, { items: [category] });
          case "categories":
            return json(res, { items: [category] });
          case "rules":
            return json(res, { items: [rule, pausedRule], rulesetVersion: 12, maxRules: 1000, guardStats: null });
          case "rules/9/publish":
            published = true;
            return json(res, { ...rule, trial: null, liveRevision: null, revision: 3 });
          case "events":
            events.push(url.searchParams);
            return json(res, { items: !pending && url.searchParams.get("status") === "pending" ? [] : [event()], nextCursor: null, pendingAppeals: 0 });
          case "events/1/evidence":
            evidenceReads++;
            return json(res, {
              eventId: 1,
              evidence: {
                snippets: [
                  {
                    ruleId: 9,
                    text: "<b>redacted</b>",
                    revisions: [
                      [9, 1],
                      [9, 2],
                    ],
                  },
                ],
              },
            });
          case "events/1/confirm-count":
            pending = false;
            return json(res, event());
          case "events/revoke-by-rule":
            if (body.confirm) return json(res, { code: "request_moderation_preview_stale", message: "stale" }, 409);
            return json(res, { preview: true, total: 1, counted: 1, excluded: 2, previewToken: "one-time", expiresMs: Date.now() + 300000 });
        }
      }
      if (path.startsWith("/v1/")) return json(res, {}, 404);
      const file = resolve(output, "." + (path.endsWith("/") ? path + "index.html" : path));
      if (!file.startsWith(resolve(output) + sep)) return json(res, {}, 404);
      try {
        const bytes = await readFile(file);
        res.writeHead(200, { "Content-Type": types[extname(file)] ?? "application/octet-stream" });
        res.end(bytes);
      } catch {
        json(res, {}, 404);
      }
    });
    servers.push(server);
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const origin = `http://127.0.0.1:${server.address().port}`;
    async function newBrowserPage() {
      // browser.newPage creates an isolated context, including cookies and localStorage.
      const page = await browser.newPage({ viewport: { width: zh ? 360 : 1100, height: 760 } });
      page.setDefaultTimeout(8000);
      page.on("pageerror", (error) => errors.push(error.message));
      await page.addInitScript(init, { locale, user });
      await page.goto(origin + "/operations/?section=requestModeration");
      return page;
    }
    const page = await newBrowserPage();

    const button = (name, scope = page) => scope.getByRole("button", { name, exact: true });
    const tab = (name) => page.getByRole("tab", { name, exact: true }).click();
    const fits = async () => assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), "horizontal page overflow");
    const dialog = page.getByRole("dialog");
    try {
      const settingsTab = page.getByRole("tab", { name: zh ? "审核设置" : "Settings", exact: true });
      await settingsTab.waitFor();
      assert.ok(await settingsTab.evaluate((el) => el.getBoundingClientRect().right <= window.innerWidth));
      await button(zh ? "待确认计数 · 1" : "Pending counts · 1").click();
      await page.locator("table button[aria-expanded]").first().click();
      assert.equal(events.at(-1).get("status"), "pending");
      const read = button(zh ? "读取证据并记录审计" : "Read evidence and log access");
      await read.waitFor();
      const trialHit = page.getByText(zh ? /^仅试运行 ·/ : /^Trial only ·/);
      assert.doesNotMatch(await trialHit.innerText(), /拦截|Block/);
      assert.equal(evidenceReads, 0);
      await read.click();
      await page.getByText("<b>redacted</b>", { exact: true }).waitFor();
      assert.equal(evidenceReads, 1);
      await fits();
      const count = zh ? "确认计入" : "Confirm count";
      await button(count).click();
      await button(count, dialog).click();
      await dialog.waitFor({ state: "hidden" });
      assert.deepEqual(writes.at(-1), ["events/1/confirm-count", { expectedVersion: 1 }]);
      await tab(zh ? "规则" : "Rules");
      const publish = zh ? "发布试运行版" : "Publish trial";
      const search = page.getByRole("textbox", { name: zh ? "搜索规则" : "Search rules" });
      await search.fill("proposed edit");
      await page.getByText(zh ? /草稿 v2 已暂停/ : /Paused draft v2/).waitFor();
      await button(zh ? "paused rule 的详情" : "Details for paused rule").click();
      assert.equal(await button(publish).isDisabled(), true);
      await button(zh ? "paused rule 的详情" : "Details for paused rule").click();
      await search.clear();
      await button(zh ? "rule nine 的详情" : "Details for rule nine").click();
      await button(publish).click();
      await button(publish, page.getByRole("alertdialog")).click();
      await page.getByRole("alertdialog").waitFor({ state: "hidden" });
      assert.ok(published);
      await button(zh ? "主判定事件" : "Deciding events").click();
      await page.locator("table button[aria-expanded]").first().waitFor();
      assert.equal(events.at(-1).get("decisionRuleId"), "9");
      const bulk = zh ? "按规则撤销" : "Revoke by rule";
      await button(bulk).click();
      await dialog.locator("textarea").fill("review");
      await button(zh ? "预览" : "Preview", dialog).click();
      await button(zh ? "撤销 1 次" : "Revoke 1", dialog).click();
      await dialog.getByText(zh ? /预览已过期/ : /Preview expired/).waitFor();
      assert.equal(writes.at(-1)[1].previewToken, "one-time");
      assert.equal(writes.at(-1)[1].revision, 1);
      await button(zh ? "取消" : "Cancel", dialog).click();
      await dialog.waitFor({ state: "hidden" });
      await tab(zh ? "类别" : "Categories");
      await button(zh ? "编辑Example" : "Edit Example").click();
      await dialog.getByRole("radio", { name: zh ? "不计数" : "Never count", exact: true }).click();
      await button(zh ? "保存" : "Save", dialog).click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal(category.ruleCountPolicy, "none");
      await tab(zh ? "上游反馈" : "Upstream feedback");
      await page.getByText("cyber_policy", { exact: true }).waitFor();
      await fits();
      await button(zh ? "确认信号" : "Confirm signal").click();
      await button(zh ? "确认信号" : "Confirm signal").waitFor({ state: "hidden" });
      assert.deepEqual(writes.at(-1), ["feedback/21/review", { expectedVersion: 1, decision: "confirmed" }]);
      await tab(zh ? "审核设置" : "Settings");
      const force = page.getByRole("radio", { name: zh ? "全站仅观察" : "Observe everywhere" });
      await force.click();
      await Promise.all([
        page.waitForResponse((r) => r.url().endsWith("/settings") && r.request().method() === "PUT"),
        page.locator("button[type=submit]:visible").first().click(),
      ]);
      assert.ok(settings.forceObserve);
      assert.equal(settings.policySession, false);
      assert.equal(settings.checkFiles, false);
      assert.equal(settings.guardImages, false);
      assert.equal(settings.mode, "enforce");
      await fits();
      await tab(zh ? "运行状态" : "Runtime");
      await page.getByText(zh ? "运行正常" : "Healthy", { exact: true }).waitFor();
      owner = false;
      await tab(zh ? "审核设置" : "Settings");
      await page.getByText(zh ? /仅 Router Owner/ : /Only the Router owner/).waitFor();
      assert.ok(await force.isDisabled());
      await tab(zh ? "事件" : "Events");
      await page.locator("table button[aria-expanded]").first().waitFor();
      assert.equal(await button(bulk).count(), 0);
      assert.deepEqual(errors, []);
      console.log(`Moderation UI passed (${locale})`);
    } catch (error) {
      console.error(errors, (await page.locator("body").innerText()).slice(-1300));
      throw error;
    } finally {
      await page.close();
    }
  }
} finally {
  await browser.close();
  for (const server of servers) server.close();
}
