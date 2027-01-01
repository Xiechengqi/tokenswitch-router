// Run after the Next export and cargo build. Only the freshly started local
// Router is used, with its own database, test origin and isolated profiles.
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

function watchPreview({ locale, mode, frame }) {
  localStorage.setItem("tokenswitch_router_locale_v1", locale);
  if (mode === "collapsed") localStorage.setItem("tokenswitch.market-guide.collapsed", "1");
  if (mode.endsWith("Token")) localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ [mode]: "fixture" }));
  if (frame) localStorage.setItem("tokenswitch.home-frame", JSON.stringify(frame));
  const trace = window.previewTrace = {
    seen: false, empty: false, spinner: false, visible: false, cards: false, overflow: false, frame: false, login: false, blank: false,
  };
  const visible = selector => !!document.querySelector(selector)?.getClientRects().length;
  const observe = () => {
    if (document.getElementById("main-content")) return observer.disconnect();
    const slot = document.getElementById("router-preview");
    if (!trace.seen && !slot?.querySelector("h1, .home-frame") && !slot?.nextElementSibling) return;
    trace.seen = true;
    trace.empty ||= !slot?.textContent.trim();
    if (!getComputedStyle(document.documentElement).getPropertyValue("--router-background")) return;
    const spinner = visible("main > .min-h-dvh[aria-busy]");
    const shown = visible("#router-preview .home-frame");
    trace.spinner ||= spinner;
    trace.frame ||= shown;
    if (frame && slot && document.readyState !== "loading") trace.blank ||= !spinner && !shown;
    const login = slot?.querySelector('a[href="/login/"]');
    trace.login ||= !!login?.getClientRects().length && getComputedStyle(login).visibility === "visible";
    trace.visible ||= visible("#router-preview h1");
    trace.cards ||= visible("#router-preview .preview-guide");
    trace.overflow ||= document.documentElement.scrollWidth > innerWidth;
  };
  const observer = new MutationObserver(observe);
  observer.observe(document, { childList: true, subtree: true, attributes: true, characterData: true });
  document.addEventListener("DOMContentLoaded", observe);
}

const markers = {
  "en/core": '"common.loading":"Loading…"',
  "zh-CN/core": '"common.loading":"加载中…"',
  "en/clients": '"chat.archived":"Archived"',
  "zh-CN/clients": '"chat.archived":"已归档"',
};
const catalog = script => Object.keys(markers).find(key => script.includes(markers[key]));

const boxes = elements => elements.map(element => {
  const { top, height } = element.getBoundingClientRect();
  return { top, height };
});

