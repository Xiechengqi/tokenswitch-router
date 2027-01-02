// Exercise real React tab state on a static export. The initial search
// parameters do not change when the dashboard rewrites history in place.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../", import.meta.url));
const stubs = new Map([
  ["next/navigation", "const initial=new URLSearchParams(location.search);const router={push(){},replace(){},prefetch(){}};export const useSearchParams=()=>initial;export const useRouter=()=>router;export const usePathname=()=>location.pathname"],
  [
    "@/components/auth/auth-provider",
    'export const useAuth=()=>({session:!localStorage.getItem("tokenswitch_router_auth_v2") ? null : {authenticated:true,canManageFinance:true,user:{id:"buyer"}}})',
  ],
  [
    "@/components/market/market-wallet-balance-provider",
    'export const FinanceHoldNotice=()=>null;export const useMarketWalletBalance=()=>({wallet:{availableUnits:"864000"}})',
  ],
  ["@/components/i18n/locale-provider", 'export const useLocaleText=()=>({locale:"zh-CN",t:(s)=>s})'],
  ["@/lib/auth", `
    export { AuthError, authBearerHeaders, callerAbortError, readAuthState, waitForCaller } from "./lib/auth";
    export const authFetch = (url, init) => fetch(url, init);
  `],
  [
    "@/lib/api",
    "export class ApiError extends Error{};export const parseJson=async r=>r.json();export const getShareUserLimitStatus=async()=>({rows:[]})",
  ],
  // The dashboard layout provides the console around every page.
  ["@/components/dashboard/client-console", "export const useClientConsole=()=>({openConsole(){}})"],
  ["./dashboard-data", "export const useDashboardData=()=>({})"],
  // Loading this lazily would bundle the whole Share connection dialog.
  ["@/components/dashboard/lazy-share-connect", 'export { AppImport } from "./components/market/token/app-import"'],
]);
const bundle = await build({
  stdin: {
    loader: "tsx",
    resolveDir: root,
    contents: `
    import React from "react";
    import {createRoot} from "react-dom/client";
    import {useLoginContextKey} from "@/lib/use-login-context";
    import {TokenMarket} from "@/components/market/token/workspace";
    function Dashboard() {
      return <TokenMarket key={useLoginContextKey()}/>;
    }
    createRoot(document.querySelector("#app")).render(<Dashboard/>);`,
  },
  write: false,
  bundle: true,
  minify: true,
  tsconfig: root + "tsconfig.json",
  define: { "process.env.NODE_ENV": '"production"', "process.env": "{}" },
  plugins: [
    {
      name: "fixture",
      setup(b) {
        b.onResolve({ filter: /.*/ }, ({ path }) => (stubs.has(path) ? { path, namespace: "fixture" } : undefined));
        b.onLoad({ filter: /.*/, namespace: "fixture" }, ({ path }) => ({ contents: stubs.get(path), resolveDir: root }));
      },
    },
  ],
});
const browser = await chromium.launch({
  executablePath: process.env.CHROME_BIN || undefined,
  args: ["--no-sandbox"],
});
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true });
  const loadStyles = async () => {
    const exported = readFileSync(root + "out/token-market/index.html", "utf8");
    const styles = [...exported.matchAll(/href="(\/_next\/static\/[^"?]+\.css)/g)];
    assert.ok(styles.length);
    return Promise.all(styles.map(([, file]) => page.addStyleTag({ content: readFileSync(root + "out" + file, "utf8") })));
  };
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: async (text) => {
          window.copiedKey = text;
        },
      },
    });
  });
  page.setDefaultTimeout(6500);
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  const id = "tm_" + "a".repeat(32);
  const routeQueries = [];
  let accountEvents = true;
  const accountMarks = [];
  // The order set by hand for one model, for the site and for this seller.
  const [siteRoutes, ownRoutes, arranged] = [{ revision: 0, order: [] }, { revision: 0, order: [] }, []];
  let sellerRoutes = false;
  const routeNames = { "share-a": "alpha--home", "share-b": "beta--home", "share-c": "gamma--home", buyer: "b@x.test" };
  const weighed = { share: "share-a", supplier: "openrouter", ppm: 100_000, active: 1, modelActive: 1, capacity: 2, sticky: false };
  const order = {
    id,
    model: "fixture",
    status: "success",
    reason: "completed",
    startedMs: 1,
    settledMs: 2,
    paidUnits: "51148",
    feeUnits: "5114",
    dueUnits: "51148",
    price: { priceRevision: "1", coefficientPpm: 100000, priceKey: "fixture", price: null },
  };
  let purchases = 0;
  let awaiting;
  let cancelledIntent;
  let review = false;
  const decisions = [];
  let listed;
  let hours;
  let scheduled = false;
  let created;
  const issuedKey = "tm_live_" + "b".repeat(64);
  let reveals = 0;
  let legacyKey = false;
  // Halfway through leap February. Different from the browser clock on purpose.
  const keyNow = Date.UTC(2028, 1, 15, 12);
  const day = 86_400_000;
  let keyCases;
  let priceRevision = "fixture-quote";
  let crowded = false;
  let open = true;
  let changed;
  let configured;
  let ledger = false;
  const conversations = Array.from({ length: 64 }, (_, i) => ({
    id: i.toString(16).padStart(24, "0"), tool: i === 61 ? "Codex" : null, keyIds: ["key-1"],
    models: ["gpt-6.1-other", "fixture"], firstMs: keyNow - i * day - 60000, lastMs: keyNow - i * day,
    requests: 2, tokens: 11000, paidUnits: "10800000", failed: 1, active: 0,
  }));
  let ownUsage;
  const market = {
    enabled: true,
    open: true,
    suppliers: { codex_oauth: 100_000, openrouter: 300_000 },
    apiRules: { codex_oauth: ["responses"], openrouter: ["responses"] },
    apiCapabilities: Object.fromEntries(["codex_oauth","openrouter","codex","router_verified","devin_oauth"].map(id=>[id,["responses","messages","chat"]])) ,
    commissionBps: 1000,
    email: "token@example.test",
    baseUrl: "https://token.example.test",
    revision: 1,
    products: [
      {
        model: "gpt-6.1-fixture",
        priceKey: "gpt-6.1-fixture",
        enabled: true,
        sources: { codex_oauth: null },
        revision: 1,
      },
    ],
    priceKeys: ["gpt-6.1-fixture"],
    providerTypes: Object.keys(JSON.parse(readFileSync(root + "lib/generated/token-market-suppliers.json", "utf8"))),
    apiBlocks: { muse_web: "no_token_receipt" },
  };
  const noWrites = { cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0 };
  const offer = (supplier, model, coefficientPpm) => ({
    model,
    supplier,
    coefficientPpm,
    quote: priceRevision,
    api:"responses",
    available: 1,
    price: {
      rates: {
        "standard/base": { input: "2000000", output: "10000000", cacheRead: "100000", cacheWrite5m: "2500000" },
        ...(model === "gpt-6.1-other"
          ? { "standard/long": { input: "4000000", output: "15000000", cacheRead: "200000" } }
          : {}),
      },
      longContextThreshold: model === "gpt-6.1-other" ? 272000 : null,
      longContextInclusive: false,
    },
    estimateMixes: {
      coding:
        model === "gpt-6.1-other"
          ? {
              asOfMs: Date.now(),
              base: { ...noWrites, freshInput: 1_000_000, cacheRead: 78_000_000, output: 1_000_000 },
              long: { ...noWrites, freshInput: 1_000_000, cacheRead: 18_000_000, output: 1_000_000 },
            }
          : null,
      calls: null,
    },
    sampleMinutes: 1440,
    readyMinutes: 720,
    availableMinutes: 1440,
    busyMinutes: 720,
    windows: Array.from({ length: 24 }, () => ({ ready: 30, busy: 30, samples: 60 })),
  });
  const expiry = Date.now() + 86_400_000;
  let ended = false;
  await page.route("**/*", async (route) => {
    const { pathname, searchParams } = new URL(route.request().url());
    const json = (value) => route.fulfill({ json: value });
    if (pathname === "/token-market/")
      return route.fulfill({
        contentType: "text/html",
        body: '<!doctype html><div id="app"></div><script src="/app.js"></script>',
      });
    if (pathname === "/app.js")
      return route.fulfill({ contentType: "application/javascript", body: bundle.outputFiles[0].text });
    if (pathname === "/v1/token-market/models")
      return json({
        minimumUnits: 864_000,
        open,
        email: "token@example.test",
        commissionBps: 1000,
        baseUrl: "https://token.example.test",
        models: [
          { ...offer("openrouter", "fixture", 300_000), ...(crowded ? { available: 0, busy: 1 } : {}) },
          {
            ...offer("codex_oauth", "fixture", 100_000),
            sampleMinutes: 0,
            readyMinutes: 0,
            availableMinutes: 0,
            busyMinutes: 0,
            windows: Array(24).fill(null),
          },
          { ...offer("codex_oauth", "gpt-6.1-other", 100_000), trialAvailable: true },
        ],
      });
    if (pathname === "/v1/token-market/me/usage-mix")
      return ownUsage ? json({ mix: ownUsage }) : route.fulfill({ status: 500, json: { error: "busy" } });
    if (pathname === "/v1/admin/token-market/settings") {
      if (route.request().method() === "PUT") {
        configured = route.request().postDataJSON();
        return json({ ok: true, revision: 2 });
      }
      return json(configured ? { ...market, ...configured, revision: 2 } : market);
    }
    if (pathname === "/v1/admin/token-market/verifications")
      return json({
        items: ["verified", "expired"].map((status, i) => ({
          shareId: "custom-" + status,
          subdomain: status + "--relay",
          status,
          listed: true,
          apis: ["responses"],
          models: ["gpt-6.1-fixture"],
          explanation: "已核对账号",
          expiresMs: Date.now() + (i ? -1 : 60) * 86_400_000,
        })),
      });
    if (pathname === "/v1/admin/token-market/verifications/share-relay")
      return json({
        shareId: "share-relay",
        subdomain: "relay--home",
        version: 0,
        identity: "i",
        apis: ["responses", "chat"],
        sources: ["responses", "chat"].map((api) => ({
          api,
          profile: "codex.custom_http",
          driver: "http.openai_responses",
          policy: { mode: "single", upstreamModel: "gpt-6.1-fixture" },
        })),
      });
    if (pathname === "/v1/admin/token-market/preview")
      return json({
        priceStamp:"test-tariff",
        items: route
          .request()
          .postDataJSON()
          .products.flatMap(({ model, sources }) => Object.keys(sources).map((supplier) => ({ model, supplier, api:"responses" })))
          .map((row) => ({
            ...row,
            priceStamp: "test-tariff",
            impact: {
              added: row.supplier === "codex_oauth" ? 0 : 1,
              sellers: 1,
              pools: 1,
              beforeReady: 1,
              afterReady: 1,
            },
            price: {
              rates: { "standard/base": { input: "2000000", output: "10000000" } },
              longContextThreshold: null,
            },
            potential: 2,
            authorized: 1,
            ready: 1,
          })),
      });
    if (pathname === "/v1/admin/token-market/orders" && review && searchParams.has("review")) {
      if (!["all", "frozen"].includes(searchParams.get("reviewKind")))
        return json({ items: [], summary: [], review: { count: 1, restricted: 1, blocked: 0, units: "51148" } });
      return json({
        items: [
          {
            ...order,
            payout: "disputed",
            revision: 7,
            verified: 1,
            allowedActions: ["pending"],
            reviewHistory: [
              { at: 1, action: "restrict", actor: "owner", details: { kind: "risk", note: "check provider" } },
            ],
            restrictions: [{ id: "hold-a", kind: "risk", reason: "manual review", createdMs: 1, reviewMs: 80000 }],
          },
        ],
        summary: [],
        review: { count: 1, restricted: 1, blocked: 0, units: "51148" },
      });
    }
    if (pathname === "/v1/admin/token-market/routes/overview")
      return json({
        stats: { orders: 12, active: 1, judged: 10, succeeded: 9, switched: 2, rescued: 1, refused: 3 },
        flows: [
          { model: "gpt-6.1-fixture", supplier: "openrouter", shareId: "share-a", attempts: 3, failed: 2, active: 0 },
          { model: "gpt-6.1-fixture", supplier: "codex_oauth", shareId: "share-b", attempts: 11, failed: 0, active: 1 },
        ],
        refused: { "gpt-6.1-fixture": 3 },
        names: routeNames,
        nowMs: 1_800_000_000_000,
      });
    if (pathname === "/v1/admin/token-market/routing" || pathname === "/v1/token-market/me/routing") {
      const own = pathname.includes("/me/");
      const table = own ? ownRoutes : siteRoutes;
      if (route.request().method() === "PUT") {
        const edit = route.request().postDataJSON();
        arranged.push([own, edit]);
        if (edit.revision !== table.revision) return route.fulfill({ status: 409, json: { error: "stale" } });
        table.revision += 1;
        table.order = edit.shares;
        return json({ revision: table.revision });
      }
      const idle = { next: false, active: 0, capacity: 2, apis: ["responses"], differ: [], account: null, quota: null,
        detail: null, until: null, reason: null, succeeded: 0, failed: 0, cooldowns: { count: 0, lastMs: null, reason: null } };
      const at = 1_799_999_000_000;
      const rows = [
        { ...idle, share: "share-a", supplier: "openrouter", ppm: 100_000, state: "excluded", reason: "quota",
          detail: "upstream_limited", until: 1_800_000_900_000, succeeded: 40, failed: 6,
          cooldowns: { count: 6, lastMs: at, reason: "upstream_limited" } },
        { ...idle, share: "share-b", supplier: "codex_oauth", ppm: 150_000, state: "ready", next: true, active: 1,
          account: "b***@x.test", succeeded: 12,
          differ: [{ api: "chat", state: "busy", reason: "share_busy", until: null }],
          quota: { tiers: [{ name: "five_hour", label: "5h", utilization: 85, resetsAt: null }] } },
        { ...idle, share: "share-c", supplier: "openrouter", ppm: 200_000, state: "excluded", reason: "personal_only" },
      ];
      const order = table.order.length ? table.order : ["share-a", "share-b", "share-c"];
      const shares = order.map((id, i) => ({ ...rows.find((x) => x.share === id), rank: i + 1 }))
        .filter((x) => !own || x.share !== "share-b");
      return json({
        models: own && !sellerRoutes ? [] : [
          { model: "gpt-6.1-fixture", shares, total: 3, ready: 1, lowestPpm: 150_000, manual: !!table.order.length,
            revision: table.revision, updatedMs: null, bySite: false },
          ...(own ? [] : [{ model: "gpt-6.1-rest", shares: [{ ...rows[0], rank: 1 }], total: 1, ready: 0,
            lowestPpm: null, manual: false, revision: 0, updatedMs: null, bySite: false }]),
        ],
        ...(own ? {} : { unlisted: ["gpt-6.1-other"] }),
        names: routeNames,
        nowMs: 1_800_000_000_000,
      });
    }
    if (pathname === "/v1/admin/token-market/routes") {
      routeQueries.push(searchParams.toString());
      const hop = { startedMs: 1_799_999_940_000, http: null, retrySafe: null, waitedMs: 0, offered: 2 };
      return json({
        items: [
          {
            id: "live",
            atMs: 1_799_999_940_000,
            model: "gpt-6.1-fixture",
            api: "responses",
            buyer: "buyer",
            keyId: "web",
            status: "active",
            reason: null,
            attempts: [
              {
                ...hop,
                id: "a1",
                position: 1,
                shareId: "share-a",
                supplier: "openrouter",
                ppm: 100_000,
                finishedMs: 1_799_999_941_000,
                effect: "share",
                result: "share_busy",
                retrySafe: 1,
                why: "rotation",
              },
              {
                ...hop,
                id: "a2",
                position: 2,
                shareId: "share-b",
                supplier: "codex_oauth",
                ppm: 150_000,
                startedMs: 1_799_999_955_000,
                why: "fallback",
              },
            ],
          },
          {
            id: "r7",
            atMs: 1_799_999_900_000,
            model: "gpt-6.1-fixture",
            api: "responses",
            buyer: "buyer",
            keyId: "key-1",
            status: "refused",
            reason: "model_temporarily_unavailable",
            requests: 3,
            obstacles: { "excluded:offline": 1, "busy:": 2 },
            attempts: [],
          },
        ],
        hasMore: true,
        names: routeNames,
        nowMs: 1_800_000_000_000,
      });
    }
    if (pathname === "/v1/admin/token-market/routes/affinity") {
      const at = 1_799_999_940_000;
      const event = { pool: "pool-a", share: "share-a", supplier: "openrouter", firstMs: at, lastMs: at, signals: 2 };
      const empty = {
        buyers: 1,
        attempts: 15,
        partners: [{ id: "buyer", attempts: 15 }],
        orderId: null,
        http: null,
        code: null,
        note: null,
        dismissedMs: null,
        recoveredMs: null,
      };
      return json({
        limits: { group: 3, daily: 5 },
        suspects: [
          {
            id: "buyer",
            level: "high",
            used: 3,
            lost: 2,
            allUsed: 50,
            allLost: 2,
            chance: 0.0024,
            attempts: 20,
            accounts: ["pool-a", "pool-b"],
          },
        ],
        stats: {
          requests: 20,
          tagged: 15,
          sessions: 3,
          continued: 2,
          settled: 1,
          moves: { busy: 2, cheaper: 1 },
          buyers: 1,
          accounts: 2,
        },
        conversations: [
          {
            id: "abcdef0123456789",
            buyer: "buyer",
            requests: 9,
            shares: 2,
            accounts: 2,
            keys: 1,
            models: ["gpt-6.1-fixture"],
            firstMs: at,
            lastMs: at,
            moved: 2,
            moves: [
              { atMs: at, from: "share-a", to: "share-b", why: "busy" },
              { atMs: at, from: "share-b", to: "share-a", why: "cheaper" },
            ],
          },
        ],
        buyers: [
          {
            id: "buyer",
            requests: 20,
            attempts: 20,
            sessions: 3,
            keys: 1,
            peakDay: 6,
            paidUnits: "8640000",
            accounts: 2,
            lastMs: at,
            partners: [
              { id: "pool-a", attempts: 15, lastMs: at },
              { id: "pool-b", attempts: 5, lastMs: at },
            ],
          },
        ],
        accounts: [
          {
            id: "pool-a",
            supplier: "openrouter",
            shares: ["share-a"],
            attempts: 15,
            users: 1,
            lastMs: at,
            events: 1,
            partners: [{ id: "buyer", attempts: 15, lastMs: at }],
          },
        ],
        events: accountEvents
          ? [
              { ...event, ...empty, id: 7, kind: "banned", source: "order", http: 401, code: "account_deactivated" },
              { ...event, ...empty, id: 6, kind: "login_lost", source: "health", http: 401, recoveredMs: at + 9 },
            ]
          : [],
        names: { ...routeNames, "pool-a": "alpha--home", "pool-b": "beta--home" },
        nowMs: 1_800_000_000_000,
      });
    }
    if (pathname.startsWith("/v1/admin/token-market/routes/"))
      return json({
        decisions: [
          {
            atMs: 1_799_999_940_000,
            attemptId: "a1",
            position: 1,
            reason: null,
            requests: 1,
            session: "abcdef0123456789",
            candidates: [
              { ...weighed, state: "chosen" },
              { ...weighed, share: "share-b", supplier: "codex_oauth", state: "ready", ppm: 150_000 },
            ],
          },
        ],
        names: routeNames,
        nowMs: 1_800_000_000_000,
      });
    if (pathname === "/v1/admin/token-market/actions") {
      const sent = route.request().postDataJSON();
      if (["mark_account", "dismiss_account_event"].includes(sent.action)) {
        accountMarks.push([sent.action, sent.subject, sent.kind, sent.reason]);
        accountEvents = sent.action !== "dismiss_account_event";
        return json({ ok: true });
      }
      decisions.push(route.request().postDataJSON());
      if (decisions.length === 1) return route.abort("failed");
      review = false;
      return json({ ok: true, replayed: true, revision: 8 });
    }
    if (pathname.startsWith("/v1/token-market/me/intents/")) {
      const nonce = route.request().headers()["idempotency-key"];
      assert.equal(nonce, awaiting);
      if (pathname.endsWith("/cancel")) cancelledIntent = nonce;
      return json({ status: cancelledIntent === nonce ? "stopped" : "unknown", accepted: cancelledIntent === nonce });
    }
    if (pathname === "/v1/token-market/me/try") {
      assert.equal(searchParams.get("supplier"), "openrouter");
      assert.equal(route.request().headers()["x-token-market-quote"], "fixture-quote");
      assert.match(route.request().headers()["idempotency-key"], /^[0-9a-f-]{36}$/);
      purchases++;
      if (route.request().postDataJSON().input === "delay") {
        awaiting = route.request().headers()["idempotency-key"];
        for (let i = 0; i < 250 && cancelledIntent !== awaiting; i++) await new Promise((r) => setTimeout(r, 50));
        return route.abort("failed").catch(() => {});
      }
      return route.fulfill({
        headers: { "x-tokenswitch-order-id": id },
        contentType: "text/event-stream",
        body: 'data: {"type":"response.completed","response":{"status":"completed","output":[{"content":[{"text":"answer"}]}]}}\n\n',
      });
    }
    if (pathname === "/v1/token-market/me/keys/key-1/reveal") {
      assert.equal(route.request().method(), "GET");
      reveals++;
      return json({ id: "key-1", key: legacyKey ? null : issuedKey });
    }
    if (pathname === "/v1/token-market/me/keys/key-1") {
      changed = route.request().postDataJSON();
      return json({ ok: true });
    }
    if (pathname === "/v1/token-market/me/keys") {
      if (route.request().method() === "POST") {
        created = route.request().postDataJSON();
        return json({ id: "key-1", key: issuedKey });
      }
      const { rules } = changed ?? created ?? {};
      if (!rules) return json({ nowMs: keyNow, items: [] });
      const key = {
        ...rules,
        id: "key-1",
        suffix: "bbbbbb",
        createdMs: keyNow - day,
        state: changed?.paused ? "paused" : "active",
        paused: !!changed?.paused,
        revision: 1,
        limitUnits: rules.limitUnits == null ? null : String(rules.limitUnits),
        spentUnits: "8640000",
        heldUnits: "864000",
        monthUnits: "8640000",
        periodStartMs: Date.UTC(2028, 1, 1),
        resetsMs: Date.UTC(2028, 2, 1),
      };
      return json({ nowMs: keyNow, items: keyCases ? keyCases(key) : [key] });
    }
    if (pathname === "/v1/token-market/me/supply/share-1/schedule/preview") {
      const { plan } = route.request().postDataJSON();
      return json({
        plan,
        expiresAt: expiry,
        open: false,
        windows: [{ startMs: expiry - 3600000, endMs: expiry, clipped: true }],
      });
    }
    if (pathname === "/v1/token-market/me/supply/share-1/schedule") {
      hours = route.request().postDataJSON();
      return json({ status: "applied" });
    }
    if (pathname === "/v1/token-market/me/supply/share-1") {
      listed = route.request().postDataJSON();
      return json({ status: "pending" });
    }
    if (pathname === "/v1/token-market/me/supply")
      return json({
        revision:2,
        scheduleVersion: 1,
        serverNowMs: Date.now(),
        schedules: {
          "share-1": {
            scheduleRevision: scheduled ? 2 : 0,
            plan: (scheduled && listed.scheduleEdit?.plan) || { mode: "always" },
            windows: [],
            open: false,
            nextTransitionMs: expiry - 3600000,
          },
          ...(sellerRoutes ? Object.fromEntries(["share-a", "share-c", "share-d", "share-e", "share-f"].map((id) => [id, {
            scheduleRevision: 1, plan: { mode: "always" }, windows: [], open: true, confirmed: id < "share-d",
          }])) : {}),
        },
        items: [
          {
            shareId: "share-1",
            subdomain: "fixture-share",
            name: "Fixture",
            model: "fixture",api:"responses",supplier:"codex_oauth",quote:"fixture",eligible:true,selected:scheduled,coefficientPpm:100000,
            providerType: "codex_oauth",
            reason: ended ? "grant_expired" : scheduled ? "schedule_waiting" : listed ? "syncing" : "eligible",
            policy: ended ? { ...listed.policy, expiresAt: Date.now() - 60000 } : scheduled ? listed.policy : undefined,
            available: true,
            authorized: scheduled,
            defaultExpiresAt: expiry,
            configRevision: 1,
            grantRevision: 0,
            passthrough: false,
          },
          // Shares beside it: two in the order, one that could sell too, and two that cannot.
          ...(sellerRoutes ? [
            ["share-a", "gpt-6.1-fixture", "quota", { authorized: true, selected: true, eligible: true }],
            ["share-a", "gpt-6.1-other", "eligible", { authorized: true, eligible: true }],
            ["share-c", "gpt-6.1-fixture", "personal_only", { authorized: true, selected: true }],
            ["share-d", "gpt-6.1-fixture", "eligible", { eligible: true, available: true, requests7d: 7 }],
            ["share-e", "gpt-6.1-fixture", "rental", {}],
            ["share-f", undefined, "verification_required", {}],
          ] : []).map(([shareId, model, reason, patch]) => ({
            shareId, model, reason, subdomain: routeNames[shareId] ?? shareId + "--home", name: "", api: "responses", supplier: "openrouter",
            providerType: "openrouter", quote: shareId, coefficientPpm: 100000, eligible: false, selected: false,
            available: false, authorized: false, defaultExpiresAt: expiry, configRevision: 1, grantRevision: 0,
            passthrough: false, policy: patch.authorized ? { parallelLimit: 3, tokenPeriod: "lifetime" } : undefined, ...patch,
          })),
        ],
      });
    if (ledger && pathname === "/v1/token-market/me/conversations") {
      const before = searchParams.get("before");
      const start = before === `${conversations[49].lastMs}-${conversations[49].id}` ? 50 : 0;
      return json({ items: conversations.slice(start, start + 50), hasMore: !start });
    }
    if (ledger && pathname === "/v1/token-market/me/orders") {
      const today = Math.floor(Date.now() / day);
      const total = { requests: 3, todayRequests: 3, pendingUnits: "0", disputedUnits: "0", heldUnits: "0",
        shortfallUnits: "0", successes: 2, shortfalls: 0, cacheReads: 0, inputs: 0, cancelled: 0, dropped: 0 };
      const row = { ...order, startedMs: Date.now(), settledMs: Date.now(), keyId: "key-1", keyLabel: "CI" };
      return json({
        day: today,
        conversation: conversations.find((c) => c.id === searchParams.get("session")),
        daily: [
          { day: today, model: "gpt-6.1-other", requests: 2, units: "10800000" },
          { day: today, model: "fixture", requests: 1, units: "2160000" },
        ],
        summary: [
          { ...total, model: "gpt-6.1-other", todayUnits: "10800000", monthUnits: "10800000" },
          { ...total, model: "fixture", todayUnits: "2160000", monthUnits: "2160000" },
        ],
        items: searchParams.has("summaryOnly") ? [] : [
          { ...row, model: "gpt-6.1-other", paidUnits: "10800000", dueUnits: "10800000",
            usage: { freshInput: 10_000, output: 1_000 },
            price: { ...order.price, commissionBps: 1000, price: {
              rates: { "standard/base": { input: "1000000000", output: "2500000000" } },
              longContextThreshold: null, longContextInclusive: false } } },
          { ...row, id: "tm_" + "c".repeat(32), status: "failed", startedMs: Date.now() - day },
        ],
      });
    }
    // This seller has sold before, so the earnings row is shown.
    if (pathname.endsWith("/seller-summary"))
      return json({ ownedClients: 1, onlineClients: 1, clients: [{ id: "client-1", name: "Fixture", url: "https://fixture.test/" }],
        pendingClients: [], shareCount: 1, hasTokenListings: true, listed: 0, rented: 0, history: 0, canSell: true });
    // Simulate a receipt older than the ledger's first page.
    if (pathname.startsWith("/v1/")) return json({ items: searchParams.get("id") === id ? [order] : [], summary: [] });
    return route.abort();
  });
  await page.goto("https://fixture.test/token-market/");
  const connection = page.getByRole("dialog");
  const button = (name) => page.getByRole("button", { name, exact: true });
  // Esc never throws away typed input, so close with the button.
  const dismiss = async () => {
    await connection.locator(".modal__close-trigger, .drawer__close-trigger").click();
    await connection.waitFor({ state: "hidden" });
  };
  // A card is one model. Its drawer lists the suppliers.
  const card = (model) =>
    page.getByRole("article").filter({ has: page.getByRole("button", { name: model, exact: true }) });
  const sellers = connection.getByRole("group", { name: "选择供应商" });
  const openOffer = async (model, supplier) => {
    await card(model).getByRole("button", { name: model, exact: true }).click();
    await sellers.getByRole("button", { name: new RegExp("^" + supplier) }).click();
  };
  const connect = async (model, supplier) => {
    await openOffer(model, supplier);
    await button("获取 API Key").click();
  };
  const guide = page.getByRole("region", { name: "首次调用" });
  await guide.getByRole("button", { name: "创建 Key" }).click();
  await connection.getByText("gpt-6.1-other", { exact: true }).waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), "codex_oauth/gpt-6.1-other");
  await dismiss();
  await page.evaluate(() => {
    window.addEventListener(
      "router-open-login",
      () => {
        localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ loginEpoch: "buyer" }));
        window.dispatchEvent(new Event("router-auth-changed"));
      },
      { once: true },
    );
  });
  await button("GPT-6.1 Other").click();
  await Promise.all([
    page.waitForResponse((response) => response.url().endsWith("/token-market/models")),
    button("获取 API Key").click(),
  ]);
  await connection.getByText("gpt-6.1-other", { exact: true }).waitFor();
  assert.equal(new URL(page.url()).searchParams.get("offer"), "codex_oauth/gpt-6.1-other");
  await page.route("**/v1/token-market/me/keys", (route) => route.abort("failed"), { times: 1 });
  await button("获取 API Key").click();
  await button("重试").click();
  await connection.getByRole("heading", { name: "创建 API Key" }).waitFor();
  assert.equal(new URL(page.url()).searchParams.has("offer"), false);
  assert.equal(await connection.getByLabel("名称").inputValue(), "GPT-6.1 Other");
  assert.equal(await button("创建").isDisabled(), true);
  assert.equal(created, undefined);
  assert.equal(purchases, 0);
  await connection.getByLabel("名称").fill("Laptop");
  await connection.getByText("同意由第三方卖家处理").click();
  await connection.getByLabel("额度金额（美元）").fill("10000000.01");
  assert.equal(await button("创建").isDisabled(), true);
  await connection.getByLabel("额度金额（美元）").fill("10");
  await connection.getByText("更多限制").click();
  await button("指定日期").click();
  await connection.getByLabel("到期日期").fill("2001-01-01");
  assert.equal(await button("创建").isDisabled(), true);
  await button("长期").click();
  await button("创建").click();
  await button("显示 API Key").waitFor();
  assert.deepEqual(created.rules, {
    label: "Laptop",
    allowWebSearch: true,
    fallbackModel: null,
    scope: { codex_oauth: ["gpt-6.1-other"] },
    maxCoefficientPpm: 100_000,
    limitUnits: 86_400_000,
    limitPeriod: "month",
    expiresMs: null,
  });
  assert.equal(created.acceptPaidThirdParty, true);
  await button("其他工具").click();
  await button("复制 模型 ID").click();
  assert.equal(await page.evaluate(() => window.copiedKey), "gpt-6.1-other");
  await dismiss();
  assert.equal(await page.getByRole("tab", { name: "模型广场" }).getAttribute("aria-selected"), "true");
  // The guide to a first call follows the new key, opens it, and leaves for good once it was used.
  assert.match(await guide.locator("[aria-current=step]").innerText(), /接入工具/);
  await guide.getByRole("button", { name: "查看接入方法" }).click();
  await page.getByRole("dialog").getByText("其他工具").waitFor();
  assert.equal(reveals, 1);
  reveals = 0;
  await dismiss();
  keyCases = (k) => [{ ...k, lastUsedMs: keyNow }];
  await page.reload();
  await page.getByText("只看可用").waitFor();
  await page.waitForFunction(() => localStorage.getItem("tokenswitch_token_market_first_call_v1:buyer") === "done");
  assert.equal(await guide.count(), 0);
  keyCases = undefined;
  await page.reload();
  await page.getByText("只看可用").waitFor();
  assert.equal(await guide.count(), 0);
  keyCases = (k) => [
    { ...k, scope: null, maxCoefficientPpm: null },
    { ...k, id: "paused", label: "Paused", state: "paused", scope: null },
    { ...k, id: "capped", label: "Capped", scope: null, maxCoefficientPpm: 99999 },
    { ...k, id: "other", label: "Other", scope: { openrouter: ["gpt-6.1-other"] } },
    { ...k, id: "held", label: "Reserved", scope: null, heldUnits: "77760000" },
  ];
  await connect("GPT-6.1 Other", "OpenAI OAuth");
  await connection.getByText("Laptop", { exact: true }).waitFor();
  assert.equal(await connection.getByText(/^(Paused|Capped|Other|Reserved)$/).count(), 0);
  assert.equal(reveals, 0);
  await connection.getByRole("button", { name: "查看" }).click();
  await connection.getByText(issuedKey, { exact: true }).waitFor();
  assert.equal(reveals, 1);
  // Paste-ready commands carry the key. The screen shows it once, above them.
  const copied = async (name) => {
    await button(name).click();
    return page.evaluate(() => window.copiedKey);
  };
  assert.ok(!(await copied("复制 1. 写入 ~/.codex/config.toml")).includes(issuedKey));
  assert.ok((await copied("复制 2. 在终端运行")).includes("TOKEN_MARKET_KEY='" + issuedKey + "'"));
  await button("curl").click();
  const sample = await copied("复制 在终端运行");
  assert.match(sample, /"model":"gpt-6.1-other"/);
  assert.ok(sample.includes("Bearer " + issuedKey));
  assert.equal(await connection.getByText(issuedKey).count(), 1);
  await page.evaluate(() => {
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ loginEpoch: "second-login" }));
    window.dispatchEvent(new Event("router-auth-changed"));
  });
  await connection.waitFor({ state: "hidden" });
  assert.equal(await page.getByText(issuedKey, { exact: true }).count(), 0);
  await connect("fixture", "OpenRouter");
  await button("创建专用 Key").click();
  await connection.getByText("同意由第三方卖家处理").click();
  await button("创建").click();
  await button("显示 API Key").waitFor();
  assert.deepEqual(created.rules.scope, { openrouter: ["fixture"] });
  assert.equal(created.rules.maxCoefficientPpm, 300_000);
  await dismiss();
  keyCases = (k) => Array.from({ length: 20 }, (_, n) => ({ ...k, id: "full-" + n }));
  await connect("GPT-6.1 Other", "OpenAI OAuth");
  await connection.getByText(/已达到 20 个 Key/).waitFor();
  assert.equal(await button("创建").count(), 0);
  await dismiss();
  keyCases = undefined;
  await page.clock.install();
  await page.reload();
  await connect("GPT-6.1 Other", "OpenAI OAuth");
  await connection.getByText("同意由第三方卖家处理").click();
  assert.equal(await button("创建").isEnabled(), true);
  priceRevision = "updated-quote";
  await page.clock.fastForward(21_000);
  await connection.getByText(/报价已变化/).waitFor();
  assert.equal(await button("创建").isDisabled(), true);
  await dismiss();
  priceRevision = "fixture-quote";
  assert.equal(changed, undefined);
  assert.equal(purchases, 0);
  created = keyCases = undefined;
  reveals = 0;
  crowded = true;
  await page.reload();
  await button("只看可用").click();
  assert.equal(await page.getByRole("article").count(), 2);
  await page.getByLabel("搜索模型").fill("other OpenAI");
  assert.equal(await page.getByRole("article").count(), 1);
  await page.getByLabel("搜索模型").fill("missing");
  await button("清空筛选").click();
  assert.equal(await page.getByRole("article").count(), 2);
  assert.equal(await page.getByLabel("搜索模型").inputValue(), "");
  await openOffer("fixture", "OpenRouter");
  await sellers.getByRole("button", { name: /^OpenRouter[^]*繁忙/, pressed: true }).waitFor();
  const send = button("同意并付费体验");
  await button("体验").click();
  await connection.getByText(/当前供应商繁忙/).waitFor();
  await page.locator("textarea").fill("draft");
  assert.equal(await send.isDisabled(), true);
  // Another supplier is one click away and keeps the typed text.
  await sellers.getByRole("button", { name: /^OpenAI OAuth/ }).click();
  assert.equal(new URL(page.url()).searchParams.get("offer"), "codex_oauth/fixture");
  assert.equal(await page.locator("textarea").inputValue(), "draft");
  assert.equal(await send.isEnabled(), true);
  await dismiss();
  assert.equal(new URL(page.url()).searchParams.has("offer"), false);
  // OpenRouter is first in the catalog but busy. A model link follows the card.
  await page.goto("https://fixture.test/token-market/?model=fixture");
  await page.waitForURL(url => url.searchParams.get("offer") === "codex_oauth/fixture");
  await sellers.getByRole("button", { name: /^OpenAI OAuth/, pressed: true }).waitFor();
  await dismiss();
  assert.equal(new URL(page.url()).searchParams.has("model"), false);
  await page.goto("https://fixture.test/token-market/?model=unknown-model");
  await connection.getByRole("heading", { name: "这个模型现在没有在卖" }).waitFor();
  await connection.getByRole("button", { name: "看全部模型" }).click();
  await connection.waitFor({ state: "hidden" });
  assert.equal(new URL(page.url()).searchParams.has("model"), false);
  open = false;
  await page.goto("https://fixture.test/token-market/?offer=openrouter/fixture");
  await sellers.getByRole("button", { name: /^OpenRouter/, pressed: true }).waitFor();
  await button("体验").click();
  await connection.getByText(/market\.token\.closedNotice|Token 市场暂停接单/).waitFor();
  assert.equal(await send.isDisabled(), true);
  await dismiss();
  open = true;
  crowded = false;
  await page.reload();
  assert.equal(purchases, 0);
  for (const [label, view, marker] of [
    ["挂售", "selling", "到手价"],
    ["我的用量", "usage", "用量记录"],
    ["管理", "manage", "全站订单"],
    ["API Key", "keys", "API 地址，所有 Key 共用"],
    ["模型广场", "catalog", "只看可用"],
  ]) {
    await page.getByRole("tab", { name: label, exact: true }).click();
    await page.getByText(marker, { exact: true }).first().waitFor();
    assert.equal(new URL(page.url()).searchParams.get("view"), view);
  }
  // The owner's audit, risk and settings are pages of one tab.
  await page.getByRole("tab", { name: "管理", exact: true }).click();
  const audited = async (action) => {
    const [request] = await Promise.all([page.waitForRequest((r) => r.url().includes("/orders?")), action()]);
    return new URL(request.url()).searchParams;
  };
  for (const [label, meaning, flag] of [
    ["短收", "实收低于应收", "shortfall"],
    ["账差", "未通过对账", "mismatch"],
    ["待处理争议", "买家已提交争议", "claimed"],
  ]) {
    await page.getByRole("button", { name: /状态/ }).first().tap();
    const option = page.getByRole("option").filter({ hasText: meaning });
    const query = await audited(() => option.click());
    assert.equal(query.get(flag), "true", label);
    assert.equal(query.has("status"), false);
  }
  // One box finds an order, a person or a failure by the name on screen.
  await page.getByLabel("搜索订单").fill("上游超时");
  const byFailure = await audited(async () => {});
  assert.equal(byFailure.get("q"), "上游超时");
  assert.equal(byFailure.get("codes"), "upstream_timeout");
  for (const [label, section, marker] of [
    ["风控", "risk", "没有待复核订单"],
    ["设置", "settings", "GPT-6.1 Fixture"],
    ["审计", "audit", "全站订单"],
  ]) {
    await page.getByRole("tab", { name: label }).click();
    await page.getByText(marker, { exact: true }).first().waitFor();
    assert.equal(new URL(page.url()).searchParams.get("tab"), section);
  }
  // Every request with the Shares it went through, and why.
  await page.getByRole("tab", { name: "链路" }).click();
  // First the order of the Shares, which the owner may change.
  const queue = page.getByRole("list", { name: "GPT-6.1 Fixture 的接单顺序" }).getByRole("listitem");
  await queue.nth(2).waitFor();
  assert.equal(new URL(page.url()).searchParams.get("tab"), "routes");
  assert.match(await queue.nth(0).innerText(), /alpha--home[^]*上游限流[^]*预计 .* 恢复[^]*失败 6[^]*冷却 6 次 · 最近/);
  assert.match(await queue.nth(1).innerText(), /beta--home[^]*下一单[^]*b\*\*\*@x\.test[^]*剩 15%[^]*可接单[^]*Chat[^]*并发已满[^]*并发 1 \/ 2/);
  assert.match(await queue.nth(2).innerText(), /gamma--home[^]*只给自己用[^]*先只给自己用[^]*冷却 0 次/);
  // The models on the left, each with its state in one line.
  const models = page.getByRole("navigation", { name: "模型" });
  const [busiest, stopped] = [/^GPT-6\.1 Fixture/, /^GPT-6\.1 Rest/].map((name) => models.getByRole("button", { name }));
  assert.match(await busiest.innerText(), /下一单 beta--home[^]*1 \/ 3[^]*冷却 6/);
  assert.equal(await busiest.getAttribute("aria-current"), "true");
  assert.match(await stopped.innerText(), /预计 .* 恢复 · 上游限流[^]*0 \/ 1[^]*冷却 6/);
  assert.match(await models.innerText(), /没有 Share 挂售[^]*GPT-6\.1 Other/);
  await stopped.click();
  await page.getByRole("list", { name: "GPT-6.1 Rest 的接单顺序" }).waitFor();
  assert.equal(await page.getByRole("list", { name: /的接单顺序$/ }).count(), 1);
  // On a phone the Shares replace the list until one goes back.
  const phoneStyles = await loadStyles();
  await page.setViewportSize({ width: 390, height: 844 });
  await models.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "返回模型列表" }).click();
  await busiest.click();
  await queue.nth(2).waitFor();
  await page.setViewportSize({ width: 1280, height: 900 });
  await models.waitFor();
  await Promise.all(phoneStyles.map((style) => style.evaluate((node) => node.remove())));
  await queue.nth(1).getByRole("button", { name: /把 beta--home 移到最前/ }).click();
  await page.getByText("手动顺序", { exact: true }).waitFor();
  assert.match(await queue.nth(0).innerText(), /beta--home/);
  // The arrow keys on the handle do the same. Wait for the save before.
  const handle = page.getByRole("button", { name: /^调整 gamma--home 的顺序/ });
  await page.waitForFunction((el) => !el.disabled, await handle.elementHandle());
  await handle.press("ArrowUp");
  await page.waitForFunction(() => /gamma--home/.test(document.querySelectorAll("ol[aria-label] > li")[1]?.innerText));
  const automatic = page.getByRole("button", { name: "恢复自动顺序" });
  await page.waitForFunction((el) => !el.disabled, await automatic.elementHandle());
  await automatic.click();
  await automatic.waitFor({ state: "hidden" });
  assert.match(await queue.nth(0).innerText(), /alpha--home/);
  assert.deepEqual(
    arranged.splice(0).map(([own, x]) => [own, x.model, x.revision, x.shares.join()]),
    [
      [false, "gpt-6.1-fixture", 0, "share-b,share-a,share-c"],
      [false, "gpt-6.1-fixture", 1, "share-b,share-c,share-a"],
      [false, "gpt-6.1-fixture", 2, ""],
    ],
  );
  await page.getByRole("tab", { name: "实时" }).click();
  await page.getByText("1 / 2", { exact: true }).waitFor();
  const live = page.getByRole("button", { name: /alpha--home.*Share 并发已满.*beta--home.*已等 45 秒/ });
  await live.waitFor();
  await page.getByRole("button", { name: /暂无可用卖家/ }).getByText("并发已满 ×2、离线").waitFor();
  await live.click();
  await page.getByRole("dialog").getByText("当时的 2 个 Share").waitFor();
  await page.getByRole("dialog").getByText("第 2 次选路").waitFor();
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  const flow = page.getByRole("group", { name: /请求流向/ });
  await flow.getByRole("button", { name: /^beta--home/ }).click();
  await page.getByRole("button", { name: "取消筛选 beta--home" }).waitFor();
  await page.getByRole("button", { name: "只看异常" }).click();
  await page.getByRole("button", { name: "下一页" }).click();
  await page.getByText("较早的请求，不自动刷新").waitFor();
  assert.ok(routeQueries.includes("share=share-b&problem=true&before=1799999900000-r7"), routeQueries.join(" "));
  await page.getByRole("button", { name: "取消筛选 beta--home" }).click();
  await page.getByText("较早的请求，不自动刷新").waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "只看异常" }).click();
  // The conversation behind a request, then how conversations and people spread.
  await live.click();
  await page.getByRole("dialog").getByRole("button", { name: "此会话的请求" }).click();
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "取消筛选 会话 abcdef" }).waitFor();
  await page.getByRole("tab", { name: "会话" }).click();
  await page.getByText("其中 1 次原 Share 仍可用").waitFor();
  const reason = page.getByRole("region", { name: "换 Share 的原因" }).getByRole("listitem");
  assert.match(await reason.nth(0).innerText(), /有更便宜的供应商\s*可避免\s*1/);
  await page.getByRole("button", { name: /b@x\.test.*alpha--home.*并发已满.*beta--home.*换了 2 次/ }).click();
  await page.getByRole("tab", { name: "实时", selected: true }).waitFor();
  assert.ok(routeQueries.at(-1).includes("session=abcdef0123456789"), routeQueries.at(-1));
  await page.getByRole("tab", { name: "用户" }).click();
  await page.getByText("单日最多 6").waitFor();
  const ranked = page.getByRole("region", { name: /嫌疑排名/ }).getByRole("listitem");
  assert.match(
    await ranked.innerText(),
    /高度可疑[^]*用过 3 个账号，2 个随后出事（67%）。同类账号整体 4%[^]*已停止为其补充新账号/,
  );
  await page.getByRole("button", { name: /^beta--home\s*25%/ }).click();
  await page.getByRole("button", { name: "取消筛选 beta--home" }).waitFor();
  assert.ok(routeQueries.at(-1).includes("account=pool-b"), routeQueries.at(-1));
  await page.getByRole("tab", { name: "账号", exact: true }).click();
  const incidents = page.getByRole("region", { name: /风控事件/ });
  await incidents.getByText("账号被封").waitFor();
  await incidents.getByRole("button", { name: /高度可疑\s*b@x\.test\s*100%/ }).waitFor();
  assert.equal(await incidents.getByRole("listitem").count(), 1);
  await incidents.getByRole("button", { name: "包括已恢复和误报" }).click();
  await incidents.getByText("已恢复", { exact: true }).waitFor();
  await page.getByRole("button", { name: "标记", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "登录失效" }).click();
  await page.getByRole("dialog").getByRole("textbox", { name: "说明" }).fill("收到邮件");
  await page.getByRole("dialog").getByRole("button", { name: "保存标记" }).click();
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  await incidents.getByRole("button", { name: "误报", exact: true }).first().click();
  await page.getByRole("dialog").getByRole("textbox", { name: "原因" }).fill("测试");
  await page.getByRole("dialog").getByRole("button", { name: "标为误报" }).click();
  await page.getByText("最近 30 天没有账号被封或登录失效").waitFor();
  assert.deepEqual(accountMarks, [
    ["mark_account", "pool-a", "login_lost", "收到邮件"],
    ["dismiss_account_event", "7", undefined, "测试"],
  ]);
  assert.equal(await page.getByRole("tab", {name:/供给准入/}).count(),0);
  assert.equal(configured, undefined);
  // Saving while the market is open needs the resale confirmation.
  await page.getByRole("tab", { name: "设置" }).click();
  await page.getByText("$0.20 / $1.00", { exact: true }).waitFor();
  // A supplier's discount covers its models, and one model may have its own.
  const openai = page.getByRole("region", { name: "OpenAI OAuth" });
  const router = page.getByRole("region", { name: "OpenRouter" });
  const popup = page.getByRole("dialog");
  const apply = () => popup.getByRole("button", { name: "确定", exact: true }).click();
  await page.getByRole("button", { name: "添加供应商" }).click();
  const findProvider = popup.getByRole("searchbox", { name: "搜索供应商" });
  const confirmSupplier = popup.getByRole("button", { name: "确定", exact: true });
  assert.equal(await confirmSupplier.isDisabled(), true);
  assert.equal(await popup.getByRole("button", { name: "OpenAI OAuth" }).count(), 0);
  assert.equal(await popup.getByRole("button", { name: "OpenRouter" }).count(), 0);
  if (process.argv.includes("--styles")) {
    const styles = await loadStyles();
    for (const width of [360, 1280]) {
      await page.setViewportSize({ width, height: 780 });
      const last = popup.getByRole("group", { name: "供应商列表" }).getByRole("button").last();
      await last.scrollIntoViewIfNeeded();
      assert.ok(await popup.evaluate((dialog) => {
        const choices = [...dialog.querySelectorAll("button[aria-pressed]")];
        return choices.length > 30 && dialog.scrollWidth <= dialog.clientWidth + 1 && choices.every((choice) => {
          const box = choice.getBoundingClientRect();
          return box.left >= 0 && box.right <= innerWidth && box.height >= 35;
        });
      }), "supplier picker overflows at " + width);
    }
    for (const style of styles) await style.evaluate((node) => node.remove());
    await page.setViewportSize({ width: 390, height: 844 });
  }
  await findProvider.fill("自定义");
  await popup.getByText("未找到匹配的供应商").waitFor();
  await findProvider.fill("No matches");
  await popup.getByText("未找到匹配的供应商").waitFor();
  assert.equal(await confirmSupplier.isDisabled(), true, "never stage a selection hidden by search");
  await findProvider.fill("devin");
  await popup.getByRole("button", { name: "Devin OAuth" }).click();
  await popup.getByRole("checkbox", { name: /Messages/ }).waitFor();
  await apply();
  const devin = page.getByRole("region", { name: "Devin OAuth" });
  await devin.getByText("Responses").waitFor();
  assert.equal(await devin.getByRole("button", { name: "添加模型" }).count(), 1);
  await openai.getByRole("button", { name: "编辑供应商" }).click();
  await popup.getByRole("checkbox", {name:/Chat Completions/}).waitFor();
  await popup.getByLabel("售价折扣").fill("2");
  await popup.getByText("$0.40").waitFor();
  await apply();
  await openai.getByText("$0.40 / $2.00", { exact: true }).waitFor();
  await openai.getByRole("button", { name: "修改", exact: true }).click();
  // A supplier's row only ever edits that supplier.
  assert.equal(await popup.getByText("OpenRouter").count(), 0);
  assert.equal(await popup.getByRole("button", { name: "从该供应商移除" }).count(), 0);
  await popup.getByRole("button", { name: "Close" }).or(popup.getByRole("button", { name: "关闭" })).first().click();
  await openai.getByRole("button", { name: "添加模型" }).click();
  await popup.getByLabel("模型 ID").fill("gpt-6.1-fixture");
  await popup.getByText(/这个供应商已有该模型/).waitFor();
  assert.equal(await confirmSupplier.isDisabled(), true);
  await popup.getByRole("button", { name: "Close" }).or(popup.getByRole("button", { name: "关闭" })).first().click();
  // A model that another supplier sells joins it instead of failing.
  await router.getByRole("button", { name: "添加模型" }).click();
  assert.equal(await popup.getByText("OpenAI OAuth").count(), 0);
  await popup.getByLabel("模型 ID").fill("gpt-6.1-fixture");
  await popup.getByText(/OpenAI OAuth 已在出售该模型/).waitFor();
  await popup.getByLabel("售价折扣").fill("0.5");
  await apply();
  await router.getByText("$0.10 / $0.50", { exact: true }).waitFor();
  await router.getByText("单独 · 0.5 折").waitFor();
  // Edits wait in a draft that survives a look at another tab.
  await openai.getByText("$0.40 / $2.00", { exact: true }).waitFor();
  // Custom sources: every review is listed, and a new one prices its model at once.
  const custom = page.getByRole("region", { name: /自定义来源/ });
  await custom.getByText("verified--relay").waitFor();
  await custom.getByText("已到期", { exact: true }).waitFor();
  await custom.getByRole("button", { name: "核验来源" }).click();
  await popup.getByLabel(/Share ID/).fill("share-relay");
  await popup.getByRole("button", { name: "查找" }).click();
  await popup.getByText("relay--home").waitFor();
  assert.equal(await popup.getByRole("checkbox", { name: "Responses", exact: true }).isChecked(), true);
  assert.equal(await popup.getByRole("checkbox", { name: "gpt-6.1-fixture" }).isChecked(), true);
  await popup.getByLabel("GPT-6.1 Fixture 折扣").fill("0.4");
  await popup.getByLabel(/公开说明/).fill("已核对账号");
  await popup.getByRole("button", { name: "加入草稿" }).click();
  await custom.getByText("share-relay").waitFor();
  await custom.getByText("单独 · 0.4 折").waitFor();
  assert.equal(configured, undefined);
  await page.getByRole("tab", { name: "模型广场", exact: true }).click();
  await page.getByRole("tab", { name: "管理", exact: true }).click();
  await page.getByRole("tab", { name: "设置" }).click();
  await page.getByText("5 项修改未保存").waitFor();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  const save = page.getByRole("dialog").getByRole("button", { name: "保存", exact: true });
  await popup.getByText("2 折", { exact: true }).waitFor();
  await popup.getByText("+ 0.5 折", { exact: true }).waitFor();
  assert.equal(await save.isDisabled(), true, "resale confirmation is required");
  await page.getByRole("dialog").getByRole("checkbox").check();
  await save.click();
  await page.getByText("设置已保存").waitFor();
  assert.match(configured.operationId, /^[a-f0-9-]{36}$/);
  const [reviewed] = configured.verifications;
  assert.equal(reviewed.shareId, "share-relay");
  assert.deepEqual([reviewed.apis, reviewed.models], [["responses", "chat"], ["gpt-6.1-fixture"]]);
  delete configured.verifications;
  assert.deepEqual(configured, {
    operationId: configured.operationId,
    priceStamp: "test-tariff",
    enabled: true,
    apiRules: { ...market.apiRules, devin_oauth: ["responses", "messages", "chat"], router_verified: ["responses", "chat"] },
    suppliers: { codex_oauth: 200_000, openrouter: 300_000, devin_oauth: 100_000, router_verified: 100_000 },
    products: [{ ...market.products[0], apiRules:{}, sources: { codex_oauth: null, openrouter: 50_000, router_verified: 40_000 } }],
    rightsConfirmed: true,
    revision: 1,
  });
  await openai.getByText("$0.40 / $2.00", { exact: true }).waitFor();
  // Defaults are visible next to the button and can be edited in place.
  await page.getByRole("tab", { name: "挂售", exact: true }).click();
  await button("设置并挂售").click();
  await connection.getByLabel("以后「OpenAI OAuth」新增的模型也自动挂售").waitFor();
  await connection.getByText(/额度\s*不限 · 并发\s*3/).click();
  await page.getByLabel("并发", { exact: true }).fill("4");
  await connection.getByText(/额度\s*不限 · 并发\s*4/).waitFor();
  // The end of a listing is spelled out, and never blocks on a hidden rule.
  const ends = connection.getByRole("group", { name: "自动下架", exact: true });
  await connection.locator("summary", { hasText: "不自动下架" }).click();
  await ends.getByRole("button", { name: "不自动下架", pressed: true }).waitFor();
  // Only one group of settings is open at a time.
  await connection.getByLabel("并发", { exact: true }).waitFor({ state: "hidden" });
  await connection.getByText("一直接单，直到你手动下架").waitFor();
  await ends.getByRole("button", { name: "指定时间" }).click();
  await connection.getByLabel("自动下架时间").fill("2001-01-01T00:00");
  await connection.getByText("请选择晚于现在的时间").waitFor();
  assert.equal(await connection.getByRole("button", { name: "一键挂售" }).isDisabled(), true);
  await ends.getByRole("button", { name: "24 小时后" }).click();
  await connection.getByText("全天接单", { exact: true }).click();
  await connection.getByRole("button", { name: /每天夜间/ }).click();
  await connection.getByText("结束 · 次日").waitFor();
  await connection.getByText(/自动下架前只有 1 个时段/).waitFor();
  await connection.getByRole("button", { name: "按时段挂售" }).click();
  await page.getByText("同步中", { exact: true }).waitFor();
  assert.deepEqual(listed.policy, { parallelLimit: 4, tokenPeriod: "lifetime", expiresAt: expiry });
  assert.deepEqual(listed.selected,[{api:"responses",supplier:"codex_oauth",model:"fixture",quote:"fixture",follow:false}]);
  assert.equal(listed.scheduleEdit.expectedScheduleRevision, 0);
  assert.deepEqual(listed.scheduleEdit.plan.rules, [
    { days: [1, 2, 3, 4, 5, 6, 7], startMinute: 1320, endMinute: 480 },
  ]);
  scheduled = sellerRoutes = true;
  await page.goto("https://fixture.test/token-market/?view=selling&share=share-1");
  await connection.getByText("挂售设置", { exact: true }).waitFor();
  assert.equal(hours, undefined);
  await page.getByText("等待时段", { exact: true }).first().waitFor();
  await connection.getByText(/^接单时段 /).click();
  await connection.getByRole("button", { name: "全天", exact: true }).click();
  await connection.getByRole("button", { name: "保存", exact: true }).click();
  await connection.waitFor({ state: "hidden" });
  assert.deepEqual(hours.scheduleEdit, { expectedScheduleRevision: 2, plan: { mode: "always" } });
  assert.equal(hours.policy, undefined);
  // A seller arranges their own Shares, and sees only how many others there are.
  const mine = page.getByRole("region", { name: /^Share 路由表/ });
  const entry = (name) => mine.getByRole("navigation", { name: "模型" }).getByRole("button", { name });
  // What waits for the seller comes first. Models follow, then the Shares that are not listed.
  assert.match(
    (await mine.getByRole("navigation", { name: "模型" }).getByRole("button").allInnerTexts()).join("\n"),
    /^需要处理[^]*\nGPT-6\.1 Fixture[^]*\nfixture[^]*\n可挂售[^]*\n暂不可挂售/,
  );
  assert.match(await entry(/^需要处理/).innerText(), /只给自己用[^]*1/);
  await entry(/^暂不可挂售/).click();
  assert.match(await mine.getByRole("listitem").filter({ hasText: "share-f--home" }).innerText(), /待核验[^]*申请核验/);
  assert.match(await entry(/^GPT-6\.1 Fixture/).innerText(), /1 \/ 3[^]*可挂售 1/);
  await entry(/^GPT-6\.1 Fixture/).click();
  const ownQueue = mine.getByRole("list", { name: "GPT-6.1 Fixture 的接单顺序" }).locator(":scope > li");
  assert.match(await ownQueue.nth(0).innerText(), /1\/3[^]*alpha--home[^]*到手 0\.9 折[^]*上游限流[^]*今日净收益[^]*额度 不限[^]*挂售设置/);
  assert.match(await ownQueue.nth(1).innerText(), /3\/3[^]*gamma--home[^]*到手 1\.8 折[^]*只给自己用[^]*关闭「先只给自己用」/);
  // Listing and unlisting happen in the same place.
  const ready = mine.getByRole("region", { name: /^可挂售/ }).getByRole("listitem");
  assert.match(await ready.innerText(), /share-d--home[^]*7 次请求[^]*设置并挂售/);
  assert.match(await mine.getByRole("region", { name: /^暂不可挂售/ }).innerText(), /share-e--home[^]*出租中/);
  await ready.getByRole("button", { name: "设置并挂售" }).click();
  // Untouched defaults close with Esc. An edit does not.
  await connection.getByText("share-d--home").waitFor();
  await connection.getByText("允许新买家免费试用", { exact: true }).click();
  await page.keyboard.press("Escape");
  await connection.getByText("share-d--home").waitFor();
  await connection.locator(".modal__close-trigger").click();
  await connection.waitFor({ state: "hidden" });
  await ready.getByRole("button", { name: "设置并挂售" }).click();
  await connection.getByText("share-d--home").waitFor();
  await page.keyboard.press("Escape");
  await connection.waitFor({ state: "hidden" });
  await ownQueue.nth(0).getByRole("button", { name: /^挂售详情/ }).click();
  await ownQueue.nth(0).getByRole("button", { name: "下架" }).click();
  await connection.getByRole("button", { name: "确认下架" }).waitFor();
  await page.keyboard.press("Escape");
  await connection.waitFor({ state: "hidden" });
  await mine.getByText("你的 2 个").waitFor();
  await mine.getByText("全市场 1 / 3 个可接单").waitFor();
  assert.equal(await mine.getByText("beta--home").count(), 0);
  await ownQueue.nth(1).getByRole("button", { name: /第 3，共 3 · 把 gamma--home 移到最前/ }).click();
  await mine.getByRole("button", { name: "恢复自动顺序" }).waitFor();
  assert.deepEqual(arranged.splice(0), [[true, { model: "gpt-6.1-fixture", revision: 0, shares: ["share-c", "share-a"] }]]);
  sellerRoutes = false;
  // An ended listing says why, and can be listed again without other edits.
  const first = listed;
  ended = true;
  await page.reload();
  await page.getByText("已自动下架", { exact: true }).first().waitFor();
  await button("重新挂售").click();
  await connection.locator("summary", { hasText: "不自动下架" }).waitFor();
  await connection.getByRole("button", { name: "重新挂售", exact: true }).click();
  await connection.waitFor({ state: "hidden" });
  assert.equal(listed.policy.expiresAt, undefined);
  assert.equal(listed.selected.length, 1);
  ended = false;
  listed = first;
  await page.reload();
  await button("收益明细").click();
  assert.equal(await button("收益明细").getAttribute("aria-pressed"), "true");
  assert.equal(new URL(page.url()).searchParams.get("view"), "selling");
  assert.equal(new URL(page.url()).searchParams.get("tab"), "earnings");
  await page.reload();
  await page.getByRole("button", { name: "收益明细", pressed: true }).waitFor();
  await button("我的挂售").click();
  assert.equal(new URL(page.url()).searchParams.has("tab"), false);
  // A new key is limited to $10 a month unless the buyer says otherwise.
  await page.getByRole("tab", { name: "API Key", exact: true }).click();
  await page.getByRole("button", { name: "创建 Key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("名称").fill("CI");
  await dialog.getByRole("button", { name: "指定供应商和模型" }).click();
  // A whole supplier, then all of it but one model, plus one model elsewhere.
  const group = (name) => dialog.getByRole("group", { name, exact: true });
  await group("OpenAI OAuth")
    .getByRole("checkbox", { name: /OpenAI OAuth/ })
    .check();
  await dialog.getByText("会话进行中不换供应商").waitFor({ state: "detached" });
  await group("OpenRouter")
    .getByRole("checkbox", { name: /^fixture/ })
    .check();
  await dialog.getByText("会话进行中不换供应商").waitFor();
  await group("OpenAI OAuth").getByRole("checkbox", { name: /Other/ }).uncheck();
  await group("OpenAI OAuth").getByText("1 / 2").waitFor();
  const create = dialog.getByRole("button", { name: "创建", exact: true });
  assert.equal(await create.isDisabled(), true, "consent is required");
  await dialog.getByText("同意由第三方卖家处理").click();
  await dialog.getByText("更多限制").click();
  const cap = dialog.getByLabel(/最高价格/);
  await cap.fill("0.000001");
  assert.equal(await create.isDisabled(), true, "Chinese price cap accepts up to five decimals");
  await cap.fill("1");
  await create.click();
  await dialog.getByRole("button", { name: "显示 API Key" }).click();
  await dialog.getByText(issuedKey, { exact: true }).waitFor();
  await dialog.getByRole("button", { name: "隐藏 API Key" }).click();
  await dialog.getByText(issuedKey, { exact: true }).waitFor({ state: "detached" });
  await dialog.getByRole("button", { name: "复制 API Key" }).click();
  assert.equal(await page.evaluate(() => window.copiedKey), issuedKey);
  await dialog.getByRole("button", { name: "关闭", exact: true }).last().click();
  assert.deepEqual(created, {
    acceptPaidThirdParty: true,
    rules: {
      label: "CI",
      allowWebSearch: true,
      fallbackModel: null,
      scope: { codex_oauth: ["fixture"], openrouter: ["fixture"] },
      maxCoefficientPpm: 100_000,
      limitUnits: 86_400_000,
      limitPeriod: "month",
      expiresMs: null,
    },
  });
  await page.getByText("$1.00", { exact: true }).waitFor();
  const keyRow = (name) => page.getByRole("listitem").filter({ has: page.getByRole("heading", { name, exact: true }) });
  const sharedModel = (row, n) => row.getByRole("button", { name: "fixture · " + n + " 家供应商", exact: true });
  const shared = sharedModel(keyRow("CI"), 2);
  assert.equal(await keyRow("CI").getByText("fixture", { exact: true }).filter({ visible: true }).count(), 1);
  await shared.getByText("2", { exact: true }).waitFor();
  await shared.getByText("fixture").hover();
  const hint = page.getByRole("tooltip");
  const supplierName = (name) => hint.getByText(name, { exact: true }).filter({ visible: true });
  await supplierName("OpenAI OAuth").waitFor();
  await supplierName("OpenRouter").waitFor();
  await page.mouse.move(0, 0);
  await hint.waitFor({ state: "hidden" });
  await keyRow("CI").getByRole("button", { name: "查看", exact: true }).focus();
  await page.keyboard.press("Shift+Tab");
  await hint.waitFor();
  await page.keyboard.press("Escape");
  await hint.waitFor({ state: "hidden" });
  const progress = (row) =>
    row
      .getByRole("progressbar")
      .evaluateAll((bars) => bars.map((bar) => [bar.getAttribute("aria-label"), bar.getAttribute("aria-valuenow")]));
  assert.deepEqual(await progress(page), [["已用额度", "10"]]);
  assert.equal(await page.getByRole("progressbar", { name: "已用额度" }).locator("span").count(), 2);
  assert.equal(reveals, 0, "the list never fetches raw keys");
  const usageKey = page.getByRole("button", { name: /API Key/ });
  const ordersQuery = async (action) => {
    const [request] = await Promise.all([page.waitForRequest((r) => r.url().includes("/me/orders?")), action()]);
    return new URL(request.url()).searchParams;
  };
  const byKey = await ordersQuery(() => button("用量").click());
  assert.equal(byKey.get("key"), "key-1");
  assert.equal(await button("按对话").getAttribute("aria-pressed"), "true");
  await usageKey.getByText(/CI/).waitFor();
  // Filters apply at once. There is no button to press.
  const resetQuery = await ordersQuery(() => button("清空筛选").click());
  assert.equal(resetQuery.has("key"), false);
  await usageKey.getByText("所有 Key").waitFor();
  await usageKey.click();
  const filteredQuery = await ordersQuery(() => page.getByRole("option", { name: "网页体验" }).click());
  assert.equal(filteredQuery.get("key"), "web");
  await page.getByText("没有符合筛选条件的对话").waitFor();
  await button("按请求").click();
  await page.getByText("没有符合筛选条件的订单").waitFor();
  await button("按对话").click();
  await page.getByLabel("订单 ID").pressSequentially("tm_x");
  const typedQuery = await ordersQuery(async () => {});
  assert.equal(typedQuery.get("id"), "tm_x", "typing sends one request when it settles");
  assert.equal(await button("按请求").getAttribute("aria-pressed"), "true");
  // Leaving the page drops its filters.
  ledger = true;
  await page.getByRole("tab", { name: "挂售", exact: true }).click();
  await page.getByRole("tab", { name: "我的用量", exact: true }).click();
  await usageKey.getByText("所有 Key").waitFor();
  const bought = page.getByRole("region", { name: "用量记录" });
  await bought.getByRole("button", { name: /状态/ }).click();
  await page.getByRole("option", { name: "失败", exact: true }).click();
  assert.equal(await button("按请求").getAttribute("aria-pressed"), "true");
  await button("清空筛选").click();
  await bought.getByRole("button", { name: "下一页" }).click();
  const task = bought.getByRole("button", { name: /Codex/ });
  for (const browserBack of [false, true]) {
    await task.focus();
    const y = await page.evaluate(() => window.scrollY);
    const detail = await ordersQuery(() => page.keyboard.press("Enter"));
    assert.equal(detail.get("session"), conversations[61].id);
    assert.equal(new URL(page.url()).searchParams.get("conversation"), conversations[61].id);
    await bought.getByText(/这次对话.*2 次.*\$1\.25/).waitFor();
    await bought.getByRole("listitem").first().waitFor();
    if (browserBack) await page.goBack();
    else await bought.getByRole("button", { name: "返回" }).click();
    await page.waitForFunction(({ id, y }) => document.activeElement?.id === "tm-conversation-" + id &&
      Math.abs(window.scrollY - y) <= 1, { id: conversations[61].id, y });
    await bought.getByText("第 2 页").waitFor();
    assert.equal(new URL(page.url()).searchParams.has("conversation"), false);
  }
  // A week by model until something is older. Arrow keys read a day, a model filters the orders.
  const chart = page.getByRole("figure");
  await chart.getByRole("group", { name: /近 7 天实付/ }).focus();
  await page.keyboard.press("ArrowLeft");
  const tooltip = chart.getByRole("status");
  await tooltip.getByText("$1.5000", { exact: true }).waitFor();
  await tooltip.getByText("GPT-6.1 Other").waitFor();
  await tooltip.getByText("3 次请求").waitFor();
  await page.keyboard.press("ArrowLeft");
  await tooltip.getByText("0 次请求").waitFor();
  await page.keyboard.press("Escape");
  await tooltip.waitFor({ state: "detached" });
  await chart.getByRole("button", { name: "30 天" }).click();
  await chart.getByRole("group", { name: /近 30 天实付/ }).waitFor({ state: "attached" });
  const byModel = await ordersQuery(() => chart.getByRole("button", { name: "GPT-6.1 Other" }).click());
  assert.equal(byModel.get("model"), "gpt-6.1-other");
  await bought.getByText("含其他模型").first().waitFor();
  await button("按请求").click();
  await bought.getByRole("listitem").getByText("成功", { exact: true }).first().waitFor();
  assert.equal(await bought.getByRole("listitem").count(), 2);
  const [newest] = await bought.getByRole("listitem").allInnerTexts();
  assert.match(newest.replace(/\s+/g, " "), /GPT-6\.1 Other.*\$1\.2500.*CI.*1\.1万.*成功/);
  await bought.getByRole("listitem").first().getByRole("button").click();
  await page.getByRole("dialog").getByText("$1.25", { exact: true }).first().waitFor();
  // The bill multiplies out to what was paid.
  const bill = page.getByRole("dialog").getByRole("region", { name: "账单" });
  assert.deepEqual(await bill.getByRole("cell").allTextContents(), [
    ...["10,000", "$100.00", "$1.00"],
    ...["1,000", "$250.00", "$0.25"],
    "$1.25",
  ]);
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  ledger = false;
  await page.getByRole("tab", { name: "API Key" }).click();
  await page.getByRole("tab", { name: "我的用量", exact: true }).click();
  assert.equal(await button("按请求").getAttribute("aria-pressed"), "true");
  await button("按对话").click();
  await page.getByRole("tab", { name: "API Key" }).click();
  await page.reload();
  await page.getByRole("button", { name: "查看", exact: true }).click();
  await dialog.getByText(issuedKey, { exact: true }).waitFor();
  assert.equal(reveals, 1);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  assert.equal(await page.getByText(issuedKey, { exact: true }).count(), 0);
  legacyKey = true;
  await page.getByRole("button", { name: "查看", exact: true }).click();
  await dialog.getByText(/这是升级前创建的 Key/).waitFor();
  assert.equal(await dialog.getByRole("button", { name: "复制 API Key" }).count(), 0);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  legacyKey = false;
  // Pausing sends the saved rules, not what is typed in the form.
  await page.getByRole("button", { name: "管理", exact: true }).click();
  await dialog.getByLabel("名称").fill("unsaved");
  await dialog.getByRole("button", { name: "暂停", exact: true }).click();
  await page.getByText("已暂停", { exact: true }).waitFor();
  assert.deepEqual(changed, { rules: created.rules, paused: true, revision: 1 });
  // A daily cap still follows UTC midnight if the key expires earlier.
  // A cumulative cap has no reset and may not have an end at all.
  keyCases = (key) => {
    const total = { ...key, paused: false, state: "active", limitPeriod: "total", periodStartMs: null, resetsMs: null };
    return [
      {
        ...key,
        id: "daily",
        label: "Daily",
        limitPeriod: "day",
        periodStartMs: keyNow - day / 2,
        resetsMs: keyNow + day / 2,
        expiresMs: keyNow + day / 4,
        paused: false,
        state: "exhausted",
        spentUnits: "86399999",
      },
      {
        ...total,
        id: "finite",
        label: "Finite",
        expiresMs: keyNow + 3 * day,
        scope: { codex_oauth: null, openrouter: ["fixture"] },
      },
      {
        ...total,
        id: "expired",
        label: "Expired",
        expiresMs: keyNow - 1,
        state: "expired",
        scope: { openrouter: ["fixture"] },
      },
      { ...total, id: "ongoing", label: "Ongoing", scope: null },
      {
        ...total,
        id: "unlimited",
        label: "Unlimited",
        limitUnits: null,
        expiresMs: keyNow + day,
        scope: {
          codex_oauth: ["fixture", "gpt-6.1-other", "old-model", "hidden-model"],
          openrouter: ["fixture"],
          github_copilot: ["fixture"],
        },
      },
      { ...total, id: "early", label: "Early", createdMs: keyNow - 1, expiresMs: keyNow + day },
      { ...total, id: "late", label: "Late", expiresMs: keyNow + 1 },
    ];
  };
  await page.reload();
  await keyRow("Daily").getByText("剩余不足 $0.10").waitFor();
  assert.deepEqual(await progress(keyRow("Daily")), [["已用额度", "100"]]);
  assert.equal((await keyRow("Daily").innerText()).match(/重置/g)?.length, 1);
  await keyRow("Finite").getByText(/^有效期至/).waitFor();
  await keyRow("Expired").getByText(/^到期于/).waitFor();
  assert.equal(await keyRow("Ongoing").getByText(/有效期|到期|重置/).count(), 0);
  await keyRow("Unlimited").getByText("不限额度").waitFor();
  assert.deepEqual(await progress(keyRow("Unlimited")), []);
  // Include a wildcard supplier only if it offers that model. A supplier
  // outside this key's scope must not contribute to the count.
  await keyRow("Finite").getByTitle("OpenAI OAuth · 全部模型").waitFor();
  await sharedModel(keyRow("Finite"), 2).waitFor();
  await keyRow("Expired").getByTitle("OpenRouter · fixture").waitFor();
  assert.equal(
    await keyRow("Expired")
      .getByRole("button", { name: /供应商/ })
      .count(),
    0,
  );
  await keyRow("Ongoing").getByText("全部，含自定义来源及未来新增").waitFor();
  // Three suppliers still take one of the three visible slots. Keep the
  // retired grant identifiable, even when another supplier is still listed.
  const overflow = keyRow("Unlimited");
  await overflow.getByText("+1", { exact: true }).waitFor();
  const three = sharedModel(overflow, 3);
  await three.tap();
  await supplierName("GitHub Copilot").waitFor();
  assert.equal(await hint.getByText("已下架", { exact: true }).count(), 1);
  await overflow.getByRole("heading").tap();
  await hint.waitFor({ state: "hidden" });
  keyCases = undefined;
  await page.getByRole("tab", { name: "模型广场", exact: true }).click();
  // One card per model. The cheapest usable supplier leads it.
  const suppliers = page.getByRole("group", { name: "供应商", exact: true });
  assert.deepEqual(await suppliers.getByRole("button").allInnerTexts(), ["全部", "OpenAI OAuth", "OpenRouter"]);
  const count = (n) => page.waitForFunction((n) => document.querySelectorAll("article").length === n, n);
  await count(2);
  const other = card("GPT-6.1 Other");
  await other.getByText("1 折", { exact: true }).waitFor();
  await other.getByText("$4.24", { exact: true }).waitFor();
  assert.match(await other.innerText(), /\$42\.40[^]*输入 \$0\.20[^]*输出 \$1\.00/);
  assert.equal(await other.getByRole("img", { name: "24 小时可用率 50.0%" }).locator(":scope > span").count(), 24);
  // This isolated React fixture has no Tailwind sheet. Empty bars have no
  // intrinsic height. Check the slots and the visible value next to the bar.
  const fixture = card("fixture");
  assert.equal(await fixture.getByRole("img").locator(":scope > span").count(), 24);
  await fixture.getByText("—", { exact: true }).waitFor();
  await fixture.getByText("$1.62", { exact: true }).waitFor();
  // The usage switches every estimate. Without an answer about the buyer's own usage, two remain.
  const uses = page.getByRole("group", { name: "估价按", exact: true });
  assert.deepEqual(await uses.getByRole("button").allInnerTexts(), ["写代码", "程序调用"]);
  await uses.getByRole("button", { name: "程序调用" }).click();
  await fixture.getByText("$24.00", { exact: true }).waitFor();
  await fixture.getByText("$240.00", { exact: false }).waitFor();
  await fixture.getByText("程序调用", { exact: true }).waitFor();
  await button("fixture").click();
  await dialog.locator("details").filter({ hasText: "每 1 亿 Token 估价 · 程序调用 · $24.00" }).waitFor();
  await dialog.getByRole("button", { name: "分享", exact: true }).click();
  await page.waitForFunction(() => /\$24\.00 \/ 1 亿 Token · 程序调用\n.*use=calls/.test(window.copiedKey));
  await dialog.getByRole("button", { name: "换成写代码约 $1.62" }).click();
  await dialog.getByRole("button", { name: "换成程序调用约 $24.00" }).waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });
  await fixture.getByText("$1.62", { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => localStorage.getItem("tokenswitch_token_market_use:buyer")), "coding");
  // Only the offer a request would use. The rest is one line.
  await fixture.getByText("1 折", { exact: true }).waitFor();
  await fixture.getByText(/^另有 1 家/).waitFor();
  await other.getByRole("button", { name: "复制模型 ID gpt-6.1-other" }).click();
  assert.equal(await page.evaluate(() => window.copiedKey), "gpt-6.1-other");
  assert.equal(await page.getByRole("dialog").count(), 0);
  await button("GPT-6.1 Other").click();
  const estimate = dialog.locator("details").filter({ hasText: "每 1 亿 Token 估价" });
  await estimate.getByText(/近 7 天真实用量 · 输入缓存命中率 97.96% · 输出占比 2%/).waitFor();
  await estimate.locator("summary").click();
  await estimate.getByText(/长上下文 Token 占比 20%/).waitFor();
  await estimate.getByText("长上下文 >272K", { exact: true }).waitFor();
  assert.deepEqual(await estimate.getByRole("cell").allTextContents(), [
    "100万",
    "$0.20",
    "7,800万",
    "$0.78",
    "100万",
    "$1.00",
    "100万",
    "$0.40",
    "1,800万",
    "$0.36",
    "100万",
    "$1.50",
  ]);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });
  await suppliers.getByRole("button", { name: "OpenRouter" }).click();
  await count(1);
  assert.match(await fixture.innerText(), /\$4\.86[^]*输入 \$0\.60/);
  await openOffer("fixture", "OpenRouter");
  // The drawer still compares every supplier of the model.
  assert.equal(await sellers.getByRole("button").count(), 2);
  await sellers.getByRole("button", { name: /^OpenRouter/, pressed: true }).waitFor();
  await dialog.getByText("缓存读取", { exact: true }).first().waitFor();
  await dialog.getByText("短期缓存写入", { exact: true }).first().waitFor();
  await estimate.locator("summary").click();
  await estimate.getByText(/默认估算 · 输入缓存命中率 98.29% · 输出占比 0.3%/).waitFor();
  assert.deepEqual(await estimate.getByRole("cell").allTextContents(), [
    "170万",
    "$1.02",
    "9,800万",
    "$2.94",
    "30万",
    "$0.90",
  ]);
  await page.getByRole("button", { name: "体验", exact: true }).click();
  await page.locator("textarea").fill("delay");
  await Promise.all([
    page.waitForRequest((r) => r.url().includes("/me/try?")),
    page.getByRole("button", { name: "同意并付费体验" }).click(),
  ]);
  await page.getByRole("button", { name: "停止请求", exact: true }).waitFor();
  await dialog.getByText("正在等待模型回复…").waitFor();
  await dismiss();
  assert.equal(await page.evaluate(() => sessionStorage.getItem("tm:pending:buyer")), awaiting);
  await page.route("**/v1/token-market/models", (route) => route.abort("failed"), { times: 1 });
  await page.reload();
  await page.getByRole("button", { name: "停止请求", exact: true }).click();
  await page.getByText("上次请求已停止", { exact: true }).waitFor();
  assert.equal(cancelledIntent, awaiting);
  assert.equal(purchases, 1);
  await page.waitForFunction(() => sessionStorage.getItem("tm:pending:buyer") === null);
  await page.getByRole("button", { name: "关闭记录", exact: true }).click();
  assert.equal(await page.evaluate(() => sessionStorage.getItem("tm:pending:buyer")), null);
  await button("重试").click();
  await page.getByRole("article").first().waitFor();
  await page.evaluate(() => sessionStorage.setItem("tm:pending:buyer", "recovered"));
  await page.route("**/v1/token-market/me/intents/lookup", (route) => {
    assert.equal(route.request().headers()["idempotency-key"], "recovered");
    return route.fulfill({ json: { status: "success", orderId: id } });
  });
  await page.route(
    "**/v1/token-market/me/orders?id=*",
    (route) => route.fulfill({ json: { items: [{ ...order, id: "other" }] } }),
    { times: 2 },
  );
  await Promise.all([page.waitForResponse((r) => r.url().endsWith("/me/orders?id=" + id)), page.reload()]);
  await page.getByText("正在核对用量与费用…").waitFor();
  // An unfinished request stands in for the form, so it is never paid twice.
  await openOffer("fixture", "OpenRouter");
  await button("体验").click();
  await dialog.getByText("上次体验").waitFor();
  await dialog.getByText("正在核对用量与费用…").waitFor();
  assert.equal(await page.locator("textarea").count(), 0);
  assert.equal(await page.evaluate(() => sessionStorage.getItem("tm:pending:buyer")), "recovered");
  await page.clock.fastForward(6000);
  await dialog.getByText(/本次实付/).waitFor();
  await page.waitForFunction(() => sessionStorage.getItem("tm:pending:buyer") === null);
  assert.equal(purchases, 1);
  await page.locator("textarea").fill("hello");
  await page.getByRole("button", { name: "同意并付费体验" }).click();
  await page.getByText("answer", { exact: true }).waitFor();
  await page.getByText(/本次实付/).waitFor();
  await page.waitForFunction(() => sessionStorage.getItem("tm:pending:buyer") === null);
  await button("再试一次").waitFor();
  assert.equal(await button("同意并付费体验").count(), 0);
  const receiptHref = await page.getByRole("link", { name: /查看订单/ }).getAttribute("href");
  assert.equal(receiptHref, "/token-market/?view=usage&order=" + id);
  await button("获取 API Key").click();
  await dialog.getByText("OpenRouter", { exact: true }).filter({ visible: true }).waitFor();
  await dialog.getByText("最高价格 3 折").waitFor();
  await dismiss();
  await page.goto(new URL(receiptHref, page.url()).href);
  await page.getByRole("dialog").getByText(id, { exact: true }).first().waitFor();
  assert.equal(await page.locator("button").filter({ hasText: "按请求" }).getAttribute("aria-pressed"), "true");
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  assert.equal(new URL(page.url()).searchParams.has("order"), false);
  assert.equal(purchases, 2);
  review = true;
  await page.getByRole("tab", { name: "管理", exact: true }).click();
  await page.getByRole("tab", { name: /风控/ }).click();
  const category = (name) => page.getByRole("group", { name: "复核分类" }).getByRole("button", { name }).click();
  await category("已处理");
  await page.getByText("没有已处理的订单", { exact: true }).waitFor();
  await category("有效冻结");
  await page.getByText("manual review", { exact: true }).click();
  await page.getByText(/复核记录/).click();
  await page.getByText("check provider", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "全额退款" }).count(), 0);
  assert.equal(await page.getByRole("button", { name: "驳回争议" }).count(), 0);
  await page.getByRole("button", { name: "解除风控冻结", exact: true }).click();
  await page.getByLabel("原因", { exact: true }).fill("checked");
  const confirm = page.getByRole("dialog").getByRole("button", { name: "解除风控冻结", exact: true });
  await Promise.all([
    page.waitForEvent("requestfailed", (r) => r.url().endsWith("/admin/token-market/actions")),
    confirm.click(),
  ]);
  await confirm.click();
  await page.getByText("没有待复核订单", { exact: true }).waitFor();
  assert.equal(decisions.length, 2);
  assert.deepEqual(decisions[0], decisions[1]);
  assert.equal(decisions[0].holdId, "hold-a");
  assert.equal(decisions[0].expectedRevision, 7);
  assert.match(decisions[0].operationId, /^[0-9a-f-]{36}$/);
  // A Client deep link must survive login without granting access.
  const beforeLogin = hours;
  await page.evaluate(() => localStorage.removeItem("tokenswitch_router_auth_v2"));
  await page.goto("https://fixture.test/token-market/?view=selling&share=share-1");
  await page.evaluate(() =>
    window.addEventListener(
      "router-open-login",
      () => {
        localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ loginEpoch: "seller" }));
        window.dispatchEvent(new Event("router-auth-changed"));
      },
      { once: true },
    ),
  );
  await button("登录并继续").click();
  await connection.getByText("挂售设置", { exact: true }).waitFor();
  await connection.getByText(/^接单时段 /).click();
  await connection.getByRole("button", { name: "工作日夜间" }).click();
  await connection.getByRole("button", { name: "添加时段" }).click();
  await connection.getByText("每个时段至少选择一天。").waitFor();
  assert.equal(await connection.getByRole("button", { name: "保存", exact: true }).isDisabled(), true);
  await connection
    .getByRole("group", { name: "开始日" })
    .last()
    .getByRole("button", { name: "六", exact: true })
    .click();
  await connection.getByRole("checkbox", { name: "全天" }).last().check();
  await connection.getByText(/有时段重叠/).waitFor();
  await connection.getByRole("button", { name: "仅今晚" }).click();
  await connection.getByText(/当前在时段外/).waitFor();
  if (process.argv.includes("--styles")) {
    await loadStyles();
    for (const width of [360, 1280]) {
      await page.setViewportSize({ width, height: 780 });
      for (const choice of ["仅今晚", "工作日夜间"]) {
        await connection.getByRole("button", { name: choice }).click();
        await connection
          .getByText(/本次授权仅覆盖|当前在时段外/)
          .first()
          .waitFor();
        assert.ok(
          await connection.evaluate(
            (node) =>
              node.scrollWidth <= node.clientWidth + 1 &&
              [...node.querySelectorAll("input")].every((input) => {
                const box = input.getBoundingClientRect();
                return box.left >= 0 && box.right <= innerWidth;
              }),
          ),
          "hours editor overflows at " + width,
        );
      }
    }
  }
  assert.equal(hours, beforeLogin);
  assert.deepEqual(errors, []);
  console.log("Token Market tabs, owner settings, API keys, paid preview and order link passed");
} finally {
  await browser.close();
}
