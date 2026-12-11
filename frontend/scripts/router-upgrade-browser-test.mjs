import assert from "node:assert/strict";
import { access } from "node:fs/promises";
import { resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

// Serve the production export inside Playwright. Every upgrade request is intercepted.
const output = fileURLToPath(new URL("../out/", import.meta.url));
const origin = "http://127.0.0.1:48765";
const user = { id: "operator", email: "operator@example.test" };
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  for (const locale of ["en", "zh-CN"]) {
    const zh = locale === "zh-CN";
    const page = await browser.newPage({ viewport: { width: zh ? 360 : 1100, height: 760 } });
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.addInitScript(({ locale, user }) => {
      localStorage.setItem("tokenswitch_router_locale_v1", locale);
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
        email: user.email, accessToken: "fixture", loginEpoch: "fixture", expiresAt: "2099-01-01T00:00:00Z",
        authDeviceId: "fixture", publicKey: "fixture", privateKey: "fixture",
      }));
    }, { locale, user });
    const writes = [];
    let oldServer = false;
    let task = null;
    let finished = null;
    const cursors = [];
    const json = (route, body, status = 200) => route.fulfill({ status, json: body });
    await page.route("**/*", async (route) => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      const path = url.pathname;
      if (path === "/v1/auth/session/me") return json(route, { authenticated: true, isAdmin: true, user });
      if (path === "/v1/ui/context") return json(route, { mode: "router" });
      if (path === "/v1/admin/version") return json(route, { version: "test", service: {}, latest: { available: false } });
      if (path === "/v1/admin/upgrade/status") return json(route, { task });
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
        return route.fulfill({ contentType: "text/event-stream", body });
      }
      if (path === "/v1/admin/upgrade" || path === "/v1/admin/upgrade/start") {
        writes.push([path, route.request().postDataJSON()]);
        if (oldServer) return json(route, {}, 404);
        const at = new Date().toISOString();
        const id = String(writes.length);
        finished = { taskId: id, startedAt: at, updatedAt: at, status: "success", phase: "complete", revision: 9,
          canCancel: false, lastSeq: 2, logs: ["downloading Router", "download complete"].map((message, i) =>
            ({ taskId: id, at, seq: i + 1, message, level: "info" })) };
        task = writes.length === 1 ? { ...finished, revision: 1, status: "running", phase: "downloading",
          totalBytes: 1048576, downloadedBytes: 0, progress: 0, canCancel: true, lastSeq: 1, logs: finished.logs.slice(0, 1) } : finished;
        return json(route, { taskId: id, task });
      }
      if (path.startsWith("/v1/")) return json(route, {}, 404);
      const file = resolve(output, "." + (path.endsWith("/") ? path + "index.html" : path));
      if (!file.startsWith(resolve(output) + sep)) return route.abort();
      try { await access(file); } catch { return route.fulfill({ status: 404 }); }
      return route.fulfill({ path: file });
    });
    await page.goto(origin + "/operations/");
    const name = zh ? "升级" : "Upgrade";
    const open = page.getByRole("button", { name, exact: true });
    const dialog = page.getByRole("alertdialog");
    const confirm = dialog.getByRole("button", { name, exact: true });
    const details = dialog.locator("details");
    const summary = dialog.locator("summary");
    const rate = dialog.getByLabel(zh ? "下载速率上限" : "Download speed limit");
    const proxy = dialog.getByLabel(zh ? "GitHub 下载代理" : "GitHub download proxy");
    await open.click();
    assert.equal(await details.getAttribute("open"), null);
    await summary.focus();
    await summary.press("Enter");
    assert.equal(await rate.inputValue(), "");
    assert.equal(await proxy.inputValue(), "direct");
    await rate.fill("0");
    assert.equal(await confirm.isDisabled(), true);
    await rate.fill("2");
    await dialog.getByLabel(zh ? "下载速率单位" : "Download speed unit").selectOption("MiB/s");
    await proxy.selectOption("custom");
    const custom = dialog.getByLabel(zh ? "HTTPS 代理前缀" : "HTTPS proxy prefix");
    await custom.fill("http://invalid.test");
    assert.equal(await confirm.isDisabled(), true);
    await custom.fill("https://mirror.example:8443/cache/");
    await summary.click();
    assert.match(await summary.innerText(), /2 MiB\/s · mirror\.example:8443/);
    await confirm.evaluate((button) => { button.click(); button.click(); });
    await page.getByText("download complete", { exact: false }).waitFor();
    assert.deepEqual(cursors, ["1", "1"]);
    assert.equal(await page.getByRole("log").locator("time").count(), 2);
    assert.deepEqual(writes, [["/v1/admin/upgrade/start", {
      maxDownloadBytesPerSecond: 2097152, githubProxyBaseUrl: "https://mirror.example:8443/cache",
    }]]);
    await page.reload();
    await page.getByRole("log").waitFor();
    assert.equal(await page.getByRole("log").locator("time").count(), 2);
    await open.click();
    await summary.click();
    assert.equal(await rate.inputValue(), "");
    assert.equal(await proxy.inputValue(), "direct");
    await proxy.selectOption("sina");
    await dialog.getByRole("button", { name: zh ? "取消" : "Cancel" }).click();
    assert.equal(writes.length, 1);
    await open.click();
    assert.equal(await details.getAttribute("open"), null);
    await confirm.click();
    await dialog.waitFor({ state: "hidden" });
    await open.click();
    await summary.click();
    await proxy.selectOption("sina");
    oldServer = true;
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
} finally { await browser.close(); }