async function checkPreview(path, locale, width, mode = "visitor") {
  const label = [path, locale, width, mode].join(" ");
  const page = await browser.newPage({ locale, viewport: { width, height: 850 } });
  page.setDefaultTimeout(12000);
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(watchPreview, { locale, mode });
  await page.route("https://fonts.googleapis.com/**", route => route.abort());
  let before, blocked, loginHidden;
  const measure = path === "/" && mode === "visitor" && width === 1360;
  const requested = [];
  const early = Promise.withResolvers();
  let beforeRuntime;
  if (mode === "prices") await page.route("**/v1/market-guide", route => { blocked = route; });
  await page.route("**/_next/static/chunks/*.js", async route => {
    const url = new URL(route.request().url());
    const script = await readFile(new URL("../out" + url.pathname, import.meta.url), "utf8");
    if (measure) {
      const id = catalog(script);
      if (id) {
        requested.push(id);
        if (requested.length === 2) early.resolve();
      }
      if (url.pathname.includes("/turbopack-")) {
        await Promise.race([early.promise, delay(4000)]);
        beforeRuntime = [...requested];
      }
    }
    if (script.includes('"home.loadError":')) {
      await delay(800);
      before = await page.locator("#router-preview h1, #preview-guide-title, #router-preview .preview-guide > a").evaluateAll(boxes);
      if (path === "/token-market/" && mode.endsWith("Token")) {
        loginHidden = await page.locator('#router-preview a[href="/login/"]').evaluate(link =>
          getComputedStyle(link).visibility === "hidden" && link.offsetWidth > 0);
      }
      // The isolated Router has no sellers. Populate its seed before the real guide mounts.
      if (mode === "prices") await page.evaluate(() => {
        if (window.__routerMarketGuide) Object.assign(window.__routerMarketGuide, {
          token: { open: true, models: 1, lowestPpm: 750000 },
          share: { open: true, offers: 2, from30: 1234 },
          client: { available: 1, fromCents: 567, approval: true },
        });
      });
    }
    await route.continue();
  });
  try {
    await Promise.all([
      mode === "prices" && page.waitForRequest("**/v1/market-guide"),
      page.goto(base + path, { waitUntil: "domcontentloaded" }),
    ]);
    await page.locator("#main-content").waitFor();
    assert.equal(await page.locator("html").getAttribute("lang"), locale, label);
    const trace = await page.evaluate(() => window.previewTrace);
    assert.ok(before && trace.seen, label + " missed the language delay or preview");
    assert.equal(before.length, path === "/" ? 5 : 1, label);
    if (measure) {
      const expected = [locale + "/clients", locale + "/core"];
      assert.deepEqual(beforeRuntime?.sort(), expected, label + " catalogs must start before Turbopack runs");
      assert.deepEqual(requested.sort(), expected, label + " one request per active catalog");
    }
    if (path === "/token-market/" && mode.endsWith("Token")) {
      assert.ok(loginHidden && !trace.login && trace.visible, label);
      return;
    }
    if (mode.endsWith("Token")) {
      assert.ok(!trace.visible && before.every(b => !b.height), label);
      assert.ok(trace.spinner && !trace.frame, label);
      return;
    }
    assert.ok(trace.visible && !trace.empty && !trace.spinner && !trace.overflow, label + JSON.stringify(trace));
    await page.locator("#main-content h1:visible").first().waitFor();
    assert.equal(await page.locator("#router-preview").count(), 0, label);
    if (width === 390)
      assert.ok(await page.locator("footer").evaluate(node => node.getBoundingClientRect().top + scrollY >= innerHeight), label + " footer below the first screen");
    if (path !== "/") return;
    assert.equal(trace.cards, mode !== "collapsed", label);
    if (mode === "collapsed") {
      assert.ok(before.slice(1).every(b => !b.height), label);
      await page.locator('button[aria-controls="market-guide-region"][aria-expanded="false"]').waitFor();
      assert.equal(await page.locator("#market-guide-region").count(), 0);
      return;
    }
    const cards = "#market-guide-region > div:first-child > a";
    await page.locator(cards).nth(1).locator(":scope > span:nth-child(2)").waitFor();
    if (mode === "prices") {
      assert.ok(blocked, "the live guide request must start immediately");
      const stats = await page.locator(cards + " > span:nth-child(3)").allInnerTexts();
      assert.deepEqual(stats, [
        "up to 25% off · 1 model available", "$30 a day, 30 days from $12.34 · 2 available",
        "from $5.67/month · 1 machine rentable · seller approval needed",
      ]);
      assert.equal(await page.locator('#market-guide-region > [aria-hidden="true"]').count(), 0, "no comparison placeholder to collapse later");
      return;
    }
    const after = await page.locator("#main-content h1:visible, #market-guide-title, " + cards).evaluateAll(boxes);
    assert.equal(after.length, before.length, label);
    before.forEach((box, i) => {
      for (const key of ["top", "height"]) {
        assert.ok(box.height && Math.abs(box[key] - after[i][key]) <= 16,
          label + " item " + i + " " + key + " " + box[key] + " -> " + after[i][key]);
      }
    });
  } finally {
    await blocked?.abort();
    await page.close();
  }
}

