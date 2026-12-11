import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

// Use a real loopback HTTP server so keepalive writes can outlive the page that sent them.
const output = fileURLToPath(new URL("../out/", import.meta.url));
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json",
  ".txt": "text/plain", ".woff2": "font/woff2", ".svg": "image/svg+xml" };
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
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
        email: user.email, accessToken: "fixture", loginEpoch: "fixture", expiresAt: "2099-01-01T00:00:00Z",
        authDeviceId: "fixture", publicKey: "fixture", privateKey: "fixture",
      }));
    };
    const writes = [];
    const preferenceWrites = [];
    let preferences = { rate: zh ? { value: 256, unit: "KiB/s" } : { value: null, unit: "B/s" },
      proxy: { mode: "direct", customUrl: null } };
    let revision = 0;
    let delayedPatch;
    let readFailure = false;
    let saveFailure = false;
    let oldServer = false;
    let task = null;
    let finished = null;
    const cursors = [];
    const server = createServer(async (req, res) => {
      const url = new URL(req.url, "http://localhost");
      const path = url.pathname;
      if (path === "/v1/auth/session/me") return json(res, { authenticated: true, isAdmin: true, user });
      if (path === "/v1/ui/context") return json(res, { mode: "router" });
      if (path === "/v1/admin/version") return json(res, { version: "test", service: {}, latest: { available: false } });
      if (path === "/v1/admin/upgrade/status") return json(res, { task });
      if (path === "/v1/admin/upgrade/settings") {
        if (oldServer) return json(res, {}, 404);
        if (req.method === "PATCH") {
          if (saveFailure) return json(res, { message: "disk full" }, 500);
          const { expectedRevision, ...patch } = await readBody(req);
          if (delayedPatch && expectedRevision !== undefined && patch.rate?.value === 3_000_000) await delayedPatch;
          if (expectedRevision !== undefined && expectedRevision !== revision) {
            return json(res, { code: "UPGRADE_SETTINGS_CHANGED", details: { revision } }, 409);
          }
          preferenceWrites.push(patch);
          preferences = { ...preferences, ...patch };
          revision++;
        } else if (readFailure) return json(res, { message: "read failed" }, 500);
        return json(res, { revision, ...preferences });
      }
      if (path === "/v1/admin/upgrade/stream") {
        cursors.push(url.searchParams.get("afterSeq"));
        const event = (type, data) => `event: ${type}\ndata: ${JSON.stringify(data)}\n\n`;
        let body = event("log", task.logs[0]); // A replay from before the cursor.
        if (cursors.length === 1) {
          task = { ...task, revision: 3, downloadedBytes: 524288, progress: 50 };
        } else {
          body += event("log", finished.logs[1]);
          task = finished;
        }
        body += event("state", { ...task, logs: [] });
        if (task.status === "success") body += event("done", { status: "success" });
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        return res.end(body);
      }
      if (path === "/v1/admin/upgrade" || path === "/v1/admin/upgrade/start") {
        writes.push([path, await readBody(req)]);
        if (oldServer) return json(res, {}, 404);
        const at = new Date().toISOString();
        const id = String(writes.length);
        finished = { taskId: id, startedAt: at, updatedAt: at, status: "success", phase: "complete", revision: 9,
          canCancel: false, lastSeq: 2, logs: ["downloading Router", "download complete"].map((message, i) =>
            ({ taskId: id, at, seq: i + 1, message, level: "info" })) };
        task = writes.length === 1 ? { ...finished, revision: 1, status: "running", phase: "downloading",
          totalBytes: 1048576, downloadedBytes: 0, progress: 0, canCancel: true, lastSeq: 1, logs: finished.logs.slice(0, 1) } : finished;
        return json(res, { taskId: id, task });
      }
      if (path.startsWith("/v1/")) return json(res, {}, 404);
      const file = resolve(output, "." + (path.endsWith("/") ? path + "index.html" : path));
      if (!file.startsWith(resolve(output) + sep)) return json(res, {}, 404);
      try {
        const bytes = await readFile(file);
        res.writeHead(200, { "Content-Type": types[extname(file)] ?? "application/octet-stream" });
        res.end(bytes);
      } catch { json(res, {}, 404); }
    });
    servers.push(server);
    await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
    const origin = `http://127.0.0.1:${server.address().port}`;
    async function newBrowserPage() {
      // browser.newPage creates an isolated context, including cookies and localStorage.
      const page = await browser.newPage({ viewport: { width: zh ? 360 : 1100, height: 760 } });
      page.setDefaultTimeout(8000);
      page.on("pageerror", error => errors.push(error.message));
      await page.addInitScript(init, { locale, user });
      await page.goto(origin + "/operations/");
      return page;
    }
    const page = await newBrowserPage();
    const name = zh ? "升级" : "Upgrade";
    const open = page.getByRole("button", { name, exact: true });
    const dialog = page.getByRole("alertdialog");
    const confirm = dialog.getByRole("button", { name, exact: true });
    const details = dialog.locator("details");
    const summary = dialog.locator("summary");
    const rateLabel = zh ? "下载速率上限（MB/s）" : "Download speed limit (MB/s)";
    const rate = dialog.getByLabel(rateLabel, { exact: true });
    const proxy = dialog.getByRole("button", { name: zh ? /GitHub 下载代理/ : /GitHub download proxy/ });
    async function select(trigger, label) {
      await trigger.click();
      await page.getByRole("option", { name: label, exact: true }).click();
    }
    const directLabel = zh ? "不使用（直连）" : "None (direct)";
    const cancel = dialog.getByRole("button", { name: zh ? "取消" : "Cancel" });
    const retry = dialog.getByRole("button", { name: zh ? "重试" : "Retry" });
    readFailure = true;
    await open.click();
    await dialog.getByRole("alert").getByText(/read failed/).waitFor();
    assert.equal(await confirm.isDisabled(), true);
    readFailure = false;
    await retry.click();
    assert.equal(await details.getAttribute("open"), null);
    await summary.focus();
    await summary.press("Enter");
    assert.equal(await rate.inputValue(), zh ? "0.262144" : "");
    assert.equal(await details.getByRole("button").count(), 1); // Only the proxy selector.
    assert.match(await proxy.innerText(), new RegExp(zh ? "直连" : "direct"));
    assert.deepEqual(preferenceWrites, []);
    await rate.fill("0");
    assert.equal(await confirm.isDisabled(), true);
    await rate.fill("0.5");
    await select(proxy, zh ? "自定义…" : "Custom…");
    const custom = dialog.getByLabel(zh ? "HTTPS 代理前缀" : "HTTPS proxy prefix");
    await custom.fill("http://invalid.test");
    assert.equal(await confirm.isDisabled(), true);
    saveFailure = true;
    await custom.fill("https://mirror.example:8443/cache/");
    await summary.click();
    await dialog.getByRole("alert").getByText(/disk full/).waitFor();
    await confirm.click();
    await dialog.getByRole("alert").getByText(/disk full/).waitFor();
    assert.equal(writes.length, 0);
    saveFailure = false;
    await retry.click();
    await dialog.getByRole("alert").waitFor({ state: "hidden" });
    assert.match(await summary.innerText(), /0\.5 MB\/s · mirror\.example:8443/);
    await cancel.click();
    await dialog.waitFor({ state: "hidden" });
    assert.deepEqual(preferences, { rate: { value: 500_000, unit: "B/s" }, proxy: { mode: "custom", customUrl: "https://mirror.example:8443/cache" } });
    await open.click();
    await summary.click(); // Leave this browser's copy open while the second edits the rate.
    const second = await newBrowserPage();
    await second.getByRole("button", { name, exact: true }).click();
    const otherDialog = second.getByRole("alertdialog");
    await otherDialog.locator("summary").click();
    const otherRate = otherDialog.getByLabel(rateLabel, { exact: true });
    assert.equal(await otherRate.inputValue(), "0.5");
    assert.equal(await otherDialog.getByLabel(zh ? "HTTPS 代理前缀" : "HTTPS proxy prefix").inputValue(), "https://mirror.example:8443/cache");
    // A slow older request may arrive at the store after the tab's final write.
    const hold = Promise.withResolvers();
    delayedPatch = hold.promise;
    try {
      const started = second.waitForRequest(request => request.method() === "PATCH" && request.postDataJSON()?.rate?.value === 3_000_000);
      await otherRate.fill("3");
      await started;
      await otherRate.fill("1");
      await second.reload(); // Reload with focus still in the rate input, before its debounce.
      await second.getByRole("button", { name, exact: true }).click();
      await otherDialog.locator("summary").click();
      assert.equal(await otherRate.inputValue(), "1");
    } finally { hold.resolve(); delayedPatch = undefined; }
    await second.close();
    const savedSina = page.waitForResponse(response => response.request().method() === "PATCH" &&
      response.ok() && response.request().postDataJSON()?.proxy?.mode === "sina");
    await select(proxy, "https://sina.dev");
    await savedSina;
    assert.equal(preferences.rate.value, 1_000_000);
    await select(proxy, zh ? "自定义…" : "Custom…");
    await cancel.click();
    await dialog.waitFor({ state: "hidden" });
    assert.equal(writes.length, 0);
    await page.reload();
    await open.click();
    await summary.waitFor();
    assert.match(await summary.innerText(), /1 MB\/s · mirror\.example:8443/);
    await confirm.evaluate((button) => { button.click(); button.click(); });
    await page.getByText("download complete", { exact: false }).waitFor();
    assert.deepEqual(cursors, ["1", "1"]);
    assert.equal(await page.getByRole("log").locator("time").count(), 2);
    assert.deepEqual(writes, [["/v1/admin/upgrade/start", {
      maxDownloadBytesPerSecond: 1_000_000, githubProxyBaseUrl: "https://mirror.example:8443/cache",
    }]]);
    await page.reload();
    await page.getByRole("log").waitFor();
    assert.equal(await page.getByRole("log").locator("time").count(), 2);
    await open.click();
    await summary.click();
    assert.equal(await rate.inputValue(), "1");
    await rate.fill("");
    await select(proxy, directLabel);
    await cancel.click();
    assert.equal(writes.length, 1);
    await open.click();
    assert.equal(await details.getAttribute("open"), null);
    await confirm.click();
    await dialog.waitFor({ state: "hidden" });
    oldServer = true;
    await open.click();
    await summary.click();
    await select(proxy, "https://sina.dev");
    await confirm.click();
    await page.getByText(zh ? /当前 Router 版本不支持/ : /This Router version cannot/).waitFor();
    assert.deepEqual(writes.slice(1), [
      ["/v1/admin/upgrade", null],
      ["/v1/admin/upgrade/start", { githubProxyBaseUrl: "https://sina.dev" }],
    ]);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    assert.deepEqual(errors, []);
    await page.close();
    console.log(locale + " upgrade confirmation, transports and task recovery passed");
  }
} finally {
  await browser.close();
  await Promise.all(servers.map(server => new Promise(resolve => server.close(resolve))));
}
