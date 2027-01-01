// Run after the Next export and cargo build. Only the freshly started local
// Router is used, with its own database, test origin and signed-out profiles.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:net";
import { get } from "node:http";
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright";

const pages = JSON.parse(await readFile(new URL("../lib/public-pages.json", import.meta.url)));
const binary = resolve(process.env.TOKENSWITCH_ROUTER_BIN || "../target/debug/tokenswitch-router");
await access(binary);
const home = await mkdtemp(join(tmpdir(), "router-public-"));
const probe = createServer().listen(0, "127.0.0.1");
await once(probe, "listening");
const { port } = probe.address();
await new Promise(resolve => probe.close(resolve));
const host = "router.test:" + port;
const base = "http://" + host;
const canonical = "https://" + host;
const data = join(home, ".tokenswitch-router");
await mkdir(data);
await writeFile(join(data, ".env"), [
  "TOKENSWITCH_ROUTER_API_ADDR=127.0.0.1:" + port,
  "TOKENSWITCH_ROUTER_SSH_ADDR=127.0.0.1:0",
  "TOKENSWITCH_ROUTER_SSH_PUBLIC_ADDR=router.test:2222",
  "TOKENSWITCH_ROUTER_TUNNEL_DOMAIN=" + host,
  "TOKENSWITCH_ROUTER_CLOCK_MONITOR_ENABLED=false",
  "TOKENSWITCH_ROUTER_DEV_AUTH_BYPASS=false",
  "TOKENSWITCH_ROUTER_RESEND_API_KEY=re_local_test_only",
].join("\n"));
const server = spawn(binary, [], {
  cwd: home,
  env: { HOME: home, PATH: process.env.PATH, RUST_LOG: "error", ALL_PROXY: "http://127.0.0.1:1" },
  stdio: ["ignore", "ignore", "inherit"],
});
const exited = once(server, "exit");
let browser;
const errors = [];
async function check(page, path, js) {
  const { title, description, name } = pages[path];
  if (js) {
    await page.locator(path === "/login/" ? 'input[type="email"]' : 'header a[href="/login/"]').waitFor();
    await page.waitForFunction(path => document.getElementById("router-schema")?.dataset.path === path, path);
  }
  await page.locator("h1:visible").first().waitFor();
  assert.equal(await page.title(), title, path);
  const attrs = (selector, attr = "content") => page.locator(selector).evaluateAll((nodes, key) => nodes.map(n => n.getAttribute(key)), attr);
  assert.equal(await page.locator("head title").count(), 1);
  assert.deepEqual(await attrs('meta[name="description"]'), [description]);
  assert.deepEqual(await attrs('link[rel="canonical"]', "href"), [canonical + path]);
  assert.deepEqual(await attrs('meta[property="og:url"]'), [canonical + path]);
  assert.deepEqual(await attrs('meta[property="og:title"]'), [title]);
  assert.deepEqual(await attrs('meta[property="og:description"]'), [description]);
  assert.deepEqual(await attrs('meta[name="robots"]'), []);
  assert.deepEqual(await page.locator("h1").allInnerTexts(), [path === "/login/" ? "Sign in to TokenSwitch" : name]);
  const dimensions = await page.locator("h1").boundingBox();
  assert.ok(dimensions?.height > 10 && dimensions.width > 10, path + JSON.stringify(dimensions));
  assert.ok((await page.locator("body").innerText()).includes(description));
  const ld = JSON.parse(await page.locator("#router-schema").textContent())["@graph"];
  if (path === "/") assert.equal(ld.find(item => item["@type"] === "WebSite").url, canonical + "/");
  else assert.equal(ld.find(item => item["@type"] === "BreadcrumbList").itemListElement[1].item, canonical + path);
  if (!js && path === "/login/") assert.ok((await page.locator("main").innerText()).includes("Enable JavaScript"));
  if (path === "/") {
    for (const to of ["/token-market/", "/share-market/", "/client-market/", "/login/"]) {
      assert.ok(await page.locator('a[href="' + to + '"]:visible').count(), to);
    }
  }
}