async function checkHomeFrame(kind, locale = "en") {
  const page = await browser.newPage({ locale, viewport: { width: 390, height: 850 } });
  page.setDefaultTimeout(12000);
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", msg => { if (/hydration|did not match|hydrated/i.test(msg.text())) errors.push(msg.text()); });
  const mode = locale === "en" ? "accessToken" : "refreshToken";
  const logo = [16, 18, 32, 32];
  const controls = [[260, 12, 70, 44]];
  const blocks = [[16, 140, 358, 70], [16, 230, 358, 44], [16, 294, 358, 44]];
  const frame = [kind === "width" ? 391 : 390, 4107, logo, controls, blocks];
  if (kind === "invalid") blocks[0][2] = -1;
  await page.addInitScript(watchPreview, { locale, mode, frame });
  const gate = Promise.withResolvers();
  await page.route("https://fonts.googleapis.com/**", route => route.abort());
  await page.route("**/_next/static/chunks/*.js", async route => {
    const path = new URL(route.request().url()).pathname;
    if (catalog(await readFile(new URL("../out" + path, import.meta.url), "utf8"))) await gate.promise;
    await route.continue();
  });
  const tenant = kind === "tenant";
  if (tenant) await page.route("**/v1/ui/context", async route => { await gate.promise; await route.continue(); });
  try {
    const url = tenant ? "http://tenant." + host + "/" : base + (kind === "query" ? "/?from=test" : "/");
    await page.goto(url, { waitUntil: "domcontentloaded" });
    await delay(800);
    const preview = page.locator("#router-preview .home-frame");
    const spinner = page.locator("main > .min-h-dvh[aria-busy]");
    assert.equal(await page.evaluate(() => window.__routerUiContext?.mode), tenant ? undefined : "router", kind);
    if (kind === "valid") {
      assert.ok(await preview.isVisible());
      assert.equal(await preview.getAttribute("aria-hidden"), "true");
      assert.equal((await preview.boundingBox()).height, frame[1]);
      assert.equal(await preview.locator("img").getAttribute("src"), "/router-logo.svg");
      assert.deepEqual(await preview.locator(":scope > *").evaluateAll(nodes => nodes.map(node => {
        const { x, y, width, height } = node.getBoundingClientRect();
        return [x, y, width, height];
      })), [logo, ...controls, ...blocks]);
      assert.equal(await page.locator('#router-preview [role="status"]').textContent(), locale === "en" ? "Loading" : "正在加载");
    } else {
      assert.ok(await spinner.isVisible(), kind + " must fall back to the spinner");
    }
    gate.resolve();
    await page.locator(tenant ? 'main [role="alert"]' : "#main-content").waitFor();
    const trace = await page.evaluate(() => window.previewTrace);
    assert.equal(trace.spinner, kind !== "valid", kind + JSON.stringify(trace));
    assert.equal(trace.frame, kind === "valid", kind);
    assert.ok(!trace.visible && !trace.overflow && !trace.blank, kind + JSON.stringify(trace));
    assert.equal(await page.locator("#router-preview").count(), 0, kind);
  } finally {
    gate.resolve();
    await page.close();
  }
}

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
    if (!js) assert.equal(await page.locator("#router-preview .preview-guide > a:visible").count(), 3);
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
  for (const locale of ["en", "zh-CN"]) {
    for (const width of [1360, 390]) await checkPreview("/", locale, width);
    await checkPreview("/token-market/", locale, 390);
    await checkHomeFrame("valid", locale);
  }
  for (const mode of ["prices", "collapsed", "accessToken", "refreshToken"]) await checkPreview("/", "en", 390, mode);
  for (const kind of ["width", "query", "tenant", "invalid"]) await checkHomeFrame(kind);
  await checkPreview("/token-market/", "zh-CN", 390, "accessToken");
  console.log("PASS uninterrupted public previews, home layout, guide prices and returning visitors");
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
