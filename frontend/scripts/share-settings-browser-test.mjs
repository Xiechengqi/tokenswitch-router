import assert from "node:assert/strict";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium, webkit } from "playwright";

// Exercises current source, not a potentially stale static export. No screenshots,
// external calls, or real quota mutations.
const root = fileURLToPath(new URL("../", import.meta.url));
const source = `
import React from "react";
import { createRoot } from "react-dom/client";
import { LocaleProvider, useLocaleText } from "@/components/i18n/locale-provider";
import { useShareEditForm } from "@/components/dashboard/share-edit/share-edit-form";
import { ShareUserGrantsEditor } from "@/components/dashboard/share-edit/share-user-grants-editor";
import { ShareEditDialog } from "@/components/dashboard/share-edit-dialog";
import { SharePage } from "@/components/share/share-page";
const grant = (email, tokens, revision) => ({
  email, role: email.startsWith("owner") ? "owner" : "shareto", active: true, revision,
  policy: { tokenPeriod: "lifetime", parallelLimit: 2, tokenLimit: 10000000 },
  usageQuota: { period: "lifetime", effectiveTokensUsed: tokens, observedTokensUsed: tokens,
    manualOffsetTokens: 0, observedRequestsCount: 1, rebaseApplies: false },
});
const initial = {
  shareId: "share-1", configRevision: 5, capacityPoolId: "pool-1", shareName: "test",
  ownerEmail: "owner@example.com", freeAccess: false, subdomain: "test--client",
  appType: "codex", bindings: { codex: "provider" }, support: { claude: false, codex: true, gemini: false },
  tokenLimit: -1, parallelLimit: -1, expiresAt: "2099-12-31T23:59:59Z",
  supportedUserTokenPeriods: ["lifetime"], canEditSettings: true, canManage: true,
  userGrants: { "owner@example.com": grant("owner@example.com", 0, 1),
    "a@example.com": grant("a@example.com", 1000000, 3), "b@example.com": grant("b@example.com", 2000000, 4) },
};
window.closedCount = 0; window.savedCount = 0;
window.shareFixture = initial;
window.addEventListener("message", ({ data }) => {
  if (data?.type === "fixturePolicyRequest") window.policyRequests.push(data.request);
});
function Harness() {
  const { t } = useLocaleText();
  const [share, setShare] = React.useState(initial);
  const [full, setFull] = React.useState(false);
  const onClose = React.useCallback(() => { window.closedCount++; setShare(null); }, []);
  const onSaved = React.useCallback(async result => { if (result.appliedSynchronously) window.savedCount++; }, []);
  const form = useShareEditForm({ share, t, onClose, onSaved });
  window.form = form;
  window.reopen = () => setShare(structuredClone(initial));
  window.remote = () => setShare(current => ({ ...current, configRevision: 6, userGrants: {
    ...current.userGrants, "b@example.com": { ...current.userGrants["b@example.com"], revision: 5, policy: { tokenPeriod: "lifetime", parallelLimit: 9 } },
  }}));
  window.traffic = () => setShare(current => ({ ...current, userGrants: { ...current.userGrants,
    "b@example.com": { ...current.userGrants["b@example.com"], usageQuota: { ...current.userGrants["b@example.com"].usageQuota, observedTokensUsed: 3000000 } },
  }}));
  window.replaceSession = () => setShare(current => ({ ...initial, shareId: "share-2" }));
  window.errorDialog = (id, owner) => {
    setShare({...structuredClone(initial),shareId:id,canManage:owner});
    setFull(true);
  };
  window.protectionDialog = owner => { setShare({...structuredClone(initial),shareId:owner?"free-owner":"free-visitor",freeAccess:true,canManage:owner}); setFull(true); };
  window.fullDialog = () => { setShare(structuredClone(initial)); setFull(true); };
  window.capabilityDialog = () => { setShare({...structuredClone(initial), grantCapabilityPolicy:true}); setFull(true); };
  window.usdDialog = () => {
    const usd = grant("a@example.com", 0, 3);
    usd.policy = { tokenPeriod: "accountReset", valueQuota: { limitUsdMicros: "700000000", tariffPolicyId: "api-equivalent-v1" } };
    delete usd.usageQuota;
    setShare({...structuredClone(initial), shareId:"usd-share", supportedUserTokenPeriods:["lifetime","accountReset"],
      userGrants:{...initial.userGrants,[usd.email]:usd}});
    setFull(true);
  };
  window.hoursDialog = () => {
    const market = grant("token@example.com", 0, 8);
    market.role = "token_market";
    market.policy.expiresAt = 2073744023456;
    setShare({...structuredClone(initial), grantCapabilityPolicy:true, userGrants:{...initial.userGrants,[market.email]:market}});
    setFull(true);
  };
  window.appDialog = () => { setShare({
    ...structuredClone(initial),
    bindings: { claude: "claude-provider", codex: "codex-provider" },
    support: { claude: true, codex: false, gemini: false },
    configuredSupport: { claude: true, codex: true, gemini: false },
    appProviders: { claude: [{ id: "claude-provider", app: "claude", enabled: true, isCurrent: true }] },
  }); setFull(true); };
  window.policyDialog = (overrides = {}) => {
    window.policyRequests = [];
    const policy = { mode: "passthrough", requestFilter: { mode: "denylist", models: ["retired"] } };
    const provider = app => ({ app, id: app, name: app === "claude" ? "account@example.test" : "Codex supplier", enabled: true, bundleId: "supply",
      modelPolicyScope: "global", modelPolicy: policy });
    setShare({ ...structuredClone(initial), shareId: "filter-share", bindings: { claude: "claude", codex: "codex" },
      support: { claude: true, codex: true }, appProviders: { claude: [provider("claude")], codex: [provider("codex")] }, ...overrides });
    setFull(true);
  };
  if (full) return <ShareEditDialog share={share} onClose={onClose} onSaved={onSaved}
    policyClient={share?.shareId === "filter-share" ? { clientId: "client", url: "http://localhost:" + location.port + "/policy-frame"
      + (share.reviewFixture ? "?fixture=" + share.reviewFixture : "") } : undefined} />;
  if (!share || !form) return <div>Closed</div>;
  return <div data-editor>
    <ShareUserGrantsEditor value={form.draft.userGrants} ownerEmail={share.ownerEmail}
      defaultPolicy={{ tokenPeriod: "lifetime" }} t={t} disabled={form.busy}
      usageEdits={form.draft.userUsageEdits}
      onUsageEditsChange={userUsageEdits => form.onDraftChange(current => ({ ...current, userUsageEdits }))}
      onChange={userGrants => form.onDraftChange(current => ({ ...current, userGrants }))} />
    <button onClick={form.save} disabled={form.busy || form.locked || !form.isDirty}>Persist draft</button>
    <p data-error>{form.error}</p><p data-notice>{form.notice}</p>
  </div>;
}
createRoot(document.getElementById("root")).render(<React.StrictMode><LocaleProvider>{location.search === "?standalone" ? <SharePage /> : <Harness />}</LocaleProvider></React.StrictMode>);
`;
const bundle = await build({ stdin: { contents: source, loader: "tsx", resolveDir: root },
  absWorkingDir: root, bundle: true, write: false, format: "iife", platform: "browser",
  plugins: [{ name:"anonymous-share-viewer", setup(b){
    b.onResolve({filter:/\/auth-provider$/},()=>({path:"auth",namespace:"fixture"}));
    b.onLoad({filter:/.*/,namespace:"fixture"},()=>({contents:"export function useAuth(){return {session:window.viewerSession ?? null,loading:false}}" }));
  }}],
  define: { "process.env.NODE_ENV": '"production"' }, tsconfig: root + "tsconfig.json" });