// Keep production host/protocol decisions observable without public DNS.
function request(path, hostname = host, scheme = "https") {
  return new Promise((resolve, reject) => {
    get({ hostname: "127.0.0.1", port, path, headers: { Host: hostname, "CF-Visitor": JSON.stringify({ scheme }) } }, res => {
      res.resume();
      resolve({ status: res.statusCode, location: res.headers.location });
    }).on("error", reject);
  });
}

try {
  for (let i = 0; i < 150; i++) {
    assert.equal(server.exitCode, null, "Router exited before startup");
    if (await fetch("http://127.0.0.1:" + port + "/v1/healthz").catch(() => null)) break;
    await delay(150);
  }
  assert.deepEqual(await request("/login"), { status: 308, location: "/login/" });
  assert.deepEqual(await request("/account/security/index.html"), { status: 308, location: "/account/security/" });
  assert.deepEqual(await request("/share-market/?view=catalog", host, "http"),
    { status: 308, location: canonical + "/share-market/?view=catalog" });
  assert.deepEqual(await request("/", "www." + host), { status: 308, location: canonical + "/" });
  assert.equal((await request("/v1/healthz", host, "http")).location, undefined);
  assert.equal((await request("/", "share." + host, "http")).location, undefined);
  assert.equal((await request("/login/", "share." + host)).status, 404);
  console.log("PASS canonical URLs and Cloudflare HTTPS upgrade isolation");
  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", args: [
    "--no-sandbox", "--no-proxy-server", "--host-resolver-rules=MAP *.router.test 127.0.0.1, MAP router.test 127.0.0.1",
    "--unsafely-treat-insecure-origin-as-secure=" + base,
  ] });
  for (const js of [false, true]) {
    const page = await browser.newPage({ javaScriptEnabled: js, locale: "en-US" });
    page.setDefaultTimeout(12000);
    page.on("pageerror", error => errors.push(error.message));
    for (const path of Object.keys(pages)) {
      const res = await page.goto(base + path);
      assert.equal(res.status(), 200, path);
      assert.equal(res.headers()["x-robots-tag"], undefined);
      await check(page, path, js);
    }
    console.log("PASS direct visits to all public URLs, JavaScript " + (js ? "on" : "off"));
    if (!js) { await page.close(); continue; }

    await page.goto(base + "/");
    await page.locator('header a[href="/login/"]:not([aria-disabled="true"])').click();
    await page.getByRole("dialog").waitFor();
    assert.equal(page.url(), base + "/");
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").waitFor({ state: "hidden" });
    await page.evaluate(() => { window.sameDocument = true; });
    for (const path of ["/token-market/", "/client-market/", "/share-market/", "/"]) {
      await page.locator('header nav a[href="' + path + '"]').click();
      await page.waitForURL(base + path);
      await check(page, path, true);
      assert.ok(await page.evaluate(() => window.sameDocument));
      if (path === "/token-market/") {
        // The market changes tab without asking Next to navigate.
        await page.evaluate(() => history.replaceState(history.state, "", "?view=usage&order=private"));
        await page.locator('meta[name="robots"][content="noindex"]').waitFor({ state: "attached" });
        assert.equal(await page.locator("#router-schema").count(), 0);
        await page.evaluate(() => history.replaceState(history.state, "", "?view=catalog"));
        await check(page, path, true);
      }
    }
    await page.goto(base + "/account/security/");
    await page.locator('header nav a[href="/share-market/"]').click();
    await check(page, "/share-market/", true);
    console.log("PASS modal login and soft navigation across public and private routes");

    // Exercise a populated anonymous directory without seeding real suppliers.
    const sample = "fixture</script>model";
    const api = "**/v1/token-market/models";
    await page.route(api, route => route.fulfill({ json: {
      open: true, minimumUnits: 864000, email: "unlisted@example.test",
      models: [{ model: sample, supplier: "openrouter", price: null, sampleMinutes: 0 }],
    } }));
    await page.goto(base + "/token-market/");
    const list = page.locator('main script[type="application/ld+json"]');
    await list.waitFor({ state: "attached" });
    const raw = await list.textContent();
    assert.deepEqual(JSON.parse(raw).itemListElement, [{ "@type": "ListItem", position: 1, name: sample }]);
    assert.doesNotMatch(raw, /<|unlisted@example/);
    await page.getByRole("searchbox").fill("no matches");
    await list.waitFor({ state: "detached" });
    await page.unroute(api);
    console.log("PASS anonymous model markup follows visible results and escapes HTML");

    const unknown = await page.goto(base + "/token-market/?model=%3Cscript%3Eunknown-model%3C%2Fscript%3E");
    assert.equal(unknown.status(), 200);
    assert.equal(unknown.headers()["x-robots-tag"], "noindex");
    assert.doesNotMatch(await unknown.text(), /unknown-model/);
    await page.getByRole("heading", { name: "This model is not on sale right now" }).waitFor();
    assert.equal(await page.title(), pages["/token-market/"].title);
    assert.equal(await page.locator('link[rel="canonical"]').getAttribute("href"), canonical + "/token-market/");
    assert.equal(await page.locator('meta[name="robots"]').getAttribute("content"), "noindex");
    assert.equal(await page.locator("#router-schema").count(), 0);

    await page.setViewportSize({ width: 375, height: 812 });
    for (const path of ["/", "/token-market/", "/share-market/", "/client-market/", "/login/"]) {
      await page.goto(base + path);
      await check(page, path, true);
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), path);
    }
    const sitemap = await (await page.goto(base + "/sitemap.xml")).text();
    assert.deepEqual([...sitemap.matchAll(/<loc>([^<]+)<\/loc>/g)].map(m => m[1]).sort(), Object.keys(pages).map(p => canonical + p).sort());
    const robots = await (await page.goto(base + "/robots.txt")).text();
    assert.ok(robots.includes("Sitemap: " + canonical + "/sitemap.xml"));
    assert.equal((await request("/sitemap.xml", "tenant." + host)).status, 404);
    const tenantRobots = await (await page.goto("http://tenant." + host + "/robots.txt")).text();
    assert.ok(tenantRobots.includes("Disallow: /") && !tenantRobots.includes("Sitemap:"));
    for (const path of ["/client-login/", "/account/security/", "/login/?email=test", "/client-market/?openLease=test",
      "/token-market/?view=keys", "/share-market/?view=selling", "/client-market/?recordId=test", "/?tab=mine"]) {
      const res = await page.goto(base + path);
      assert.equal(res.status(), 200);
      assert.equal(res.headers()["x-robots-tag"], "noindex");
      if (path.includes("market/")) await page.locator("header a[href='/login/']").waitFor();
      assert.equal(await page.locator('meta[name="robots"]').getAttribute("content"), "noindex");
      assert.equal(await page.locator("#router-schema").count(), 0);
    }
    await page.evaluate(() => localStorage.setItem("tokenswitch_router_locale_v1", "zh-CN"));
    await page.goto(base + "/");
    await page.locator('header a[href="/login/"]').filter({ hasText: "登录" }).waitFor();
    await page.locator('header nav a[href="/token-market/"]').click();
    await page.getByRole("heading", { name: "Token 市场", level: 1 }).waitFor();
    assert.equal(await page.title(), pages["/token-market/"].title);
    const miss = await page.goto(base + "/unknown-page/");
    assert.equal(miss.status(), 404);
    assert.equal(miss.headers()["x-robots-tag"], "noindex");
    assert.equal(await page.locator('meta[name="robots"]').getAttribute("content"), "noindex");
    const tenant = await page.goto("http://tenant." + host + "/");
    assert.equal(tenant.headers()["x-robots-tag"], "noindex, nofollow");
    assert.equal(await page.locator("#router-preview h1").count(), 0);
    console.log("PASS mobile layout, sitemap, private and tenant pages, 404");
    await page.close();
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  if (server.exitCode === null) server.kill("SIGKILL");
  await exited;
  await rm(home, { recursive: true, force: true });
}
