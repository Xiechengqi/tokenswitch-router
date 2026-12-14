import assert from "node:assert/strict";
import { build } from "esbuild";
import { chromium } from "playwright";
import { fileURLToPath } from "node:url";
import { readFile } from "node:fs/promises";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";

const root = fileURLToPath(new URL("../", import.meta.url));
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { useShareSeatCheckout } from "@/components/dashboard/share-market/share-seat-checkout";
import { useRentalConnect } from "@/components/dashboard/use-rental-connect";
import { ShareCard } from "@/components/dashboard/share-card";
import { ShareConnectDialog } from "@/components/dashboard/share-connect-dialog";
import { ShareRentalReminders } from "@/components/dashboard/share-rental-reminders";
const share = {appRuntimes:{codex:{providerType:"custom",modelPolicy:{mode:"passthrough"},modelProbe:{method:"POST",path:"/v1/responses",requestedModel:"fixture",body:{model:"fixture"},responseMode:"json"}}},shareName:"Rented",support:{codex:true},routeState:"active",shareId: "s1", subdomain: "rented", isOnline:true, shareStatus:"active", canViewSecret:true, appType:"codex", bindings:{codex:"p"} };
function Market() {
  const checkout = useShareSeatCheckout({onChanged:()=>{}});
  return <><button onClick={()=>checkout.open({listing:{id:"l",shareId:"s1"},seat:{id:"seat"}})}>Start</button>{checkout.error}{checkout.dialog}</>;
}
function Client() {
  const [selected,open] = React.useState(null);
  const [mine,set] = React.useState([]);
  React.useEffect(()=>{ const timer=setTimeout(()=>set([share]),350); return ()=>clearTimeout(timer); },[]);
  const rental = useRentalConnect(mine,"test@example.org",open);
  return <>{rental.notice}{mine.map(s=><div key={s.shareId} style={{maxWidth:175}}><ShareCard share={s} onConnect={open} onOpen={()=>{}} onEdit={()=>{}} /></div>)}
    <ShareConnectDialog open={!!selected} share={selected} onOpenChange={v=>{if(!v)open(null)}}/></>;
}
createRoot(document.querySelector("main")).render(<LocaleProvider><ShareRentalReminders/>{location.pathname==="/" ? <Client/> : <Market/>}</LocaleProvider>);
`;
const bundle = await build({
  stdin: { contents: source, loader: "tsx", resolveDir: root },
  absWorkingDir: root,
  minify: true,
  bundle: true,
  write: false,
  format: "iife",
  platform: "browser",
  define: { "process.env": "{}", "process.env.NODE_ENV": '"production"' },
  tsconfig: root + "tsconfig.json",
  plugins: [
    {
      name: "fixture",
      setup(b) {
        const fixtures = {
          "auth-provider":
            'export const useAuth=()=>({session:{authenticated:true,user:{id:"buyer",email:"test@example.org"}}});',
          "dashboard-data":
            "const refresh=async()=>{};export const useDashboardData=()=>({refresh,stale:false});",
          "dashboard-focus": "export const useDashboardFocus=()=>({isFocused:()=>true,isRelated:()=>true});",
        };
        b.onResolve(
          { filter: /\/(auth-provider|dashboard-data|dashboard-focus)$/ },
          (args) => ({ namespace: "fixture", path: args.path.split("/").pop() }),
        );
        b.onLoad({ filter: /.*/, namespace: "fixture" }, (args) => ({ contents: fixtures[args.path] }));
      },
    },
  ],
});
const css = await postcss([tailwind({ base: root })]).process(
  await readFile(root + "app/globals.css", "utf8"),
  { from: root + "app/globals.css" },
);
const browser = await chromium.launch({
  executablePath: process.env.CHROME_BIN || undefined,
  args: ["--no-sandbox"],
});
try {
  const page = await browser.newPage({
    viewport: { width: 375, height: 780 },
    permissions: ["clipboard-write", "clipboard-read"],
  });
  page.setDefaultTimeout(12000);
  const errors = [],
    events = [];
  page.on("pageerror", (error) => {
    errors.push(error.message);
    console.error(error.stack);
  });
  await page.addInitScript(() =>
    localStorage.setItem(
      "tokenswitch_router_auth_v2",
      JSON.stringify({ email: "test@example.org", loginEpoch: "a", accessToken: "fixture" }),
    ),
  );
  let legacy = false,
    state = "ready",
    initial = "pending",
    purchases = 0,
    pricing = "free";
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    const json = (value) => route.fulfill({ json: value });
    const order = { subscriptionId: "sub1", shareId: "s1", subdomain: "rented", state };
    if (path === "/app.js")
      return route.fulfill({ contentType: "text/javascript", body: bundle.outputFiles[0].text });
    if (path === "/app.css") return route.fulfill({ contentType: "text/css", body: css.css });
    if (path.endsWith("/quote"))
      return json({
        id: "quote",
        expiresAt: new Date(Date.now() + 60000).toISOString(),
        trialSecondsRemaining: pricing === "trial" ? 3600 : 0,
        walletFunding:
          pricing === "free"
            ? undefined
            : {
                assetCode: "USD",
                availableUnits: "8640000",
                heldUnits: "0",
                committedUnits: "0",
                requiredUnits: "8640000",
                shortfallUnits: "0",
              },
        offer: {
          seatPosition: 1,
          listingId: "l",
          seatId: "seat",
          shareId: "s1",
          shareName: "Example",
          ...(pricing === "free"
            ? { pricingModel: "free" }
            : { pricingModel: "prepaid_calendar_month", cyclePriceMinor: 100, currency: "USD" }),
          service: { apps: [] },
        },
      });
    if (path.endsWith("/rent")) {
      purchases++;
      return json({ ...order, state: initial, ok: true });
    }
    if (path.endsWith("/subscriptions/sub1")) return json(order);
    if (path.endsWith("/api-token"))
      return json({ token: { prefix: "sk-", scopes: [] }, apiToken: legacy ? null : "sk-fixture-secret" });
    if (path.endsWith("/onboarding")) {
      events.push(route.request().postDataJSON());
      return route.fulfill({ status: 204 });
    }
    if (path.startsWith("/v1/")) return json({});
    return route.fulfill({
      contentType: "text/html",
      body: '<!doctype html><meta name="viewport" content="width=device-width"><link rel="stylesheet" href="/app.css"><main></main><script src="/app.js"></script>',
    });
  });
  const button = (name) => page.getByRole("button", { name, exact: true });
  const rent = async () => {
    await page.goto("https://router.test/share-market/");
    await button("Start").click();
    if (pricing === "paid") await page.getByRole("button", { name: /Confirm .* rental/ }).click();
    else await button(pricing === "trial" ? "Start free trial" : "Rent for free").click();
  };
  await rent();
  await button("Show").waitFor();
  assert.equal(new URL(page.url()).search, "?tab=mine&focusKind=share&focusId=s1");
  assert.equal(await page.getByText("sk-fixture-secret").count(), 0);
  await button("Copy").first().click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "https://rented.router.test");
  await page.getByRole("button",{name:/^Cop(y|ied)$/}).nth(1).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "sk-fixture-secret");
  await button("Show").click();
  await page.getByText("sk-fixture-secret").waitFor();
  assert(await page.locator('[role="dialog"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
  assert(!JSON.stringify(events).includes("secret"));
  assert.deepEqual(new Set(events.map((e) => e.event)), new Set(["opened", "address_copied", "key_copied"]));
  await page.reload();
  await button("API & Key").waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  await button("API & Key").click();
  await button("Show").waitFor();
  await page.getByText("Configure your AI tool").click();
  await page.getByText("Codex · ~/.codex/config.toml").waitFor();
  await page.getByText("Copy includes your API Key").waitFor();
  assert(!(await page.locator("pre").allTextContents()).join("").includes("sk-fixture-secret"));
  legacy = true;
  initial = "ready";
  await rent();
  await button("Stay here").click();
  await page.getByText(/Only the prefix/).waitFor();
  assert(await button("Copy").last().isDisabled());
  await page.waitForTimeout(2200);
  assert(page.url().includes("share-market"));
  initial = "pending";
  legacy = false;
  await rent();
  await button("Check later").click();
  await page.getByRole("link", { name: "Connect now" }).click();
  await button("Show").waitFor();
  state = "inactive";
  await page.goto("https://router.test/?tab=mine&focusKind=share&focusId=s1&action=connect&rental=sub1");
  await page.getByText(/This rental is not active/).waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  await page.setViewportSize({ width: 1280, height: 880 });
  pricing = "paid";
  initial = "ready";
  state = "ready";
  await rent();
  await button("Connect now").click();
  await button("Show").waitFor();
  await page.evaluate(() => {
    localStorage.removeItem("tokenswitch_router_auth_v2");
    window.dispatchEvent(new Event("router-auth-changed"));
  });
  await button("Show").waitFor({ state: "detached" });
  pricing = "trial";
  await rent();
  await button("Show").waitFor();
  initial = "failed";
  await rent();
  await page.getByText("Share activation failed", { exact: true }).waitFor();
  assert.equal(await button("Connect now").count(), 0);
  assert.equal(purchases, 6);
  assert.deepEqual(errors, []);
  console.log("Share onboarding browser checks passed");
} finally {
  await browser.close();
}
