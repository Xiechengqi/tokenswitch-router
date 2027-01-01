import assert from "node:assert/strict";
import { build } from "esbuild";
import { chromium } from "playwright";
import { fileURLToPath } from "node:url";
import { readFile } from "node:fs/promises";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";

const root = fileURLToPath(new URL("../", import.meta.url));
const headerCases = [135, 175, 300].flatMap((width) =>
  ["abcdefghij-klmnopqrst", "w".repeat(40)].flatMap((subdomain) =>
    [false, true].map((pending) => ({ width, subdomain, pending }))))
  // A tablet card without the connect button: the verification label gives way.
  .concat({ width: 229, subdomain: "w".repeat(40), pending: false, few: true });
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { DashboardDataProvider } from "@/components/dashboard/dashboard-data";
import { useShareSeatCheckout } from "@/components/dashboard/share-market/share-seat-checkout";
import { useRentalConnect } from "@/components/dashboard/use-rental-connect";
import { ShareCard } from "@/components/dashboard/share-card";
import { ShareConnectDialog } from "@/components/dashboard/share-connect-dialog";
import { ShareProviderRequestsPanel } from "@/components/dashboard/drawer-panels";
import { ShareRentalReminders } from "@/components/dashboard/share-rental-reminders";
const share = {appRuntimes:{codex:{providerType:"custom",modelPolicy:{mode:"passthrough"},modelProbe:{method:"POST",path:"/v1/responses",requestedModel:"fixture",body:{model:"fixture"},responseMode:"json"}}},shareName:"Rented",support:{codex:true},routeState:"active",shareId: "s1", subdomain: "rented", isOnline:true, shareStatus:"active", canViewSecret:true, appType:"codex", bindings:{codex:"p"} };
import { ShareMarketBuyerCatalog } from "@/components/dashboard/share-market/buyer-catalog";
import { ClientShareMarketProvider } from "@/components/dashboard/client-share-market";
const now = Math.floor(Date.now()/1000);
Object.assign(share, {
  onlineRate24h:100, observedMinutes24h:1436, observationCoverage24h:99.72,
  liveModelHealthStatus:{state:"unavailable", checkedAt:now, staleAt:now+3900, reasonCode:"probe_failed"},
  availability24h:{
    rate:0, modelSuccessRate:0, verifiedRate:0, coverageRate:100, expectedChecks:48, observedChecks:48,
    successfulChecks:0, failedChecks:48, routeUnavailableChecks:0, monitoringGapChecks:0, consecutiveFailures:160,
    sufficientCoverage:true, probeApp:"codex", probeModel:"auto", latestCheckedAt:now, latestReasonCode:"provider_invalid_config"
  }
});
if (location.search.includes("imageTest")) {
  share.canManage = location.search.includes("ownerCheck");
  share.appProviders = {codex:[{id:"p",enabled:true,codexImagePolicy:{api:"images-bridge",chat:"auto",driver:"gpt-6.2-sol"}}]};
  share.appRuntimes.codex.modelProbe.requestedModel = "gpt-5.6-luna@low";
  share.appRuntimes.codex.modelProbe.wireModel = "gpt-5.6-luna";
}
const imageGuide = new URLSearchParams(location.search).get("imageGuide");
if (imageGuide) {
  const key = imageGuide === "key";
  share.grantCapabilityPolicy = true;
  share.userGrants = {"test@example.org":{email:"test@example.org",active:true,role:"shareto",policy:{tokenPeriod:"lifetime"},
    effectiveOperations:key ? ["image.generate"] : ["image.generate","image.edit"]}};
  share.appProviders = {codex:[{id:"p",app:"codex",name:"OpenAI",enabled:true,...(key
    ? {providerIdentity:{familyId:"family.openai_api_key"}}
    : {codexImagePolicy:{api:"images-bridge",chat:"disabled",driver:"gpt-6.2-sol"}})}]};
}
globalThis.testShare = share;
function Catalog() {
  const listing = { ...share, id:"l", ownerEmail:"seller@example.org", status:"active", shareOnline:true,
    supportedApps:["codex"], appCapabilities:[{app:"codex",modelMode:"passthrough",providerFamily:"other",legacyBlockedModels:["hidden-model"]}], reliability:{onlineRate24h:100,observedMinutes24h:1436,observationCoverage24h:99.72}, performance:{},
    seats:[{id:"seat", position:1, status:"available", isFree:true, canRent:true, eligibility:{allowed:true}}] };
  return <ClientShareMarketProvider catalog onChanged={()=>{}}>
    <ShareMarketBuyerCatalog authed catalog={{listings:[listing]}} onChanged={()=>{}}/>
  </ClientShareMarketProvider>;
}
function Market() {
  const checkout = useShareSeatCheckout({onChanged:()=>{}});
  return <><button onClick={()=>checkout.open({listing:{id:"l",shareId:"s1",appCapabilities:[]},seat:{id:"seat"}})}>Start</button>{checkout.error}{checkout.dialog}</>;
}
function Client() {
  const [selected,open] = React.useState(null);
  const [mine,set] = React.useState([]);
  React.useEffect(()=>{ const timer=setTimeout(()=>set([share]),350); return ()=>clearTimeout(timer); },[]);
  const [image,setImage] = React.useState();
  const onIntent = React.useCallback((s,hint)=>{setImage(hint);open(s);},[]);
  const rental = useRentalConnect(mine,"test@example.org",onIntent);
  return <>{rental.notice}
    <ShareCard share={{...share,shareId:"forbidden",canConnect:false,availability24h:undefined}} onConnect={open} onOpen={()=>{}} onEdit={()=>{}}/>
    {location.search.includes("headerCases") && ${JSON.stringify(headerCases)}.map(({width,subdomain,pending,few},i) =>
      <div key={i} style={{width}}>
        <ShareCard share={{...share,shareId:"header-"+i,subdomain,canManage:true,canConnect:!few,
          marketVerification:{models:["fixture"],expiresMs:Date.now()+60000},
          providerIdentity:{schemaVersion:1,displayName:"OpenAI",icon:"openai"},
          activeEdit:pending ? {status:"pending",patch:{}} : undefined}}
          onConnect={open} onOpen={()=>{}} onEdit={()=>{}}/>
      </div>)}
    {location.search.includes("availabilityCases") && [
      ["new",3,3],["thin",10,10],["gaps",24,48],["partial",40,48],["full",48,48]
    ].map(([id,count,expected])=><ShareCard key={id} share={{...share,shareId:id,availability24h:{
      ...share.availability24h,rate:100,modelSuccessRate:100,verifiedRate:100*count/expected,coverageRate:100*count/expected,
      successfulChecks:count,failedChecks:0,expectedChecks:expected,observedChecks:count,monitoringGapChecks:expected-count,
      consecutiveFailures:0,sufficientCoverage:count===48,latestReasonCode:"probe_succeeded"
    }}} onConnect={open} onOpen={()=>{}} onEdit={()=>{}}/>)}
    {location.search.includes("freeShare") && <ShareCard share={{...share,shareId:"free",ownerEmail:"owner@example.org",freeAccess:true,canViewSecret:false,canConnect:true}} onConnect={open} onOpen={()=>{}} onEdit={()=>{}}/>}
    {mine.map(s=><div key={s.shareId} style={{maxWidth:175}}><ShareCard share={s} onConnect={open} onOpen={()=>{}} onEdit={()=>{}} /></div>)}
    {share.appProviders && <ShareProviderRequestsPanel share={share}/>}
    <ShareConnectDialog open={!!selected} share={selected} autoImage={image} directApiUrl={imageGuide === "key" ? "https://direct.edge.test:8443" : undefined}
      onOpenChange={v=>{if(!v){setImage(undefined);open(null);}}}/></>;
}
createRoot(document.querySelector("main")).render(<LocaleProvider><DashboardDataProvider enabled={false}><ShareRentalReminders/>{location.pathname==="/" ? <Client/> : location.search.includes("catalog") ? <Catalog/> : <Market/>}</DashboardDataProvider></LocaleProvider>);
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
          "client-chat": "export const useClientChat=()=>({});",
          "dashboard-focus": "export const useDashboardFocus=()=>({isFocused:()=>true,isRelated:()=>true});",
        };
        b.onResolve(
          { filter: /\/(auth-provider|dashboard-focus|client-chat)$/ },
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
    hasTouch: true,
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
  const secret = "ccrt_" + "A".repeat(48);
  let existing = false,
    keyCreations = 0,
    state = "ready",
    initial = "pending",
    purchases = 0,
    pricing = "free";
  const calendarDays = [];
  const imageTests = [];
  let downloads = 0;
  const repairs = [];
  let ownerCheck = false;
  const imageId = n => "req_image_test_" + String(n).padStart(32, "0");
  let previewRequests = 0;
  let availabilityRequests = 0;
  let dashboardShares = [];
  let dashboardGate;
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    const json = (value) => route.fulfill({ json: value });
    if (path.endsWith("/availability")) {
      availabilityRequests++;
      if (availabilityRequests === 1) return route.fulfill({ status: 503, json: {} });
      const summary = await page.evaluate(() => globalThis.testShare.availability24h);
      return json({ slotMinutes: 30, summary, slots: Array.from({length:48}, (_,i)=>({
        startAt: 1787443200 + i*1800, checkedAt: 1787443220 + i*1800, state:"failure", reasonCode:"provider_invalid_config",
        statusCode:502, latencyMs: i===47?910:1230, model:"auto"
      })) });
    }
    if (path.endsWith("/model-health-calendar")) calendarDays.push(new URL(route.request().url()).searchParams.get("days"));
    if (path.endsWith("/model-health-calendar")) return json({
      startDate:"2026-01-01",endDate:"2026-01-01",days:[],expectedChecksPerFullDay:48,timezone:"UTC"
    });
    if (path === "/v1/dashboard") {
      await dashboardGate?.promise;
      return json({ generatedAt: new Date().toISOString(), clients: [], shares: dashboardShares });
    }
    const order = { subscriptionId: "sub1", shareId: "s1", subdomain: "rented", state };
    if (path === "/app.js")
      return route.fulfill({ contentType: "text/javascript", body: bundle.outputFiles[0].text });
    if (path === "/app.css") return route.fulfill({ contentType: "text/css", body: css.css });
    const entry = {shareId:"s1",entryKind:"rental",rentalState:"ready",vacantSeats:1,subdomain:"rented",resourceState:"listed"};
    if (path.endsWith("/client-rental-contexts") || path.endsWith("/client-entries"))
      return json({items:purchases > 6 ? [entry] : [],nextCursor:null});
    if (path === "/v1/shares/s1/models") return json({
      shareId:"s1",supported:true,apps:[{app:"codex",state:"ready",models:[{id:"catalog-test"},{id:"hidden-model"}]}],
    });
    const lease = {id:"sub1",shareId:"s1",seatId:"seat",seatPosition:1,status:"active_free",isFree:true,
        ownerEmail:"seller@example.org",canRelease:false,canTerminateImmediately:false,subdomain:"rented",updatedAt:new Date().toISOString()};
    const past = { ...lease, id:"past", subdomain:"past", status:"released", releasedAt:lease.updatedAt };
    if (path === "/v1/share-market/me/quotas") return json([]);
    if (path.endsWith("/subscriptions")) {
      const more = new URL(route.request().url()).searchParams.get("cursor") === "next";
      const old = { ...past, id:"failed", status:"grant_failed" };
      return json({subscriptions:purchases > 6 ? [lease,more ? old : past] : [],historyTotal:2,nextCursor:more ? null : "next"});
    }
    if (path.endsWith("/subscriptions/past")) return json({...order,subscriptionId:"past",state:"released"});
    if (path.endsWith("/seat-context")) return json({
      shareId:"s1",resourceState:"listed",nextCursor:null,
      listing:{id:"l",shareId:"s1",seats:[{id:"other",position:2,status:"available",canRent:false}]},
      subscriptions:new URL(route.request().url()).searchParams.get("subscriptionId") === "past" ? [past] : [lease],
    });
    if (path.endsWith("/user-limit-status")) return json({rows:[
      {email:"test@example.org",role:"shareto",tokensUsed:180000,tokenPeriod:"day"},
      {email:"other@example.org",role:"shareto",tokensUsed:300000,tokenPeriod:"day"},
    ]});
    if (path === "/v1/me/share-value-quotas") return json({items:[{
      email:"test@example.org",policyEpoch:"epoch",windowId:"day",windowStartsAtMs:1,usageWatermark:1,
      limitUsdMicros:"10000000",usedPicos:"2500000000000",pendingRiskPicos:"0",syncedAtMs:Date.now(),
    }]});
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
          service: { apps: [{ app: "codex", providerFamily: "official", modelMode: "passthrough", models: [] }] },
        },
      });
    if (path.endsWith("/rent")) {
      purchases++;
      return json({ ...order, state: initial, ok: true });
    }
    if (path.endsWith("/subscriptions/sub1")) return json(order);
    if (path.endsWith("/share-keys")) {
      if (route.request().method() === "POST") {
        keyCreations++;
        assert.deepEqual(route.request().postDataJSON(), {name:"Codex",shareIds:["s1"],dailyLimitPicos:null,expiresMs:null});
        return json({apiToken:secret});
      }
      return json(existing ? [{id:"one",name:"Codex",shareIds:["s1"],prefix:secret.slice(0,14),status:"active"}] : []);
    }
    if (path === "/v1/shares/s1/test-connection") {
      imageTests.push(route.request().postDataJSON());
      const success = imageTests.length === 1;
      const imagePreview = success ? await page.evaluate(() => document.createElement("canvas").toDataURL("image/jpeg")) : undefined;
      return json({ success, imagePreview, terminalEvent:success ? "image.completed" : undefined,
        error:success ? null : "Image response interrupted", durationMs:20, request:{method:"POST",path:"/v1/chat/completions",body:"{}"},
        response:{ statusCode:200, headers:[["x-tokenswitch-request-id",imageId(imageTests.length)],["x-tokenswitch-image-trigger","auto"]], bodyText:"{}" } });
    }
    if (path === `/v1/shares/s1/chat-images/${imageId(1)}`) {
      downloads++;
      const png = await page.evaluate(() => {
        const image = document.createElement("canvas");
        image.width = image.height = 1;
        return image.toDataURL("image/png").split(",")[1];
      });
      return route.fulfill({ contentType: "image/png", body: Buffer.from(png, "base64") });
    }
    if (path.endsWith("/image-history/repair")) {
      repairs.push(route.request().postDataJSON());
      return json({changed: repairs.length === 1 ? 1 : 0, hasMore: repairs.length === 1, nextSequence: 51});
    }
    if (path.endsWith("/image-previews")) {
      previewRequests++;
      return json({remaining:0,images:{}});
    }
    if (path === "/v1/shares/s1/request-logs") {
      const query = new URL(route.request().url()).searchParams;
      const images = query.get("requestKind") === "image";
      if (ownerCheck && images) {
        return json({
          hasMore: true, nextCursor: "page-2",
          logs: [false, true].map(more => ({
            requestId:more ? "req_old_chat" : "req_new_chat", requestKind:"text", shareId:"s1",
            statusCode:200, model:"gpt-6.2-sol", createdAt:Math.floor(Date.now()/1000), latencyMs:30,
            imageSummary:{entry:"chat", transport:"http", trigger:more ? "observed" : "auto",
              isTest:!more, action:"generate", status:more ? "completed" : "unused",
              reason:more ? undefined : "missing_evidence"},
          })),
        });
      }
      return json({ logs: images ? imageTests.map((_, i) => ({
        requestId:imageId(i+1), shareId:"s1", model:"gpt-image-2", requestKind:"image", statusCode:200,
        userEmail:"test@example.org", latencyMs:20, createdAt:Math.floor(Date.now()/1000),
        imageSummary:{isTest:true,entry:"chat",action:"generate",transport:"http",status:"completed",outputCount:1,
          trigger:"auto",chatProtocol:i ? "lite" : "chat", executionMode:"bridge", downloadAvailable:i === 0,
          conversationModel:"gpt-6.2-sol",driverModel:"gpt-6.2-sol",imageModel:"gpt-image-2",
          reasoningEffort:i ? "max" : undefined},
      })) : [] });
    }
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
  const keyReady = button("Generate and copy key");
  const generate = async () => {
    const before = keyCreations;
    await keyReady.click();
    await page.getByText(secret,{exact:true}).waitFor();
    assert.equal(keyCreations, before + 1);
    assert.equal(await page.getByRole("alertdialog").count(), 0);
  };
  async function checkCardHeaders(pendingLabel) {
    await page.goto("https://router.test/?headerCases");
    await button(pendingLabel).first().waitFor();
    for (const [i, { width, subdomain, pending, few }] of headerCases.entries()) {
      const card = page.locator(`[data-share-id="header-${i}"]`);
      const context = `${width}px ${subdomain} pending=${pending}`;
      if (pending) assert(await card.getByRole("button", { name: pendingLabel }).isDisabled(), context);
      const { bounds, text, overflow, parts } = await card.getByTitle(subdomain, { exact: true }).evaluate((name) => {
        const header = name.parentElement.parentElement;
        const rect = (el) => el.getBoundingClientRect().toJSON();
        return {
          bounds: rect(name.closest("[data-share-id]")),
          text: name.textContent,
          overflow: getComputedStyle(name).textOverflow,
          parts: [name, ...header.querySelectorAll("button, [role=img], img")].map(rect),
        };
      });
      assert.equal(bounds.width, width, context);
      assert.equal(text, subdomain, context);
      // One row: a long name ends in "…" and its tooltip has the rest.
      assert.equal(overflow, "ellipsis", context);
      assert(parts[0].height < 24 && parts[0].width >= 32, context);
      if ((width === 300 && !pending) || few) {
        const middles = parts.map((part) => (part.top + part.bottom) / 2);
        assert(Math.max(...middles) - Math.min(...middles) < 2, `${context} header is not one row`);
      }
      assert.equal(parts.length, few ? 7 : 8, context); // name, status dot, verification button, logo and four actions
      for (const [j, a] of parts.entries()) {
        assert(a.width > 0 && a.height > 0 && a.left >= bounds.left && a.right <= bounds.right &&
          a.top >= bounds.top && a.bottom <= bounds.bottom, `${context} part ${j} outside card`);
        for (const [k, b] of parts.slice(0, j).entries()) {
          assert(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top,
            `${context} parts ${j} and ${k} overlap`);
        }
      }
    }
  }
  async function checkCardLink(card) {
    const before = page.url();
    await card.getByRole("button", { name: "Share card link" }).click();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "https://router.test/?focusKind=share&focusId=s1");
    assert.equal(page.url(), before);
    assert.equal(await page.getByRole("dialog").count(), 0);
  }
  async function checkAvailability(card, keyboard) {
    await checkCardLink(card);
    const metric = card.getByRole("button", { name: /24h availability 0.0% Model unavailable now/ });
    await metric.waitFor();
    assert.equal(await metric.getAttribute("title"), "View the last 24 hours");
    const historyBefore = calendarDays.length;
    if (keyboard) assert.equal(availabilityRequests, 0);
    if (keyboard) await metric.press("Enter");
    else await metric.click();
    const dialog = page.getByRole("dialog");
    if (keyboard) await dialog.getByRole("button", {name:"Retry"}).click();
    await dialog.getByText(/Provider account configuration error/).waitFor();
    await dialog.getByText("160 consecutive probe failures").waitFor();
    const strip = dialog.getByRole("slider");
    assert.equal(await strip.locator(":scope > span").count(), 48);
    await dialog.getByText("HTTP 502 · 0.91 s").waitFor();
    await dialog.getByText(/Checked at/).waitFor();
    const waitForSlot = (number) => dialog.locator(`[role=slider][aria-valuenow="${number}"]`).waitFor();
    await strip.hover({position:{x:2,y:22}});
    const box = await strip.boundingBox();
    const y = box.y + box.height / 2;
    await waitForSlot(1);
    await page.mouse.move(0, 0);
    await waitForSlot(48);
    const cdp = await page.context().newCDPSession(page);
    for (const [type, x] of [["touchStart",box.x+2],["touchMove",box.x+box.width-2],["touchEnd",null]]) {
      await cdp.send("Input.dispatchTouchEvent", {type,touchPoints:x===null?[]:[{x,y}]});
      if (type==="touchStart") await waitForSlot(1);
    }
    await cdp.detach();
    await waitForSlot(48);
    await strip.press("Home");
    await waitForSlot(1);
    await dialog.getByText("HTTP 502 · 1.23 s").waitFor();
    await strip.press("ArrowRight");
    await waitForSlot(2);
    await strip.press("End");
    await waitForSlot(48);
    await dialog.getByRole("button", {name:"Statistics"}).click();
    await dialog.getByText("Tunnel uptime",{exact:true}).waitFor();
    assert.equal(calendarDays.length, historyBefore);
    await dialog.getByRole("button", {name:"History"}).click();
    for (const days of ["30","90","365"]) {
      if (days !== "30") await dialog.getByRole("button",{name:"Last "+days+" days"}).click();
      await dialog.getByText(/48 half-hour/).first().waitFor();
      assert.equal(calendarDays.at(-1),days);
    }
    assert.equal(calendarDays.length,historyBefore+3);
    assert.equal(await dialog.count(), 1);
    assert(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"detached"});
  }
  const rent = async () => {
    await page.goto("https://router.test/share-market/");
    await button("Start").click();
    if (pricing === "paid") await page.getByRole("button", { name: /Confirm .* rental/ }).click();
    else await button(pricing === "trial" ? "Start free trial" : "Rent for free").click();
  };
  await checkCardHeaders("Pending apply");
  await page.goto("https://router.test/?availabilityCases");
  for (const [id, text] of [
    ["forbidden", "— Insufficient data"], ["new", "Monitoring · 3/3"],
    ["thin", "100.0% Few samples"], ["gaps", "— Insufficient data"],
    ["partial", "100.0% Low coverage"], ["full", "100.0% Model unavailable now"],
  ]) {
    const metric = page.locator(`[data-share-id="${id}"]`).getByRole("button", {name:/24h availability/});
    await metric.waitFor();
    assert((await metric.innerText()).replace(/\s+/g," ").includes(text), id);
    assert.doesNotMatch(await metric.locator("strong").getAttribute("class"), /emerald/);
  }
  await rent();
  await button("Connect now").click();
  await keyReady.waitFor();
  assert.equal(new URL(page.url()).search, "?tab=mine&focusKind=share&focusId=s1");
  assert.equal(await page.getByText(secret).count(), 0);
  await button("Copy").first().click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "https://rented.router.test");
  await generate();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), secret);
  const setup = page.getByRole("region", { name: "Configure your AI tool" });
  await setup.getByRole("button", { name: /Copy 2/ }).click();
  assert((await page.evaluate(() => navigator.clipboard.readText())).includes(secret));
  assert(!(await page.locator("pre").allTextContents()).join("").includes(secret));
  assert(await page.locator('[role="dialog"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
  assert(!JSON.stringify(events).includes("secret"));
  assert.deepEqual(new Set(events.map((e) => e.event)), new Set(["opened", "address_copied", "key_copied"]));
  await page.reload();
  await button("Connect").waitFor();
  await checkAvailability(page.locator('[data-share-id="s1"]'), true);
  assert.equal(await page.locator('[data-share-id="forbidden"] [data-connect-share]').count(), 0);
  assert.equal(await page.getByRole("dialog").count(), 0);
  await button("Connect").click();
  await keyReady.waitFor();
  await setup.waitFor();
  await generate();
  assert.equal(await page.getByRole("region", { name: "OpenAI Images API" }).count(), 0);
  await setup.getByRole("button", { name: "Codex", pressed: true }).waitFor();
  await page.getByRole("tabpanel", { name: "Connect" }).getByText("[model_providers.tokenswitch]", { exact: false }).waitFor();
  await page.getByRole("tab", { name: "Test" }).click();
  await page.getByText("Copy includes your API Key").waitFor();
  assert(!(await page.locator("pre").allTextContents()).join("").includes(secret));
  await page.goto("https://router.test/?imageGuide=oauth");
  await page.locator('[data-share-id="s1"] [data-connect-share]').click();
  await generate();
  const guide = page.getByRole("region", { name: "OpenAI Images API" });
  await guide.getByText("Compatible images · gpt-image-2").waitFor();
  for (const [label, path] of [["Generate image","generations"],["Edit image","edits"]]) {
    const url = "https://rented.router.test/v1/images/" + path;
    await guide.getByText(url, {exact:true}).waitFor();
    await guide.getByRole("button", {name:"Copy · " + label + " URL"}).click();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), url);
    await guide.getByRole("button", {name:label + " · cURL example"}).click();
    await guide.getByRole("button", {name:"Copy · " + label + " cURL"}).click();
    const command = await page.evaluate(() => navigator.clipboard.readText());
    assert(!(await guide.locator("pre").innerText()).includes(secret));
    assert(command.includes(url) && command.includes(secret) && command.includes("gpt-image-2"));
    assert(!command.includes("gpt-6.2-sol"));
    assert(command.includes(path === "edits" ? "image=@input.png" : "application/json"));
    assert(await guide.evaluate(el => [el, ...el.querySelectorAll("pre,code")].every(node => node.scrollWidth <= node.clientWidth + 1)));
  }
  assert.equal(imageTests.length, 0);
  await page.evaluate(() => localStorage.setItem("tokenswitch_router_locale_v1", "zh-CN"));
  await checkCardHeaders("等待应用");
  await page.goto("https://router.test/?imageGuide=key");
  await page.locator('[data-share-id="s1"] [data-connect-share]').click();
  const keyGuide = page.getByRole("region", { name: "OpenAI 图片 API" });
  await keyGuide.getByText("https://direct.edge.test:8443/v1/images/generations", {exact:true}).waitFor();
  await keyGuide.getByText("未授权", {exact:true}).waitFor();
  assert.equal(await keyGuide.getByRole("button", {name:/编辑图片 · cURL/}).count(), 0);
  await keyGuide.getByRole("button", {name:"生成图片 · cURL 示例"}).click();
  assert.match(await keyGuide.locator("pre").innerText(), /gpt-image-2\.6-flare/);
  await page.evaluate(() => localStorage.removeItem("tokenswitch_router_locale_v1"));
  await page.goto("https://router.test/?freeShare");
  await page.locator('[data-share-id="free"] [data-connect-share]').click();
  await button("Test connection").click();
  await page.getByRole("tab", { name: "Test", selected: true }).waitFor();
  await button("Test").waitFor();
  assert.equal(await page.getByText("Request access").count(), 0);
  const probe = page.waitForRequest("**/v1/shares/free/test-connection");
  await button("Test").click();
  assert.equal((await probe).postDataJSON().app, "codex");
  existing = true;
  initial = "ready";
  await rent();
  await button("Use an existing key").click();
  await page.getByPlaceholder("ccrt_…").fill(secret);
  await setup.getByRole("button", { name: /Copy 2/ }).click();
  assert((await page.evaluate(() => navigator.clipboard.readText())).includes(secret));
  await page.waitForTimeout(2200);
  assert(page.url().includes("share-market"));
  initial = "pending";
  existing = false;
  await rent();
  await button("Check later").click();
  await page.getByRole("link", { name: "Connect now" }).click();
  await keyReady.waitFor();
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
  await keyReady.waitFor();
  await page.evaluate(() => {
    localStorage.removeItem("tokenswitch_router_auth_v2");
    window.dispatchEvent(new Event("router-auth-changed"));
  });
  await keyReady.waitFor({ state: "detached" });
  pricing = "trial";
  await rent();
  await keyReady.waitFor();
  initial = "failed";
  await rent();
  await page.getByText("Share activation failed", { exact: true }).waitFor();
  assert.equal(await button("Connect now").count(), 0);
  assert.equal(purchases, 6);
  initial = "ready";
  pricing = "free";
  await page.goto("https://router.test/share-market/?view=catalog");
  await page.locator("#share-market-catalog-s1").getByRole("button",{name:"Models",exact:true}).click();
  const modelDialog=page.getByRole("dialog");
  await modelDialog.getByText("catalog-test",{exact:true}).waitFor();
  assert.equal(await modelDialog.getByText("hidden-model",{exact:true}).count(),0);
  await modelDialog.getByRole("button",{name:"Copy catalog-test"}).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),"catalog-test");
  await page.keyboard.press("Escape");
  await modelDialog.waitFor({state:"hidden"});
  await checkAvailability(page.locator("#share-market-catalog-s1"), false);
  dashboardShares = [await page.evaluate(() => globalThis.testShare)];
  dashboardGate = Promise.withResolvers();
  await button("Rent").click();
  await button("Rent for free").click();
  const recovery = page.getByRole("region", { name: "My rentals and settlements" });
  await page.getByRole("button", { name: /^Mine 1$/, pressed: true }).waitFor();
  await page.locator('[role="status"][aria-label]').waitFor();
  assert.equal(await recovery.count(), 0);
  dashboardGate.resolve();
  await button("Connect").waitFor();
  assert.equal(new URL(page.url()).pathname, "/share-market/");
  assert.equal(new URL(page.url()).searchParams.get("scope"), "mine");
  await page.goto("https://router.test/share-market/?view=catalog");
  await button("Manage rental").waitFor();
  assert.equal(await page.getByText("Rented", { exact: true }).count(), 0);
  assert.equal(await button("Connect").evaluate(el => el.nextElementSibling?.getAttribute("aria-label")), "View");
  assert.equal(await button("Connect").textContent(), "");
  assert.equal(await button("Connect").getAttribute("class"), await button("View").getAttribute("class"));
  await button("View").click();
  await page.locator('tr [role="progressbar"][aria-valuenow="25"]').waitFor();
  assert.match(await page.getByRole("row").filter({hasText:"test@example.org"}).innerText(), /\$10/);
  const other = page.getByRole("row").filter({hasText:"other@example.org"});
  const privateQuota = await other.getByRole("cell").last().innerText();
  assert.match(privateQuota, /\/ —/);
  assert.doesNotMatch(privateQuota, /Unlimited|\$10/i);
  await page.keyboard.press("Escape");
  await button("Manage rental").click();
  await page.getByRole("dialog").getByText("seller@example.org").waitFor();
  assert.equal(new URL(page.url()).searchParams.get("subscriptionId"), "sub1");
  await page.locator('[data-record-key="past"]').waitFor();
  assert.equal(await page.locator("[data-client-share-seat]").count(), 0);
  await page.keyboard.press("Escape");
  await page.getByRole("button", {name:"All", exact:true, pressed:false}).click();
  dashboardGate = Promise.withResolvers();
  const refreshing = page.waitForRequest("**/v1/dashboard");
  await page.getByRole("button", {name:/^Mine 1$/}).click();
  await refreshing;
  assert.equal(await page.locator('[data-share-id="s1"] [data-connect-share]').count(), 1);
  assert.equal(await recovery.count(), 0);
  // A confirmed missing Share must still offer lease management.
  dashboardShares = [];
  dashboardGate.resolve();
  await recovery.waitFor();
  dashboardShares = [await page.evaluate(() => globalThis.testShare)];
  await page.getByRole("button", {name:"All", exact:true, pressed:false}).click();
  await page.goto("https://router.test/share-market/?view=catalog");
  await page.getByRole("button", {name:/^All 0$/, pressed:true}).waitFor();
  assert.equal(await page.locator("#share-market-catalog-s1").count(), 0);
  await page.getByRole("button", {name:/^Mine 1$/}).click();
  await button("Connect").click();
  await keyReady.waitFor();
  assert.equal(new URL(page.url()).pathname, "/share-market/");
  await page.goto("https://router.test/share-market/?view=catalog&scope=mine&subscriptionId=past");
  const pastDetail = page.getByRole("dialog");
  await pastDetail.getByText("seller@example.org").waitFor();
  assert.equal(await pastDetail.getByRole("button", {name:"Connect"}).count(), 0);
  await page.keyboard.press("Escape");
  await page.waitForURL(url => !url.searchParams.has("subscriptionId"));
  await button("Load more").click();
  await page.locator('[data-record-key="failed"]').waitFor();
  assert.equal(await page.locator('[data-record-key="past"]').count(), 1);
  assert.equal(await button("Manage rental").count(), 1);
  // The Client handoff may only preselect an operation. A paid request
  // requires a second click on the confirmation, with the same binding.
  const handoff = "https://router.test/?tab=mine&focusKind=share&focusId=s1&action=connect&imageTest=auto&chatModel=gpt-6.2-sol&imageProvider=";
  await page.goto(handoff + "previous");
  await page.getByText(/This Share has not synced/).waitFor();
  assert.equal(await page.getByText(/Tests automatic selection without client tools/).count(), 0);
  await page.goto(handoff + "p");
  await page.getByText(/Tests automatic selection without client tools/).waitFor();
  assert.equal(new URL(page.url()).search, "?tab=mine&focusKind=share&focusId=s1");
  assert.equal(await page.getByText("gpt-6.2-sol", { exact: true }).count(), 1);
  await button("Test").click();
  const confirm = page.getByRole("alertdialog");
  await confirm.getByText("gpt-6.2-sol", {exact:true}).waitFor();
  assert.equal(imageTests.length, 0);
  await confirm.getByRole("button", {name:"Cancel"}).click();
  await confirm.waitFor({state:"detached"});
  await button("Test").click();
  assert.equal(imageTests.length, 0);
  const paid = page.waitForResponse("**/v1/shares/s1/test-connection");
  await button("Run once").click();
  await paid;
  assert.deepEqual(imageTests, [{app:"codex", operation:"codex_chat_auto", chatModel:"gpt-6.2-sol", expectedProviderId:"p", expectedImagePolicy:{api:"images-bridge",chat:"auto",driver:"gpt-6.2-sol"}, imagePreview:true, timeoutMs:180000}]);
  const dialog = page.getByRole("dialog");
  await dialog.getByText("Complete image received and verified").waitFor();
  const thumbnail = dialog.getByRole("img", { name:"Preview", exact:true });
  await thumbnail.waitFor();
  assert.ok(await thumbnail.evaluate(async img => { await img.decode(); return img.naturalWidth > 0; }));
  await dialog.getByRole("button", {name:/Chat Completions/}).click();
  await page.getByRole("option",{name:/Responses Lite/}).click();
  await dialog.getByRole("button", {name:/Model default/}).click();
  await page.getByRole("option",{name:"max",exact:true}).click();
  assert.equal(imageTests.length, 1);
  await button("Test").click();
  await confirm.getByText(/HTTP · Codex CLI · Responses Lite · max/).waitFor();
  await button("Run once").click();
  await dialog.getByText(/Transfer interrupted/).waitFor();
  assert.equal(imageTests[1].chatProtocol,"lite");
  assert.equal(imageTests[1].reasoningEffort,"max");
  assert.equal(await thumbnail.count(), 0);
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  await page.getByRole("tab", {name:"Images"}).click();
  await page.getByText(/Transfer interrupted/).waitFor();
  assert.equal(await page.getByText("Caller · test@example.org").count(), 2);
  const historyPreview = page.getByRole("img", { name:"Preview", exact:true });
  assert.equal(await historyPreview.count(), 1);
  assert.equal(await page.getByText("Server image tool", {exact:true}).count(), 2);
  assert.equal(await page.getByText("Responses Lite", {exact:true}).count(), 1);
  assert.equal(downloads, 0);
  const original = page.waitForEvent("download");
  await button("Download original").click();
  const downloaded = await original;
  assert.equal(downloaded.suggestedFilename(), `${imageId(1)}.png`);
  assert.equal(await downloaded.failure(), null);
  assert.equal(downloads, 1);
  assert.equal(previewRequests, 0);
  assert.equal(repairs.length, 0);
  assert.equal(imageTests.length, 2);
  await page.evaluate(() => {
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({email:"test@example.org", loginEpoch:"b", accessToken:"fixture-b"}));
    window.dispatchEvent(new Event("router-auth-changed"));
  });
  await historyPreview.waitFor({state:"detached"});
  await page.getByText(/generation record alone/).first().waitFor();
  assert.equal(await page.getByText(/Transfer interrupted/).count(), 0);
  assert.equal(await page.getByText(/generation record alone/).count(), 2);
  // A handoff may select an explicit model, but changing it to an invalid
  // model disables confirmation. Opening a history page never runs a test.
  ownerCheck = true;
  await page.goto(handoff.replace("imageTest=auto", "imageTest=explicit&ownerCheck=1") + "p");
  const model = page.getByLabel("Chat model for this test", {exact:true});
  await model.waitFor();
  assert.equal(await model.inputValue(), "gpt-6.2-sol");
  await model.fill("gpt-image-2");
  assert.equal(await button("Test").isDisabled(), true);
  await model.fill("gpt-6.3-astra");
  await button("Test").click();
  await confirm.getByText("gpt-6.3-astra").waitFor();
  await confirm.getByRole("button", {name:"Cancel"}).click();
  await confirm.waitFor({state:"detached"});
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  await page.getByRole("tab", {name:"Images"}).click();
  await page.getByText("No matching success in the last 30 minutes").waitFor();
  await page.getByText(/Chat image confirmed by upstream/).waitFor();
  assert.equal(await page.getByText("No matching success in the last 30 minutes").count(), 1);
  // The owner's history repair and preview window run by themselves, and a
  // Share without video requests has no video tab.
  assert.deepEqual(repairs, [{afterSequence:0},{afterSequence:51}]);
  assert.ok(previewRequests > 0);
  assert.equal(await page.getByRole("tab", {name:"Images"}).count(), 1);
  assert.equal(await page.getByRole("tab", {name:"Videos"}).count(), 0);
  assert.equal(imageTests.length, 2);
  assert.deepEqual(errors, []);
  console.log("Share onboarding browser checks passed");
} finally {
  await browser.close();
}