const server = createServer((request, response) => {
  response.setHeader("Content-Type", request.url === "/app.js" ? "text/javascript" : "text/html");
  if (request.url.startsWith("/policy-frame?")) {
    return response.end(`<input aria-label="Model ID"><button hidden>Close Claude</button><script>
      const p = new URLSearchParams(location.search);
      const origin = p.get("routerOrigin"), channel = "cc-share-model-policy-v1";
      const shareId = p.get("policyShare"), bundleId = p.get("policyBundle");
      const send = msg => parent.postMessage({channel, shareId, bundleId, ...msg}, origin);
      const fixture = p.get("fixture"), input = document.querySelector("input"), closeApp = document.querySelector("button");
      const state = () => send({ type: "state", dirty: !!input.value, valid: true, height: 55,
        ...(fixture && { review: true, layout: "interfaces" }) });
      input.oninput = state;
      window.onmessage = e => {
        if (e.source !== parent || e.origin !== origin || e.data.channel !== channel ||
          e.data.shareId !== shareId || e.data.bundleId !== bundleId) return;
        const { type, requestId, closing, apps } = e.data;
        if (type === "interfaces") {
          closeApp.hidden = false;
          closeApp.disabled = apps.claude.locked;
          closeApp.onclick = () => send({ type: "setInterface", app: "claude", providerId: apps.claude.providerId, enabled: false });
          return;
        }
        if (type !== "review" && type !== "save") return;
        send({ type: "fixturePolicyRequest", request: { type, requestId, closing } });
        if (type === "review") {
          if (fixture === "respond") send({ type, requestId, notice: {
            title: "Review changes", lines: [closing.length ? "Closing " + closing.join(", ") : "Model " + input.value],
            details: ["<b>Review detail</b>"],
          } });
          return;
        }
        if (input.value === "reject") return send({type:"result", requestId:e.data.requestId, ok:false, message:"Provider revision conflict"});
        localStorage.setItem("savedPolicy", input.value);
        input.value = "";
        state();
        send({type:"result", requestId:e.data.requestId, ok:true});
      };
      if (fixture) send({ type: "requestInterfaces" });
      state();
    </script>`);
  }
  response.end(request.url === "/app.js" ? bundle.outputFiles[0].text
    : '<html><body><div id="root"></div><script src="/app.js"></script></body></html>');
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
let browser;
try {
  browser = process.env.SHARE_TEST_BROWSER === "webkit"
    ? await webkit.launch({ executablePath: process.env.WEBKIT_BIN })
    : await chromium.launch({ executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome", headless: true, args: ["--no-sandbox"] });
  const context = await browser.newContext();
  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", error => { pageErrors.push(error.message); console.error(error.message); });
  await page.clock.install();
  await page.addInitScript(() => {
    localStorage.setItem("tokenswitch_router_locale_v1", "en");
    localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ accessToken: "test", expiresAt: "2099-01-01T00:00:00Z" }));
    sessionStorage.setItem("tokenswitch_share_api_token_v1", "share-token");
    sessionStorage.setItem("tokenswitch_share_api_email_v1", "owner@example.com");
  });
  const writes = [];
  const legacyWrites = [];
  const quotaPreviews = [];
  let legacyPolicy = { shareId: "filter-share", revision: 1, blockedModelsByApp: { codex: ["retired"] } };
  let mode = "applied";
  let status = "pending";
  let receipt = "found";
  let receiptReads = 0;
  // Verdicts the abandon endpoint gives, in order; "fail" is an unreadable reply.
  const abandonReplies = [];
  const abandons = [];
  // The fake clock only fires timers that exist, and each receipt poll arms the
  // next one after its response lands, so step the clock until the check holds.
  const runUntil = async (check, label) => {
    for (let i = 0; i < 40; i++) {
      if (await check()) return;
      await page.clock.runFor(500);
      await page.waitForTimeout(20);
    }
    assert.fail("timed out waiting for " + label);
  };
  let release;
  let reviews = 0;
  await page.route("**/v1/**", async route => {
    const request = route.request();
    if (request.url().endsWith("/v1/shares/share-1/models")) {
      return route.fulfill({json:{ shareId:"share-1", supported:true, apps:[{
        app:"codex",state:"ready",updatedAt:1700000000,models:Array.from({length:7},(_,i)=>({id:"catalog-"+i,contextWindow:128000,reasoning:["low","high"]})),
      }] }});
    }
    if (request.method() === "PATCH") {
      const input = request.postDataJSON();
      writes.push(input);
      if (mode === "lost-response") {
        mode = "applied";
        return route.abort("connectionreset");
      }
      if (mode === "held") await new Promise(resolve => { release = resolve; });
      return route.fulfill({ status: mode === "conflict" ? 409 : 200, json: mode === "conflict"
        ? { message: "share changed; reload the editor" }
        : { ok: true, appliedSynchronously: mode !== "queued", edit: { id: input.operationId ?? "edit-1", status: mode === "queued" ? "pending" : "applied" } } });
    }
    if (request.url().endsWith("/value-quota-preview")) {
      const input = request.postDataJSON();
      quotaPreviews.push(input.policies);
      return route.fulfill({ json: { shareId: "usd-share", configRevision: input.expectedConfigRevision, ready: true, capabilityReady: true,
        checks: [], invalidRows: [], rows: Object.keys(input.policies).map(email => ({ email, ready: true, reasonCode: "ready", effectiveFromMs: 1 })) } });
    }
    if (request.url().endsWith("/capability-preview")) {
      const input = request.postDataJSON(), operation = "tool.web_search";
      if (!input.subject) reviews++;
      return route.fulfill({ json: {
        shareId: new URL(request.url()).pathname.split("/").at(-2), configRevision: input.expectedConfigRevision, subject: input.subject,
        ready: true, unavailable: false, displayVersion: 3, previewCredential: "save-ticket",
        expiresAt: Date.now() + 900000,
        rows: [{operation,available:true,selected:false,needsReconfirm:false}],
        requiredAcknowledgements: Object.keys(input.grantCapabilityEdits).map(scope => ({
          condition: "gap:" + scope, scope, operation,
        })),
      } });
    }
    if (request.method() === "POST" && request.url().endsWith("/abandon")) {
      abandons.push(new URL(request.url()).pathname);
      const reply = abandonReplies.shift() ?? "abandoned";
      if (reply === "fail") return route.fulfill({ status: 503, json: { message: "try again" } });
      return route.fulfill({ json: { ok: true, outcome: "abandoned" } });
    }
    if (request.url().includes("/settings-edits/")) {
      receiptReads++;
      if (receipt === "missing") return route.fulfill({ status: 404, json: { message: "settings edit not found" } });
      return route.fulfill({ json: {
        id: new URL(request.url()).pathname.split("/").at(-1), shareId: "share-1", status, errorMessage: "revision conflict",
      } });
    }
    if (request.url().endsWith("/requested-model-blocks/codex/preview")) return route.fulfill({ json: {
      app: "codex", providerId: "codex", scope: "global", legacyModels: ["retired"], affectedShares: 1,
      apps: ["claude", "codex"], generation: 2, revision: 1, token: "preview-receipt", ready: true,
    } });
    if (request.url().endsWith("/filter-share/requested-model-blocks")) {
      if (request.method() === "PUT") {
        legacyWrites.push(request.postDataJSON());
        legacyPolicy = { ...legacyPolicy, revision: 2, blockedModelsByApp: {} };
      }
      return route.fulfill({ json: legacyPolicy });
    }
    if (request.url().endsWith("/requested-model-blocks")) return route.fulfill({ json: { shareId: "share-1", revision: 1, blockedModelsByApp: {} } });
    return route.fulfill({ json: { rows: [], usdCnyRateMicros: 7000000, fxRateFresh: true } });
  });
  await page.goto("http://127.0.0.1:" + server.address().port);
  await page.getByRole("button", { name: "Batch edit", exact: true }).click();
  for (const email of ["a@example.com", "b@example.com"]) {
    await page.getByRole("checkbox", { name: "Select " + email, exact: true }).evaluate(element => element.click());
  }
  await page.getByRole("button", { name: "Edit selected (2)", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const assertBatchDefaults = async (batch) => {
    const checkboxes = batch.getByRole("checkbox");
    assert.equal(await checkboxes.count(), 6);
    for (const checkbox of await checkboxes.all()) {
      assert.equal(await checkbox.isChecked(), false);
    }
    for (const input of await batch.locator('input:not([type="checkbox"]):not([type="hidden"])').all()) {
      assert.equal(await input.isDisabled(), true);
    }
    assert.equal(await batch.getByRole("button", { name: "Apply to 2 users", exact: true }).isDisabled(), true);
  };
  await assertBatchDefaults(dialog);
  for (const checkbox of await dialog.getByRole("checkbox").all()) {
    // Enabling the Token quota with no amount already ticks its "Unlimited".
    if (!await checkbox.isChecked()) await checkbox.evaluate(element => element.click());
    assert.equal(await checkbox.isChecked(), true);
  }
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await page.evaluate(() => window.form.isDirty), false);
  await page.getByRole("button", { name: "Edit selected (2)", exact: true }).click();
  await assertBatchDefaults(dialog);
  await dialog.getByRole("checkbox", { name: "Parallel limit", exact: true }).evaluate(element => element.click());
  const parallel = dialog.getByRole("textbox", { name: "Parallel limit" });
  const unlimited = dialog.getByRole("checkbox", { name: /^unlimited$/i });
  assert.equal(await parallel.inputValue(), "");
  await parallel.fill("12");
  await unlimited.evaluate(element => element.click());
  assert.equal(await parallel.isDisabled(), true);
  await unlimited.evaluate(element => element.click());
  assert.equal(await parallel.inputValue(), "12");
  await parallel.clear();
  await dialog.getByRole("button", { name: "Apply to 2 users", exact: true }).click();
  assert.equal(await dialog.count(), 0);
  assert.deepEqual(await page.evaluate(() => window.form.draft.userUsageEdits), {});
  const appliedDraft = await page.evaluate(() => window.form.draft);
  await page.getByRole("button", { name: "Batch edit", exact: true }).click();
  for (const email of ["a@example.com", "b@example.com"]) {
    await page.getByRole("checkbox", { name: "Select " + email, exact: true }).evaluate(element => element.click());
  }
  await page.getByRole("button", { name: "Edit selected (2)", exact: true }).click();
  await assertBatchDefaults(dialog);
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.deepEqual(await page.evaluate(() => window.form.draft), appliedDraft);
  console.log("PASS batch options default unchecked on first open and after cancel/apply; empty selection cannot apply");
  await page.evaluate(() => window.traffic());
  assert.equal(await page.evaluate(() => window.form.remoteRefreshPending), false);
  await page.getByRole("button", { name: "Persist draft" }).click();
  await page.waitForFunction(() => window.closedCount === 1);
  assert.equal(writes.length, 1);
  assert.equal(writes[0].baseConfigRevision, 5);
  assert.deepEqual(Object.keys(writes[0].patch), ["userGrantEdits"]);
  assert.deepEqual(Object.keys(writes[0].patch.userGrantEdits), ["a@example.com", "b@example.com"]);
  for (const edit of Object.values(writes[0].patch.userGrantEdits)) {
    assert.equal(edit.policy.parallelLimit, 10);
  }
  console.log("PASS batch opt-in, unequal usage, sparse edits, traffic does not create config conflict");

  const reopenAndEdit = async () => {
    await page.evaluate(() => window.reopen());
    await page.waitForFunction(() => !!window.form && !window.form.isDirty);
    await page.evaluate(() => window.form.onDescriptionChange("Changed"));
    await page.waitForFunction(() => window.form.isDirty);
  };
  await reopenAndEdit();
  await page.evaluate(() => window.remote());
  await page.waitForFunction(() => window.form.remoteRefreshPending);
  mode = "conflict";
  await page.getByRole("button", { name: "Persist draft" }).click();
  await page.waitForFunction(() => !!window.form.error);
  assert.equal(writes.at(-1).baseConfigRevision, 5);
  assert.deepEqual(writes.at(-1).patch, { description: "Changed" });
  assert.equal(await page.evaluate(() => window.form.draft.description), "Changed");
  assert.equal(await page.evaluate(() => window.closedCount), 1);
  console.log("PASS frozen baseline and preserved draft on conflict");

  await page.evaluate(() => window.form.resetDraft());
  mode = "queued"; status = "pending";
  await page.evaluate(() => window.form.onDescriptionChange("Queued"));
  await page.waitForFunction(() => window.form.draft.description === "Queued" && window.form.isDirty);
  await page.evaluate(() => { void window.form.save(); void window.form.save(); });
  await page.waitForFunction(() => !window.form.busy && !!window.form.notice);
  const count = writes.length;
  await page.evaluate(() => window.form.save());
  assert.equal(writes.length, count);
  status = "applied";
  await page.clock.runFor(2500);
  await page.waitForFunction(() => window.closedCount === 2);
  await page.clock.runFor(5000);
  assert.equal(await page.evaluate(() => window.closedCount), 2);
  assert.equal(await page.evaluate(() => window.savedCount), 2);
  console.log("PASS duplicate-submit guard, exact queued receipt, single completion/close");

  await reopenAndEdit();
  mode = "held";
  await page.evaluate(() => { void window.form.save(); });
  await page.waitForFunction(() => window.form.busy);
  await page.waitForTimeout(100);
  assert.equal(typeof release, "function");
  await page.evaluate(() => window.replaceSession());
  await page.waitForFunction(() => window.form?.liveShare.shareId === "share-2");
  release();
  await page.clock.runFor(1000);
  assert.equal(await page.evaluate(() => window.closedCount), 2);
  assert.equal(await page.evaluate(() => window.form.liveShare.shareId), "share-2");
  console.log("PASS late old-session response never closes or overwrites a new editor");

  await reopenAndEdit();
  mode = "queued"; status = "pending";
  await page.getByRole("button", { name: "Persist draft" }).click();
  await page.waitForFunction(() => !window.form.busy && !!window.form.notice);
  status = "rejected";
  await page.clock.runFor(2500);
  await page.waitForFunction(() => window.form.error === "revision conflict");
  assert.equal(await page.evaluate(() => window.form.draft.description), "Changed");
  assert.equal(await page.evaluate(() => window.form.isDirty), true);
  assert.equal(await page.evaluate(() => window.closedCount), 2);
  console.log("PASS queued rejection preserves the editable draft and never closes the dialog");

  await page.evaluate(() => window.form.resetDraft());
  await page.waitForFunction(() => !window.form.isDirty);
  await page.evaluate(() => window.form.onDescriptionChange("Lost"));
  mode = "lost-response"; status = "applied"; receipt = "found";
  const lostWrites = writes.length;
  await page.getByRole("button", { name: "Persist draft" }).click();
  await page.waitForFunction(() => window.form?.notice === "Checking whether the save went through…");
  assert.equal(await page.evaluate(() => window.form.error), "");
  assert.equal(await page.evaluate(() => window.form.locked), true);
  assert.ok(writes.at(-1).operationId);
  await runUntil(() => page.evaluate(() => window.closedCount === 3), "lost-response receipt to close the editor");
  assert.equal(writes.length, lostWrites + 1);
  assert.equal(await page.evaluate(() => window.savedCount), 3);
  console.log("PASS lost response with an applied receipt closes once and never shows an error");

  mode = "applied";
  await page.evaluate(() => window.fullDialog());
  await page.getByRole("dialog").waitFor();
  const catalogSearch = page.getByRole("searchbox", { name:"Search model IDs" });
  await catalogSearch.waitFor({timeout:5000});
  assert.equal(await page.getByText("catalog-6", {exact:true}).count(),0);
  await page.getByRole("button",{name:"Show all 7 models"}).click();
  await catalogSearch.fill("catalog-6");
  await page.getByText("catalog-6",{exact:true}).click();
  await page.getByText("low / high",{exact:true}).waitFor();
  await catalogSearch.fill("");
  console.log("PASS Share model catalog expands, searches and shows model capabilities");
  await page.clock.runFor(1000);
  await page.getByRole("button", { name: "Batch edit", exact: true }).click({ timeout: 5000 }).catch(async error => {
    console.error(await page.locator("body").innerText());
    throw error;
  });
  for (const email of ["a@example.com", "b@example.com"]) {
    await page.getByRole("checkbox", { name: "Select " + email, exact: true }).evaluate(element => element.click());
  }
  await page.getByRole("button", { name: "Edit selected (2)", exact: true }).click();
  const batchDialog = page.getByRole("dialog", { name: "Batch edit user limits" });
  await assertBatchDefaults(batchDialog);
  await batchDialog.getByRole("checkbox", { name: "Parallel limit", exact: true }).evaluate(element => element.click());
  await batchDialog.getByRole("textbox", { name: "Parallel limit" }).fill("4");
  await batchDialog.getByRole("button", { name: "Apply to 2 users", exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll('[role="dialog"]').length === 1);
  const beforeSave = writes.length;
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.waitForFunction(() => window.closedCount === 4);
  await page.clock.runFor(5000);
  assert.equal(writes.length, beforeSave + 1);
  assert.equal(await page.getByRole("dialog").count(), 0);
  assert.equal(await page.evaluate(() => window.closedCount), 4);
  console.log("PASS actual nested Share dialogs apply locally and close once on persistence");
  const allowWebSearch = async () => {
    await page.clock.runFor(1000);
    assert.equal(await page.getByRole("switch", { name: "Web search" }).count(), 0);
    const aliceRow = page.getByRole("row").filter({ hasText: "a@example.com" });
    await aliceRow.getByRole("button", { name: "Edit", exact: true }).click();
    await page.clock.runFor(1000);
    const search = page.getByRole("switch", { name: "Web search" });
    await search.waitFor();
    await search.focus();
    await search.press("Space");
    assert.equal(await search.isChecked(), true);
    const child = page.getByRole("dialog").last();
    await child.getByRole("button", { name: "Apply", exact: true }).click();
  };
  await page.evaluate(() => window.capabilityDialog());
  await allowWebSearch();
  const countBeforeCapabilities = writes.length;
  const reviewsBeforeCapabilities = reviews;
  mode = "lost-response";
  receipt = "missing";
  abandonReplies.push("fail", "abandoned");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  const confirm = page.getByRole("alertdialog");
  await confirm.waitFor();
  const confirmationText = await confirm.innerText();
  assert.match(confirmationText, /a@example.com/);
  assert.doesNotMatch(confirmationText, /b@example.com/);
  await confirm.getByRole("button", { name: "Allow and save", exact: true }).click();
  await page.getByText("Checking whether the save went through…", { exact: true }).waitFor();
  const readsBeforeMissing = receiptReads;
  // A missing receipt is not a verdict: the form asks the server to fence the
  // id off, and an unreadable answer keeps it locked and asking.
  await runUntil(async () => abandons.length === 1, "first abandon");
  await page.clock.runFor(1000);
  await page.getByText("Checking whether the save went through…", { exact: true }).waitFor();
  const notSaved = page.getByText(/^The settings were not saved: (Failed to fetch|Load failed)$/);
  assert.equal(await notSaved.count(), 0);
  await runUntil(() => notSaved.count(), "not-saved message");
  assert.equal(receiptReads, readsBeforeMissing + 2);
  assert.equal(abandons.length, 2);
  for (const path of abandons) assert.ok(path.endsWith(`/v1/shares/share-1/settings-edits/${writes.at(-1).operationId}/abandon`), path);
  receipt = "found";
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.waitForFunction(() => window.closedCount === 5);
  assert.equal(writes.length, countBeforeCapabilities + 2);
  assert.equal(reviews, reviewsBeforeCapabilities + 1);
  // The abandoned id is spent: the retry keeps the consent under a new id.
  assert.deepEqual(writes.at(-1).patch, writes.at(-2).patch);
  assert.ok(writes.at(-1).operationId);
  assert.notEqual(writes.at(-1).operationId, writes.at(-2).operationId);
  assert.deepEqual(writes.at(-1).patch.grantCapabilityEdits["a@example.com"].operations, ["tool.web_search"]);
  assert.equal(Object.keys(writes.at(-1).patch.grantCapabilityEdits).length, 1);
  assert.equal(writes.at(-1).patch.userGrantEdits, undefined);
  assert.deepEqual(writes.at(-1).patch.capabilityConsent.acceptUncovered, ["gap:a@example.com"]);
  assert.equal(await confirm.count(), 0);
  console.log("PASS Dashboard authorizes only the selected grant and replays after one confirmation");

  await page.evaluate(() => window.fullDialog());
  const codexBox = page.getByRole("checkbox", { name: "Codex API", exact: true });
  await codexBox.waitFor();
  assert.equal(await codexBox.isDisabled(), true);
  await page.getByText("Upgrade the Client to change Apps", { exact: true }).waitFor();
  await page.evaluate(() => window.appDialog());
  await page.getByText("Disabled on the client", { exact: true }).waitFor();
  const claudeBox = page.getByRole("checkbox", { name: "Claude API", exact: true });
  assert.equal(await codexBox.isChecked(), true);
  assert.equal(await claudeBox.isDisabled(), false);
  await claudeBox.evaluate(element => element.click());
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.waitForFunction(() => window.closedCount === 6);
  assert.deepEqual(writes.at(-1).patch, { support: { claude: false, codex: true, gemini: false } });
  console.log("PASS App edits require Client support and preserve a selected Provider-disabled App");

  await page.evaluate(() => window.policyDialog());
  const policyFrame = page.frameLocator('iframe[title="Provider model policy · supply"]');
  const policyInput = policyFrame.getByRole("textbox", { name: "Model ID" });
  await policyInput.waitFor();
  assert.equal(await page.locator('iframe[title^="Provider model policy"]').count(), 1);
  await page.getByText("Codex supplier", { exact: true }).waitFor();
  assert.equal(await page.getByText("account@example.test", { exact: true }).count(), 0);
  const description = page.getByPlaceholder("Share description");
  await description.fill("Unsaved Share description");
  await policyInput.fill("reject");
  await page.getByRole("button", { name: "Save", exact:true }).click();
  await page.getByText("Provider revision conflict", { exact:true }).waitFor();
  assert.equal(await description.inputValue(), "Unsaved Share description");
  await policyInput.fill("chosen-model");
  const beforeMigration = writes.length;
  await page.getByRole("button", { name: "Preview migration" }).click();
  await page.getByRole("button", { name: "Complete migration" }).click();
  await page.getByText("Legacy Share model blocks", { exact: true }).waitFor({ state: "hidden" });
  assert.deepEqual(legacyWrites, [{ expectedRevision: 1, blockedModelsByApp: { codex: ["retired"] },
    migration: { app: "codex", token: "preview-receipt" } }]);
  assert.equal(writes.length, beforeMigration);
  assert.equal(await description.inputValue(), "Unsaved Share description");
  await page.getByRole("button", { name: "Save", exact:true }).click();
  await description.waitFor({state:"hidden"});
  assert.equal(writes.length, beforeMigration + 1);
  assert.deepEqual(writes.at(-1).patch, {description:"Unsaved Share description"});
  await page.evaluate(() => window.policyDialog());
  await policyInput.fill("policy-only");
  assert.equal(await policyInput.evaluate((el) => el.ownerDocument.defaultView.localStorage.getItem("savedPolicy")), "chosen-model");
  await page.getByRole("button", { name: "Save", exact:true }).click();
  await policyInput.waitFor({state:"hidden"});
  assert.equal(writes.length, beforeMigration + 1, "policy-only save must not send an empty Share patch");
  await page.evaluate(() => window.policyDialog());
  await policyInput.fill("discard");
  await page.getByRole("button", { name: "Reset", exact:true }).click();
  await page.waitForFunction(() => document.querySelector('iframe[title^="Provider model policy"]') && !document.querySelector('iframe[title^="Provider model policy"]').hidden);
  assert.equal(await policyInput.inputValue(), "");
  assert.equal(await policyInput.evaluate((el) => el.ownerDocument.defaultView.localStorage.getItem("savedPolicy")), "policy-only");
  await policyInput.fill("cancel");
  await page.getByRole("button", { name: "Cancel", exact:true }).click();
  await policyInput.waitFor({state:"hidden"});
  console.log("PASS the inline model policy saves and resets with the Share form and keeps rejected drafts open");

  const openPolicy = async (reviewFixture, grantCapabilityPolicy = false) => {
    await page.evaluate(config => window.policyDialog(config), {
      reviewFixture, grantCapabilityPolicy, configuredSupport: { claude: true, codex: true, gemini: false },
    });
    await policyInput.waitFor();
  };
  const policyRequests = () => page.evaluate(() => window.policyRequests);
  const policyActions = async () => (await policyRequests()).map(({ type }) => type);
  const savePolicy = page.getByRole("button", { name: "Save", exact: true });
  const saveAnyway = confirm.getByRole("button", { name: "Save anyway", exact: true });
  const beforePolicy = writes.length;
  await openPolicy("respond", true);
  await policyInput.fill("review-me");
  await description.fill("Keep this draft");
  await allowWebSearch();
  const beforeReview = reviews;
  await savePolicy.click();
  await saveAnyway.waitFor();
  assert.match(await confirm.innerText(), /Model review-me/);
  assert.match(await confirm.innerText(), /<b>Review detail<\/b>/);
  assert.equal(await page.locator('iframe[title^="Provider model policy"]').evaluate(el => el.inert), true);
  assert.deepEqual(await policyActions(), ["review"]);
  assert.equal(writes.length, beforePolicy);
  assert.equal(reviews, beforeReview);
  await confirm.getByRole("button", { name: "Keep editing", exact: true }).click();
  await confirm.waitFor({ state: "hidden" });
  assert.equal(await description.inputValue(), "Keep this draft");
  assert.equal(await policyInput.inputValue(), "review-me");
  assert.deepEqual(await policyActions(), ["review"]);
  assert.equal(writes.length, beforePolicy);
  assert.equal(reviews, beforeReview);
  await savePolicy.click();
  await saveAnyway.click();
  const allowAndSave = confirm.getByRole("button", { name: "Allow and save", exact: true });
  await allowAndSave.waitFor();
  assert.equal(reviews, beforeReview + 1);
  assert.deepEqual(await policyActions(), ["review", "review"]);
  assert.equal(writes.length, beforePolicy);
  await allowAndSave.click();
  await policyInput.waitFor({ state: "hidden" });
  assert.deepEqual(await policyActions(), ["review", "review", "save"]);
  assert.equal(writes.length, beforePolicy + 1);
  assert.equal(writes.at(-1).patch.description, "Keep this draft");
  console.log("PASS policy review precedes grant confirmation and writes, preserves canceled drafts and saves each change once");

  await openPolicy("respond");
  await policyFrame.getByRole("button", { name: "Close Claude" }).click();
  await savePolicy.click();
  await saveAnyway.waitFor();
  assert.match(await confirm.innerText(), /Closing claude/);
  assert.deepEqual((await policyRequests())[0].closing, ["claude"]);
  assert.equal(writes.length, beforePolicy + 1);
  await saveAnyway.click();
  await policyInput.waitFor({ state: "hidden" });
  assert.deepEqual(await policyActions(), ["review"]);
  assert.equal(writes.length, beforePolicy + 2);
  assert.equal(writes.at(-1).patch.support.claude, false);
  console.log("PASS closing an interface alone prompts before the Share write without saving the provider");

  await openPolicy("respond");
  await description.fill("Description only");
  await savePolicy.click();
  await policyInput.waitFor({ state: "hidden", timeout: 4000 });
  assert.deepEqual(await policyActions(), []);
  assert.equal(writes.length, beforePolicy + 3);
  assert.deepEqual(writes.at(-1).patch, { description: "Description only" });
  console.log("PASS description-only edits send no policy review or provider save");

  await openPolicy(null);
  await policyInput.fill("legacy-edit");
  await savePolicy.click();
  await policyInput.waitFor({ state: "hidden", timeout: 4000 });
  assert.deepEqual(await policyActions(), ["save"]);
  assert.equal(await confirm.count(), 0);
  console.log("PASS a legacy policy frame saves directly without a prompt or review delay");

  await openPolicy("silent");
  await policyInput.fill("no-reply");
  await savePolicy.click();
  await page.waitForFunction(() => window.policyRequests.length === 1);
  await page.clock.runFor(9000);
  assert.deepEqual(await policyActions(), ["review"]);
  assert.equal(await savePolicy.isDisabled(), true);
  await page.clock.runFor(1000);
  await policyInput.waitFor({ state: "hidden", timeout: 4000 });
  const timed = await policyRequests();
  assert.deepEqual(timed.map(({ type }) => type), ["review", "save"]);
  assert.notEqual(timed[0].requestId, timed[1].requestId);
  assert.equal(await confirm.count(), 0);
  assert.equal(writes.length, beforePolicy + 3);
  console.log("PASS an unanswered policy review falls through to save after ten seconds");

  const protection = {
    policy: {enabled:false,exemptGrants:true,moderation:"block",zero:"block",low:"observe",rate:"observe",volume:"off",strikes:1,consecutive:10,minInput:4096,minTotal:100000,hours:1,percent:60,samples:30,rpm:60,hourlyTokens:1000000},
    blocks:[],revision:0,users:[],events:[],
  };
  const actions = [];
  await page.route("**/v1/shares/*/protection**", async route => {
    const req = route.request();
    if (req.method() === "POST") {
      const body = req.postDataJSON();
      actions.push(body.action);
      if(body.action==="block") protection.blocks.push({email:body.email,reason:"manual",created:Date.now(),note:body.note,id:"test-block"});
      if(body.action==="release") protection.blocks = [];
      if(body.action==="policy") protection.policy=body.policy;
      return route.fulfill({json:{wouldBlock:0,observed:1}});
    }
    if(req.url().endsWith("/protection"))return route.fulfill({json:{policy:protection.policy,blocks:protection.blocks.map(({email,reason,created})=>({email,reason,created}))}});
    return route.fulfill({json:protection});
  });
  const protectionButton = name => page.getByRole("button",{name,exact:true});
  await page.evaluate(()=>window.protectionDialog(true));
  await protectionButton("Blocklist 0").click();
  await protectionButton("Add user").click();
  await page.getByLabel("Email address",{exact:true}).fill("visitor@example.org");
  await page.getByLabel("Private note",{exact:true}).fill("only-for-owner");
  await protectionButton("Block permanently and publish email").click();
  await protectionButton("Blocklist 1").waitFor();
  await protectionButton("Rules").click();
  await page.getByLabel("Enable automatic protection").check();
  await protectionButton("Simulate last 24 hours").click();
  await page.getByText(/24h simulation/).waitFor();
  await protectionButton("Save rules").click();
  await page.getByText(/Applied immediately/).waitFor();
  await page.evaluate(()=>window.protectionDialog(false));
  await protectionButton("Blocklist 1").click();
  await page.getByText("visitor@example.org",{exact:true}).waitFor();
  assert.equal(await page.getByText(/only-for-owner/).count(),0);
  assert.equal(await protectionButton("Release").count(),0);
  await protectionButton("Rules").click();
  assert(await page.getByLabel("Enable automatic protection").isDisabled());
  await page.evaluate(()=>window.protectionDialog(true));
  await protectionButton("Blocklist 1").click();
  await protectionButton("Release").click();
  await protectionButton("Confirm release").click();
  await protectionButton("Blocklist 0").waitFor();
  assert.deepEqual(actions,["block","preview","policy","release"]);
  await protectionButton("Cancel").click();
  await page.getByRole("dialog").waitFor({state:"hidden"});
  console.log("PASS permanent Free Share blocks, rule preview and read-only public email disclosure");

  // Two different grants have the same masked email. Their amounts must stay
  // attached to their own row, including when nobody is signed in.
  const detailReads = [];
  const windowEnd = new Date(Date.now() + 36_000_000).toISOString();
  const usd = (email, usedPicos, limitUsdMicros = "2000000") => ({
    email, role: "shareto", tokensUsed: 987654321, tokenPeriod: "accountReset", resetsAt: windowEnd,
    valueQuota: { usedPicos, limitUsdMicros, stale: false },
  });
  await page.route("**/v1/shares/limits-*/**", async route => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith("/user-limit-status")) {
      return route.fulfill({json:{rows:[
        usd("a***e@example.org", "1250000000000"),
        usd("a***e@example.org", "0", "3000000"),
        usd("p***g@example.org", undefined, "4000000"),
        {email:"t***s@example.org", role:"owner", tokenPeriod:"week", tokensUsed:500000, tokenLimit:1000000},
        ...(url.pathname.includes("limits-self") ? [usd("me@example.org", "1")] : []),
      ]}});
    }
    if (/\/(user-usage-breakdown|value-quota-breakdown|value-quota-status)$/.test(url.pathname)) {
      detailReads.push([url.pathname.split("/").at(-1), url.searchParams.get("email")]);
      return route.fulfill({json:{rows:[], status:{email:"me@example.org", usedPicos:"1", manualOffsetPicos:"0", pendingRiskPicos:"0"}}});
    }
    return route.fallback();
  });
  await page.evaluate(() => window.errorDialog("limits-guest", false));
  const limitsTable = page.locator("table").filter({hasText:"a***e@example.org"});
  await limitsTable.waitFor();
  const limitRows = limitsTable.locator("tbody > tr");
  assert.equal(await limitsTable.locator("button[aria-expanded]").count(), 0);
  assert.match(await limitRows.nth(0).innerText(), /\$1\.25 \/ US\$2.*Account reset cycle/);
  assert.match(await limitRows.nth(0).innerText(), /Resets in/);
  assert.equal(await limitRows.nth(0).getByRole("progressbar").getAttribute("aria-valuenow"), "62.5");
  assert.match(await limitRows.nth(1).innerText(), /\$0\.00 \/ US\$3/);
  assert.equal(await limitRows.nth(1).getByRole("progressbar").getAttribute("aria-valuenow"), "0");
  assert.match(await limitRows.nth(2).innerText(), /— \/ US\$4/);
  assert.equal(await limitRows.nth(2).getByRole("progressbar").count(), 0);
  assert.match(await limitRows.nth(3).innerText(), /Calendar week/);
  assert.equal(await limitRows.nth(3).getByRole("progressbar").getAttribute("aria-valuenow"), "50");
  assert.deepEqual(detailReads, []);
  await page.evaluate(() => {
    window.viewerSession = {authenticated:true, user:{email:"ME@example.org"}};
    window.errorDialog("limits-self", false);
  });
  const own = limitsTable.getByRole("row").filter({hasText:"me@example.org"});
  await own.waitFor();
  assert.match(await own.innerText(), /\$0\.000000000001 \/ US\$2/);
  assert.equal(await limitsTable.locator("button[aria-expanded]").count(), 1);
  await own.getByRole("button", {name:"Quota breakdown"}).click();
  await limitsTable.getByRole("heading", {name:"Quota breakdown"}).waitFor();
  await runUntil(() => detailReads.length === 2, "own quota details");
  assert.deepEqual(detailReads.sort(), [["user-usage-breakdown","me@example.org"],["value-quota-breakdown","me@example.org"]]);
  await page.evaluate(() => {
    window.viewerSession = null;
    window.errorDialog("limits-guest", false);
  });
  await own.waitFor({state:"detached"});
  await limitsTable.waitFor();
  assert.equal(await limitsTable.locator("button[aria-expanded]").count(), 0);
  assert.equal(await limitsTable.getByRole("heading", {name:"Quota breakdown"}).count(), 0);
  console.log("PASS public USD quotas, masked rows, unknown usage and self-only details");

  let lostRental = false;
  let releaseSlowError;
  const errorReads = [];
  await page.route("**/v1/shares/*/recent-errors**", async route => {
    const url = new URL(route.request().url());
    const share = url.pathname.split("/")[3];
    const params = url.searchParams;
    errorReads.push(params);
    const canRead = share !== "visitor" && !lostRental;
    if (!canRead && params.get("view") === "history") return route.fulfill({status:403,json:{message:"expired"}});
    const cursor = params.get("cursor");
    const code = Number(params.get("statusCode")) || 429;
    if (code === 408) await new Promise(resolve => { releaseSlowError = resolve; });
    const error = (index) => ({
      id: "err-" + index, shareId: share, requestId:"req-" + index, requestSource:"user",
      statusCode:code, method:"POST", path:"/v1/messages", callerEmail:"b***r@example.test",
      bodyText:JSON.stringify({error:"Error body " + index}), bodyCaptureReason:"buffered",
      capturedAt:"2026-12-01T10:11:12Z", contentType:"application/json", bodyTruncated:false,
    });
    if (!canRead) return route.fulfill({json:{mode:"recent",canViewErrorHistory:false,errors:[1,2,3].map(error)}});
    return route.fulfill({json:{
      mode:"history",canViewErrorHistory:true, retentionDays:3,
      availableStatusCodes:cursor ? undefined : [429,503,529],
      pageCursor:cursor || "first", nextCursor:cursor === "second" ? undefined : "second",
      hasMore:cursor !== "second", errors:code===404 ? [] : [cursor === "second" ? 4 : 5, 6].map(error),
    }});
  });
  await page.evaluate(()=>window.errorDialog("visitor",false));
  await page.getByText("Error body 3",{exact:false}).waitFor();
  assert.equal(await page.getByLabel("Error status code").count(),0);
  assert.equal(await page.getByLabel("Error history pages").count(),0);
  assert.equal(errorReads.at(-1).toString(),"view=auto");
  await page.evaluate(()=>window.errorDialog("owner",true));
  const statusFilter = page.getByLabel("Error status code",{exact:true});
  const pages = page.getByRole("navigation",{name:"Error history pages"});
  const nextError = pages.getByRole("button",{name:"Next"});
  const previousError = pages.getByRole("button",{name:"Previous"});
  await statusFilter.waitFor();
  await page.getByText("Last 3 days",{exact:true}).waitFor();
  await page.getByText("Error body 5",{exact:false}).waitFor();
  await description.fill("Unsaved while reading errors");
  await page.evaluate(() => {
    window.copiedErrorFields = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async text => window.copiedErrorFields.push(text) },
    });
  });
  await page.getByRole("button", { name: "Copy request ID", exact: true }).click();
  await page.getByRole("button", { name: "Copy response body", exact: true }).click();
  assert.deepEqual(await page.evaluate(() => window.copiedErrorFields), ["req-5", JSON.stringify({error:"Error body 5"})]);
  await page.evaluate(() => { delete navigator.clipboard; });
  assert.equal(await page.getByText("Error body 6",{exact:false}).isVisible(),false);
  await page.locator("details summary").filter({hasText:"HTTP 429"}).last().click();
  await page.getByText("Error body 6",{exact:false}).waitFor();
  const initialReads = errorReads.length;
  await statusFilter.fill("200");
  assert.equal(await statusFilter.getAttribute("aria-invalid"), "true");
  await statusFilter.blur();
  assert.equal(await statusFilter.inputValue(), "");
  assert.equal(errorReads.length, initialReads);
  await statusFilter.fill("408");
  await runUntil(() => !!releaseSlowError, "slow error filter");
  await statusFilter.fill("529");
  await page.locator("summary").filter({hasText:"HTTP 529"}).first().waitFor();
  releaseSlowError();
  assert.equal(errorReads.at(-1).get("statusCode"),"529");
  await nextError.click();
  await page.getByText("Error body 4",{exact:false}).waitFor();
  assert.equal(await page.locator("summary").filter({hasText:"HTTP 408"}).count(), 0);
  assert.equal(errorReads.at(-1).get("cursor"),"second");
  assert(await nextError.isDisabled());
  const codeList = await statusFilter.getAttribute("list");
  assert.deepEqual(await page.locator("datalist").evaluateAll((lists,id)=>Array.from(lists.find(l=>l.id===id).options,o=>o.value),codeList),["429","503","529"]);
  await previousError.click();
  await page.getByText("Error body 5",{exact:false}).waitFor();
  assert.equal(errorReads.at(-1).get("cursor"),"first");
  await pages.getByLabel("Per page").selectOption("50");
  await page.waitForFunction(()=>document.querySelector("nav[aria-label='Error history pages'] select").value==="50");
  await page.getByText("Error body 5",{exact:false}).waitFor();
  assert.equal(errorReads.at(-1).get("limit"),"50");
  assert.equal(errorReads.at(-1).has("cursor"),false);
  await statusFilter.fill("404");
  await page.getByText("No matching errors for HTTP 404.").waitFor();
  await page.getByRole("button",{name:"All status codes"}).click();
  await page.getByText("Error body 5",{exact:false}).waitFor();
  assert.equal(errorReads.at(-1).has("statusCode"),false);
  assert.equal(await description.inputValue(), "Unsaved while reading errors");
  // The other three privileged roles enter through the read-only dialog.
  await page.setViewportSize({width:375,height:812});
  await page.evaluate(()=>window.errorDialog("tenant",false));
  await pages.getByLabel("Per page").waitFor();
  await statusFilter.fill("503");
  await page.locator("summary").filter({hasText:"HTTP 503"}).first().waitFor();
  await nextError.click();
  await page.getByText("Error body 4",{exact:false}).waitFor();
  await page.getByRole("button",{name:"Refresh error history"}).click();
  await page.getByText("Error body 5",{exact:false}).waitFor();
  assert.equal(errorReads.at(-1).get("statusCode"),"503");
  assert.equal(errorReads.at(-1).has("cursor"),false);
  lostRental=true;
  await nextError.click();
  await page.getByText("Error body 3",{exact:false}).waitFor();
  assert.equal(await pages.count(),0);
  assert.equal(await page.getByText("Error body 5",{exact:false}).count(),0);
  await page.setViewportSize({width:1280,height:720});
  await page.evaluate(()=>window.errorDialog("owner",true));
  await protectionButton("Cancel").click();
  await page.getByRole("dialog").waitFor({state:"hidden"});
  console.log("PASS Share error previews, history in both dialogs, status filters, paging and rental expiry");

  await page.evaluate(() => window.hoursDialog());
  await page.clock.runFor(1000);
  const listing = page.getByRole("link", {name:"Token Market · Listing"});
  await listing.waitFor();
  assert.equal(await listing.getAttribute("href"),"/token-market/?view=selling&share=share-1");
  const roleRow = page.getByRole("row").filter({ has:listing });
  assert.equal(await roleRow.getByRole("button", {name:"Edit", exact:true}).count(),0);
  assert.equal(await roleRow.getByRole("button", {name:"Remove", exact:true}).count(),0);
  await page.keyboard.press("Escape");
  console.log("PASS protected market grant links to the Share listing without a generic editor");

  // Lifting a USD-equivalent limit: one tick, no conversion to Tokens, no projection.
  const usdRow = page.getByRole("row").filter({ hasText: "a@example.com" });
  const quotaUnlimited = page.getByRole("checkbox", { name: /limit: unlimited$/i });
  const applyQuota = page.getByRole("button", { name: "Apply", exact: true });
  await page.evaluate(() => window.usdDialog());
  await usdRow.getByRole("button", { name: "Edit", exact: true }).click();
  await quotaUnlimited.waitFor();
  const quotaAmount = page.locator("input[value='700']");
  assert.equal(await quotaUnlimited.isChecked(), false);
  assert.equal(await quotaAmount.count(), 1);
  await quotaAmount.fill("");
  await applyQuota.click();
  await page.getByText("Enter an amount, or tick unlimited.", { exact: false }).first().waitFor();
  assert.equal(await quotaUnlimited.isChecked(), false);
  await quotaUnlimited.evaluate(element => element.click());
  assert.equal(await quotaUnlimited.isChecked(), true);
  await page.clock.runFor(1000);
  await runUntil(() => quotaPreviews.at(-1)?.["a@example.com"]?.valueQuota === undefined
    && !!quotaPreviews.at(-1)?.["a@example.com"], "the preview of the lifted limit");
  assert.deepEqual(quotaPreviews.at(-1), { "a@example.com": { tokenPeriod: "accountReset" } });
  await runUntil(() => applyQuota.isEnabled(), "a ready preview");
  await applyQuota.click();
  await quotaUnlimited.waitFor({ state: "hidden" });
  const writesBeforeLift = writes.length;
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await runUntil(() => writes.length > writesBeforeLift, "the lifted limit");
  const lifted = writes.at(-1).patch.userGrantEdits["a@example.com"];
  assert.deepEqual(lifted.policy, { tokenPeriod: "accountReset" });
  assert.equal(lifted.quotaUnitConversion, undefined);
  console.log("PASS a USD-equivalent limit can be lifted with one tick");

  // Pass a built tokenswitch-client web-dist to exercise both Web applications together.
  if (process.argv[2]) {
    const { testShareInterfaces } = await import("./share-interfaces-browser-fixture.mjs");
    await testShareInterfaces(page, process.argv[2], writes);
  }

  const standalone = await page.evaluate(() => ({ ...window.shareFixture, grantCapabilityPolicy: true }));
  const auth = { authenticated: true, canManage: true, user: { email: standalone.ownerEmail } };
  const directWrites = [];
  let shareReads = 0;
  let standaloneBeforeSave = {};
  let failNextShareRead = false;
  let loseAcceptedStandaloneSave = false;
  let lostStandaloneReceipt;
  const standaloneAbandons = [];
  // Replies for the next snapshot reads, in order: "fail" (503) or "stale" (the revision before the last save).
  const shareLoads = [];
  await page.route("**/share-api/**", async route => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    if (pathname === "/share-api/context") return route.fulfill({ json: { subdomain: standalone.subdomain } });
    if (pathname === "/share-api/share") {
      shareReads++;
      const load = failNextShareRead ? "fail" : shareLoads.shift();
      failNextShareRead = false;
      if (load === "fail") return route.fulfill({ status: 503, json: { message: "Share temporarily unavailable" } });
      if (load === "stale") return route.fulfill({ json: { share: { ...standalone, ...standaloneBeforeSave }, auth } });
      return route.fulfill({ json: { share: standalone, auth } });
    }
    if (pathname === "/share-api/share/settings-edits/edit-s") {
      // The queued edit lands, but the refresh right after it fails once.
      if (standalone.activeEdit) {
        standalone.configRevision++;
        standalone.description = "Saved remotely";
        delete standalone.activeEdit;
        failNextShareRead = true;
      }
      return route.fulfill({ json: { id: "edit-s", status: "applied" } });
    }
    if (pathname.startsWith("/share-api/share/settings-edits/")) {
      if (pathname.endsWith("/abandon")) {
        standaloneAbandons.push(pathname);
        return route.fulfill({ json: { ok: true, outcome: "exists", edit: lostStandaloneReceipt } });
      }
      return route.fulfill({ status: 404, json: { message: "settings edit not found" } });
    }
    if (pathname.endsWith("/requested-model-blocks")) return route.fulfill({ json: {
      shareId: standalone.shareId, revision: 1, blockedModelsByApp: {},
    } });
    if (pathname.endsWith("/capability-preview")) {
      const input = request.postDataJSON();
      return route.fulfill({ json: {
        displayVersion: 3, shareId: standalone.shareId, configRevision: input.expectedConfigRevision,
        subject: input.subject, ready: true, unavailable: false,
        rows: [{ operation: "tool.web_search", selected: true, available: true, needsReconfirm: false }],
        previewCredential: "standalone-ticket", expiresAt: Date.now() + 900000,
      } });
    }
    if (pathname.endsWith("/settings")) {
      const input = request.postDataJSON();
      directWrites.push(input);
      standaloneBeforeSave = { configRevision: standalone.configRevision, description: standalone.description };
      standalone.configRevision++;
      if (input.patch.description !== undefined) standalone.description = input.patch.description;
      standalone.userGrants["a@example.com"].policy.allowedOperations = [];
      const edit = {
        id: input.operationId ?? "edit-sync", status: "applied",
        patch: { ...input.patch, editContext: { operationId: input.operationId ?? "edit-sync", expectedConfigRevision: input.baseConfigRevision } },
      };
      if (loseAcceptedStandaloneSave) {
        loseAcceptedStandaloneSave = false;
        lostStandaloneReceipt = edit;
        return route.abort("connectionreset");
      }
      return route.fulfill({ json: { ok: true, appliedSynchronously: true, edit } });
    }
    return route.fulfill({ json: {} });
  });
  standalone.userGrants["a@example.com"].policy.allowedOperations = ["tool.web_search"];
  delete standalone.userGrants["a@example.com"].policy.parallelLimit;
  await page.goto(`http://127.0.0.1:${server.address().port}/?standalone`);
  await page.getByRole("row").filter({ hasText: "a@example.com" }).getByRole("button", { name: "Edit", exact: true }).click();
  const standaloneDialog = page.getByRole("dialog");
  const standaloneUnlimited = standaloneDialog.getByRole("checkbox", { name: /^unlimited$/i });
  const standaloneParallel = standaloneDialog.getByRole("textbox", { name: "Parallel limit" });
  assert.equal(await standaloneUnlimited.isChecked(), true);
  assert.equal(await standaloneParallel.isDisabled(), true);
  await standaloneUnlimited.evaluate(element => element.click());
  assert.equal(await standaloneParallel.inputValue(), "");
  await standaloneUnlimited.evaluate(element => element.click());
  const standaloneSearch = page.getByRole("switch", { name: "Web search" });
  await standaloneSearch.waitFor();
  await standaloneSearch.focus();
  await standaloneSearch.press("Space");
  assert.equal(await standaloneSearch.isChecked(), false);
  await page.getByRole("dialog").getByRole("button", { name: "Apply", exact: true }).click();
  await Promise.all([
    page.waitForResponse(response => response.request().method() === "PATCH" && response.ok()),
    page.getByRole("button", { name: "Save", exact: true }).click(),
  ]);
  assert.equal(directWrites.length, 1);
  assert.deepEqual(directWrites[0].patch.grantCapabilityEdits, { "a@example.com": { expectedRevision: 3, operations: [] } });
  console.log("PASS standalone Share revokes the selected grant");

  // A synchronous save lands, but the read after it fails and the next one
  // still predates it: the form stays locked until a snapshot reaches the
  // saved revision, so the old values are never editable again.
  const syncFieldset = page.locator("fieldset");
  await page.getByText("Saved. The change is in effect.", { exact: true }).waitFor();
  await page.locator("textarea").fill("Saved now");
  const readsBeforeSync = shareReads;
  shareLoads.push("fail", "stale");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.getByText("Saved. Loading the latest settings…", { exact: true }).waitFor();
  assert.equal(directWrites.length, 2);
  assert.equal(await syncFieldset.evaluate(element => element.disabled), true);
  await runUntil(async () => shareReads >= readsBeforeSync + 2, "stale snapshot read");
  assert.equal(await syncFieldset.evaluate(element => element.disabled), true);
  await page.getByText("Saved. Loading the latest settings…", { exact: true }).waitFor();
  await runUntil(async () => !(await syncFieldset.evaluate(element => element.disabled)), "saved revision read");
  assert.equal(shareReads, readsBeforeSync + 3);
  assert.equal(await page.locator("textarea").inputValue(), "Saved now");
  assert.equal(await page.getByText("Saved. Loading the latest settings…", { exact: true }).count(), 0);
  console.log("PASS standalone Share stays locked after a synchronous save until the saved revision loads");

  loseAcceptedStandaloneSave = true;
  await page.locator("textarea").fill("Recovered after the response was lost");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.getByText("Checking whether the save went through…", { exact: true }).waitFor();
  assert.equal(await syncFieldset.evaluate(element => element.disabled), true);
  await runUntil(() => page.getByText("Saved. The change is in effect.", { exact: true }).count(), "existing receipt from abandon");
  await runUntil(async () => !(await syncFieldset.evaluate(element => element.disabled)), "recovered saved revision");
  assert.deepEqual(standaloneAbandons, [
    `/share-api/share/settings-edits/${directWrites.at(-1).operationId}/abandon`,
  ]);
  assert.equal(await page.locator("textarea").inputValue(), "Recovered after the response was lost");
  console.log("PASS standalone Share takes the applied receipt returned by the abandon endpoint");

  standalone.activeEdit = { id: "edit-s", status: "pending" };
  await page.goto(`http://127.0.0.1:${server.address().port}/?standalone`);
  const fieldset = page.locator("fieldset");
  await fieldset.waitFor();
  assert.equal(await fieldset.evaluate(element => element.disabled), true);
  await runUntil(() => page.getByText("Share temporarily unavailable", { exact: true }).count(), "failed refresh");
  await page.getByText("Saved. Loading the latest settings…", { exact: true }).waitFor();
  const readsAfterFailure = shareReads;
  await runUntil(async () => shareReads > readsAfterFailure, "snapshot re-read");
  await page.clock.runFor(5000);
  assert.equal(shareReads, readsAfterFailure + 1);
  assert.equal(await fieldset.evaluate(element => element.disabled), false);
  assert.equal(await page.locator("textarea").inputValue(), "Saved remotely");
  assert.equal(await page.getByText("Share temporarily unavailable", { exact: true }).count(), 0);
  console.log("PASS standalone Share re-reads a stale snapshot after an applied receipt and unlocks");
  assert.deepEqual(pageErrors, []);
} finally {
  await browser?.close();
  await new Promise(resolve => server.close(resolve));
}
