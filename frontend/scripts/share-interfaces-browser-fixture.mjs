import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { basename, join, resolve } from "node:path";

async function checkMergeLayout(iframe, frame) {
  for (const width of [320, 375, 414, 768]) {
    await iframe.evaluate((element, size) => { element.style.width = size + "px"; }, width);
    const rows = await frame.getByRole("radio").evaluateAll((radios) => radios.map((input) => {
      const row = input.closest("label").getBoundingClientRect();
      const radio = input.getBoundingClientRect();
      const text = input.nextElementSibling.getBoundingClientRect();
      return {
        radioWidth: radio.width, radioHeight: radio.height, textWidth: text.width,
        available: row.width, gap: text.left - radio.right, right: row.right - text.right,
        fits: document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1,
      };
    }));
    assert.equal(rows.length, 2);
    for (const row of rows) {
      assert.ok(row.radioWidth >= 14 && row.radioWidth <= 20 && row.radioHeight === row.radioWidth);
      assert.ok(row.gap >= 4 && row.right >= -1 && row.textWidth >= row.available - 40 && row.fits,
        "Merge summary clipped at " + width + "px: " + JSON.stringify(row));
    }
  }
  await iframe.evaluate((element) => element.style.removeProperty("width"));
}

async function checkPolicyScrolling(page, frame) {
  const body = page.locator(".share-edit-surface .modal__body");
  const scrollTop = () => body.evaluate((element) => element.scrollTop);
  const readPage = () => page.evaluate(() => window.scrollY);
  const behindDialog = await readPage();
  const waitForModalScroll = (previous) => page.waitForFunction(
    (start) => document.querySelector(".share-edit-surface .modal__body").scrollTop > start,
    previous, { timeout: 4000 },
  );
  const choose = frame.getByRole("button", { name: "Choose a Devin model" });
  await choose.hover();
  const before = await scrollTop();
  await page.mouse.wheel(0, 120);
  await waitForModalScroll(before);
  assert.equal(await readPage(), behindDialog);

  await choose.click();
  const list = frame.getByRole("listbox");
  await list.getByRole("option").first().waitFor();
  await list.hover();
  const beforeList = await scrollTop();
  assert.ok(await list.evaluate((el) => el.scrollHeight > el.clientHeight));
  await page.mouse.wheel(0, 100);
  await list.evaluate((list) => new Promise((resolve, reject) => {
    if (list.scrollTop > 0) return resolve();
    const timer = setTimeout(() => reject(new Error("Candidate list did not scroll")), 4000);
    list.addEventListener("scroll", () => { clearTimeout(timer); resolve(); }, { once: true });
  }));
  assert.equal(await scrollTop(), beforeList);
  // The candidate list keeps the wheel at its end, so the dialog behind it stays in place.
  await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await list.getByRole("option").last().hover();
  const atBoundary = await scrollTop();
  await page.mouse.wheel(0, 120);
  await page.waitForTimeout(300);
  assert.equal(await scrollTop(), atBoundary);
  assert.equal(await readPage(), behindDialog);
  await frame.getByRole("textbox", { name: /search/i }).press("Escape");
  await list.waitFor({ state: "hidden" });
}

async function checkClientRefresh(context, clientOrigin, clientRoute, preferenceKey) {
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  try {
    await page.route(clientOrigin + "/**", clientRoute);
    await page.goto(clientOrigin + "/policy-frame?view=providers");
    const edit = page.getByRole("button", { name: "Edit", exact: true });
    const section = (id) => page.locator("#bundle-nav-" + id).click();
    const codex = page.getByRole("button", { name: "Codex API", exact: true });
    await page.getByRole("button", { name: /^WorkBuddy · Supported/ }).waitFor();
    await edit.click();
    await section("access");
    const summary = page.locator("#bundle-card-clients [data-agent-summary]");
    await summary.getByText("WorkBuddy", { exact: true }).waitFor();
    assert.equal(await summary.getByText("Codex", { exact: true }).count(), 1);
    const clients = page.locator("#bundle-card-clients");
    await clients.waitFor();
    assert.equal(await clients.getAttribute("aria-expanded"), "false");
    assert.match(await clients.innerText(), /Claude Code/);
    assert.match(await clients.innerText(), /WorkBuddy/);
    assert.equal(await clients.locator("button, a, input").count(), 0);
    await clients.click();
    await page.getByText("Chat Completions", { exact: true }).first().waitFor();
    await page.getByText("Pi Agent", { exact: true }).first().waitFor();
    await clients.click();
    await section("models");
    assert.equal(await codex.getAttribute("aria-expanded"), "false");
    await codex.click();
    await page.reload();
    await edit.click();
    await section("models");
    assert.equal(await codex.getAttribute("aria-expanded"), "true");
    assert.equal(await page.getByRole("button", { name: "Save", exact: true }).isDisabled(), true);
    assert.deepEqual(errors, []);
    return await page.evaluate((key) => localStorage.getItem(key), preferenceKey);
  } finally {
    await page.close();
  }
}

// Called by share-settings-browser-test with a built Client web-dist as its argument.
// Only the HTTP services are fixtures. Both applications, including the ticket handshake,
// model editor, host checkboxes and outer save button, run in separate browser origins.
export async function testShareInterfaces(page, distDir, shareWrites) {
  const dist = resolve(distDir);
  const staticDir = fileURLToPath(new URL("../out/_next/static/", import.meta.url));
  const styles = (await readdir(staticDir, { recursive: true })).filter((name) => name.endsWith(".css"));
  assert.ok(styles.length, "Build the Router frontend before running the paired browser check");
  const css = await Promise.all(styles.map((name) => readFile(join(staticDir, name), "utf8")));
  const style = await page.addStyleTag({ content: css.join("\n") + "\n#root { min-height: 180vh; }" });
  const clientOrigin = "http://localhost:" + new URL(page.url()).port;
  const preferenceKey = 'provider-disclosures:v1:["owner","supply"]';
  const appNames = ["claude", "codex"];
  const providerWrites = [];
  let sold = false;
  const surfaces = Object.fromEntries(
    appNames.map((app) => [
      app,
      {
        app,
        profileId: app + ".devin_oauth",
        revision: 1,
        providerType: "devin_oauth",
        providerTypeId: "devin_oauth",
        provider: {
          id: app,
          name: "Devin OAuth",
          meta: {
            authBinding: {
              source: "managed_account",
              authProvider: "devin_oauth",
              accountId: "test-account",
              authIdentityGeneration: 1,
            },
          },
          settingsConfig: {
            modelMapping:
              app === "claude" ? { mode: "single", upstreamModel: "swe-2-1-max" } : { mode: "passthrough" },
          },
        },
        identity: { status: "bound" },
        credentialConfigured: true,
        credentialSlots: [],
      },
    ]),
  );
  const bundle = {
    id: "supply",
    name: "Devin OAuth",
    familyId: "family.devin_oauth",
    revision: 1,
    modelPolicyScope: "per_app",
    enabledApps: appNames,
    supportedApps: appNames,
    surfaces,
    testApp: "codex",
    surfaceTestModels: {},
    transport: {},
    credentialConfigured: true,
    credentialSlots: [],
  };
  await page.route("**/v1/auth/client-web-tickets", (route) =>
    route.fulfill({ json: { ticket: "test", origin: clientOrigin } }),
  );
  const clientRoute = async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/policy-frame") return route.fulfill({ path: join(dist, "index.html") });
    if (path.startsWith("/assets/")) return route.fulfill({ path: join(dist, "assets", basename(path)) });
    if (path === "/web-api/auth/router-exchange")
      return route.fulfill({ json: { token: "test-session", expiresAt: "2099-01-01T00:00:00Z" } });
    if (path === "/web-api/usage/clients") return route.fulfill({ json: [] });
    if (path === "/web-api/context") return route.fulfill({ json: { mode: "local-admin" } });
    if (path.endsWith("/get_provider_bundles")) return route.fulfill({ json: [bundle] });
    if (path.endsWith("/get_provider_bundle")) return route.fulfill({ json: bundle });
    if (path.endsWith("/get_provider_bundle_delete_preview"))
      return route.fulfill({ json: { bundleId: bundle.id, shareIds: ["filter-share"] } });
    if (path.endsWith("/list_shares"))
      return route.fulfill({ json: sold ? [{ id: "filter-share", app: "codex", bindings: { claude: "claude", codex: "codex" }, marketSale: {
        affectedBuyers: 1, daily: { status: "paused" }, token: { status: "unlisted" },
        dailyUrl: "https://router.example/", tokenUrl: "https://router.example/",
      } }] : [] });
    if (path.endsWith("/auth_list_accounts"))
      return route.fulfill({ json: [{ id: "test-account", provider: "devin_oauth", authIdentityGeneration: 1 }] });
    if (path.endsWith("/fetch_devin_account_models"))
      return route.fulfill({
        json: { ...route.request().postDataJSON(), stale: false, fetchedAtMs: Date.now(),
          models: Array.from({ length: 32 }, (_, i) => ({ id: "swe-fixture-" + i, displayName: "SWE " + i })) },
      });
    if (path.endsWith("/upsert_provider_bundle")) {
      const { bundle: write } = route.request().postDataJSON();
      assert.equal(write.expectedRevision, bundle.revision);
      providerWrites.push(write);
      bundle.revision++;
      bundle.modelPolicyScope = write.modelPolicyScope;
      for (const surface of write.surfaces) {
        const policy = write.modelPolicyScope === "global" ? write : surface;
        surfaces[surface.app].provider.settingsConfig.modelMapping = {
          mode: policy.modelPolicy,
          upstreamModel: policy.upstreamModel,
          requestFilter: policy.requestFilter,
        };
      }
      return route.fulfill({ json: bundle });
    }
    return route.fulfill({ status: 404, json: {} });
  };
  await page.route(clientOrigin + "/**", clientRoute);
  const preference = await checkClientRefresh(page.context(), clientOrigin, clientRoute, preferenceKey);
  assert.equal(JSON.parse(preference).activeApp, "codex");
  // Browsers can partition iframe storage. Give the child the same manual
  // preference in either case so the isolation check exercises both engines.
  await page.addInitScript(({ origin, key, value }) => {
    if (location.origin === origin && localStorage.getItem(key) === null) localStorage.setItem(key, value);
  }, { origin: clientOrigin, key: preferenceKey, value: preference });
  const overrides = {
    configuredSupport: { claude: true, codex: true, gemini: false },
    appProviders: Object.fromEntries(
      appNames.map((app) => [
        app,
        [
          {
            app,
            id: app,
            name: "Devin OAuth",
            providerType: "devin_oauth",
            providerIdentity: { schemaVersion: 1, familyId: bundle.familyId, category: "devin", displayName: "Devin OAuth", revision: 1, catalogVersion: "test" },
            bundleId: bundle.id,
            enabled: true,
            isCurrent: true,
            modelPolicyScope: "per_app",
            modelPolicy: surfaces[app].provider.settingsConfig.modelMapping,
          },
        ],
      ]),
    ),
  };
  const open = (extra = {}) => page.evaluate((config) => window.policyDialog(config), { ...overrides, ...extra });
  const frame = page.frameLocator('iframe[title="Provider model policy · supply"]');
  const iframe = page.locator('iframe[title="Provider model policy · supply"]');
  const save = page.getByRole("button", { name: "Save", exact: true });
  const cancel = page.getByRole("button", { name: "Cancel", exact: true });
  const codexOpen = frame.getByRole("switch", { name: "Codex API · Open on this Share" });
  const start = shareWrites.length;
  await open();
  await codexOpen.waitFor();
  assert.equal(await page.getByRole("checkbox", { name: "Codex API", exact: true }).count(), 0);
  const agents = page.locator("[data-agent-compatibility]");
  const summary = agents.locator(":scope > summary");
  assert.equal(await agents.count(), 1);
  assert.match(await summary.innerText(), /Claude Code/);
  assert.match(await summary.innerText(), /Local tests only/);
  assert.equal(await summary.getByText("Pi Agent", { exact: true }).count(), 1);
  assert.equal(await summary.getByText("Codex", { exact: true }).count(), 1);
  assert.match(await summary.innerText(), /WorkBuddy/);
  await summary.press("Enter");
  await agents.getByText("Chat Completions", { exact: true }).first().waitFor();
  await agents.getByText("Pi Agent", { exact: true }).first().waitFor();
  assert.ok(await summary.locator('img[alt=""], svg').count() >= 4);
  await summary.press("Space");
  const modelDetails = frame.getByRole("button", { name: "Model details", exact: true });
  const help = frame.getByRole("dialog", { name: "Model details", exact: true });
  await modelDetails.waitFor();
  const initialHeight = await iframe.evaluate((el) => el.clientHeight);
  await modelDetails.hover();
  await help.hover();
  assert.match(await help.innerText(), /swe-2-1-max/);
  assert.equal(await iframe.evaluate((el) => el.clientHeight), initialHeight);
  assert.equal(await frame.locator('[aria-label*="Saved runtime configuration"]').count(), 0);
  await modelDetails.click();
  await modelDetails.press("Escape");
  await help.waitFor({ state: "hidden" });
  await checkPolicyScrolling(page, frame);
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  assert.equal(await codexOpen.isChecked(), true);
  await frame.getByRole("tab", { name: "Allowlist", exact: true }).click();
  await frame.getByRole("tab", { name: "Allowlist", exact: true, selected: true }).waitFor();
  const search = frame.getByRole("searchbox", { name: "Search model candidates" });
  await search.fill("never-send-search");
  assert.equal(await frame.getByRole("textbox", { name: /exact model ID/i }).inputValue(), "");
  const longModel = "unsaved-" + "model".repeat(45);
  await frame.getByRole("textbox", { name: /exact model ID/i }).fill(longModel);
  for (const width of [320, 375, 414, 768]) {
    await iframe.evaluate((el, w) => {
      el.style.width = w + "px";
    }, width);
    assert.equal(
      await frame.locator("html").evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
      true,
      "Client editor overflows at " + width,
    );
  }
  await frame.getByRole("tab", { name: "Shared (global)", exact: true }).press("Enter");
  await frame.getByRole("radio").first().waitFor({ timeout: 5000 });
  const longOption = frame.getByRole("radio", { name: new RegExp(longModel) });
  await longOption.waitFor();
  await frame.getByRole("radio").first().focus();
  await frame.getByRole("radio").first().press("ArrowDown");
  assert.equal(await longOption.isChecked(), true);
  await checkMergeLayout(iframe, frame);
  await cancel.click();
  await open();
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  assert.equal(await frame.getByRole("tab", { name: "Denylist" }).getAttribute("aria-selected"), "true");
  assert.equal(await frame.getByRole("textbox", { name: /exact model ID/i }).inputValue(), "");
  await frame.getByRole("tab", { name: "Shared (global)", exact: true }).click();
  await frame.getByRole("radio", { name: /Claude.*swe-2-1-max/ }).check();
  await frame.getByText(/Codex will change from All models pass through to Fixed model/).waitFor();
  await frame.getByRole("button", { name: "Use global policy" }).click();
  await frame.getByRole("tab", { name: "Shared (global)" }).and(frame.locator(":focus")).waitFor();
  const policyLinks = frame.getByRole("button", { name: /Shared policy · Fixed model/ });
  assert.equal(await policyLinks.count(), 2);
  const commonEditor = frame.getByRole("button", { name: /Shared policy.*Claude API.*Codex API/ });
  await commonEditor.click();
  assert.equal(await commonEditor.getAttribute("aria-expanded"), "false");
  await policyLinks.last().click();
  assert.equal(await commonEditor.getAttribute("aria-expanded"), "true");
  await save.click();
  await save.waitFor({ state: "hidden" });
  assert.equal(providerWrites.length, 1);
  assert.equal(providerWrites[0].upstreamModel, "swe-2-1-max");
  assert.equal(shareWrites.length, start);

  await open();
  await frame.getByRole("tab", { name: "Per interface" }).click();
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  await frame.getByRole("tab", { name: "Pass through", exact: true }).click();
  await frame.getByRole("tab", { name: "Allowlist", exact: true }).press("Enter");
  await frame.getByRole("tab", { name: "Allowlist", exact: true, selected: true }).waitFor();
  await search.fill("never-send-search");
  await frame.getByRole("textbox", { name: /exact model ID/i }).fill("Case-Sensitive-ID");
  await codexOpen.focus();
  await codexOpen.press("Space");
  await summary.getByText("WorkBuddy", { exact: true }).waitFor({ state: "detached" });
  assert.match(await summary.innerText(), /Claude Code/);
  const claudeOpen = frame.getByRole("switch", { name: "Claude API · Open on this Share" });
  await frame.locator('button[role="switch"][aria-checked="false"]').waitFor();
  assert.equal(await claudeOpen.isDisabled(), true);
  // Reject just the Share stage once. The successful Provider revision must not be retried.
  await page.route(
    "**/v1/shares/filter-share/settings",
    async (route) =>
      route.request().method() === "PATCH"
        ? route.fulfill({ status: 409, json: { message: "Share revision changed" } })
        : route.fallback(),
    { times: 1 },
  );
  await save.click();
  await page.getByText("Share revision changed", { exact: true }).waitFor();
  await page.getByText("Saved the model policy for supply.", { exact: true }).waitFor();
  const saved = providerWrites.at(-1);
  assert.equal(saved.modelPolicyScope, "per_app");
  assert.deepEqual(saved.surfaces.find((s) => s.app === "codex").requestFilter, {
    mode: "allowlist",
    models: ["Case-Sensitive-ID"],
  });
  assert.ok(saved.surfaces.every((s) => s.enabled));
  assert.equal(saved.surfaces.find((s) => s.app === "claude").upstreamModel, "swe-2-1-max");
  await save.click();
  await save.waitFor({ state: "hidden" });
  assert.equal(providerWrites.length, 2);
  assert.doesNotMatch(JSON.stringify(providerWrites), /never-send-search/);
  assert.deepEqual(shareWrites.at(-1).patch, { support: { claude: true, codex: false, gemini: false } });

  // A Share bound to one interface still exposes the full Bundle policy and impact.
  await open({
    bindings: { codex: "codex" },
    appProviders: { codex: overrides.appProviders.codex },
    configuredSupport: { codex: true },
    support: { codex: true },
  });
  await codexOpen.waitFor();
  assert.equal(await codexOpen.isDisabled(), true);
  await frame.getByText(/Other Provider interfaces/).click();
  assert.equal(await frame.getByRole("switch").count(), 1);
  await frame.getByRole("tab", { name: "Shared (global)" }).click();
  assert.equal(await frame.getByRole("radio").count(), 2);
  await frame.getByRole("button", { name: "Cancel", exact: true }).click();
  await iframe.evaluate((el) => {
    const url = new URL(el.src);
    url.searchParams.set("policyLocale", "zh");
    el.src = url.href;
  });
  await frame.getByRole("tab", { name: "全局共用", exact: true }).click();
  await frame.getByText("统一模型策略", { exact: true }).waitFor();
  await checkMergeLayout(iframe, frame);
  await cancel.click();

  // The last-open check spans groups even when the second Client editor cannot be loaded.
  await open({
    bindings: { codex: "codex", gemini: "gemini" },
    support: { codex: true, gemini: true },
    configuredSupport: { codex: true, gemini: true },
    appProviders: {
      codex: overrides.appProviders.codex,
      gemini: [
        {
          app: "gemini",
          id: "gemini",
          isCurrent: true,
          enabled: true,
          name: "Devin OAuth",
          bundleId: "other-bundle",
          geminiIngress: { profileId: "gemini", driverId: "gemini" },
        },
      ],
    },
  });
  await codexOpen.waitFor();
  await codexOpen.click();
  const gemini = page.getByRole("checkbox", { name: "Gemini API", exact: true });
  await page.getByRole("checkbox", { name: "Gemini API", disabled: true }).waitFor();
  assert.equal(await gemini.isDisabled(), true);
  await save.click();
  await save.waitFor({ state: "hidden" });
  assert.equal(providerWrites.length, 2);
  assert.deepEqual(shareWrites.at(-1).patch, { support: { claude: false, codex: false, gemini: true } });

  // Older hosts open the same Client document without requesting interface controls.
  await open();
  await codexOpen.waitFor();
  await page.locator('iframe[title="Provider model policy · supply"]').evaluate((iframe) => {
    const oldUrl = new URL(iframe.src);
    oldUrl.searchParams.delete("policyLayout");
    iframe.src = oldUrl.href;
  });
  const oldHostToggle = page.getByRole("checkbox", { name: "Codex API", exact: true });
  await oldHostToggle.waitFor();
  await frame.getByRole("tab", { name: "Per interface" }).waitFor();
  assert.equal(await frame.getByRole("switch").count(), 0);
  assert.equal(await frame.locator("html").evaluate((el, key) => el.ownerDocument.defaultView.localStorage.getItem(key), preferenceKey), preference);
  await page.locator("label").filter({ has: oldHostToggle }).click();
  assert.equal(await oldHostToggle.isChecked(), false);
  await cancel.click();

  // Read-only Share viewers can distinguish a published empty denylist from missing policy data.
  await open({
    canManage: false,
    appProviders: {
      claude: [
        {
          ...overrides.appProviders.claude[0],
          modelPolicyScope: "global",
          modelPolicy: { mode: "passthrough", requestFilter: { mode: "denylist", models: [] } },
        },
      ],
      codex: [{ ...overrides.appProviders.codex[0], modelPolicyScope: undefined, modelPolicy: undefined }],
    },
  });
  await page.getByText("Shared (global) · All models pass through", { exact: true }).waitFor();
  await page.getByText("Policy unreported", { exact: true }).waitFor();
  assert.match(await summary.innerText(), /WorkBuddy/);
  await summary.click();
  await agents.getByText("OpenAI API", { exact: true }).waitFor();
  const viewport = page.viewportSize();
  for (const width of [320, 375, 768]) {
    await page.setViewportSize({ width, height: 740 });
    assert.ok(await agents.evaluate((el) => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().width <= window.innerWidth), "Agent evidence overflow at " + width);
  }
  await page.setViewportSize(viewport);
  console.log("PASS Client supplier list, collapsed editor, Share edit/read-only Agent details and mobile widths");
  await page.getByText("Last published by the Client", { exact: true }).waitFor();
  assert.equal(await page.locator('iframe[title^="Provider model policy"]').count(), 0);
  await page.getByRole("button", { name: "Close", exact: true }).last().click();
  await agents.waitFor({state: "hidden"});
  await open({
    canManage: false,
    bindings: { codex: "codex" },
    support: { codex: true },
    configuredSupport: { codex: true },
    appProviders: {
      codex: [
        overrides.appProviders.codex[0],
        { id: "other", name: "Decoy", app: "codex", isCurrent: true, providerType: "opencode_zen" },
      ].reverse(),
    },
  });
  await summary.getByText("WorkBuddy", { exact: true }).waitFor();
  assert.doesNotMatch(await summary.innerText(), /Claude Code/);
  await page.getByRole("button", { name: "Close", exact: true }).last().click();
  // The real Client answers what a pending edit does to paying buyers. Nothing is written before the seller agrees.
  sold = true;
  const viewportBeforeSale = page.viewportSize();
  const notice = page.getByRole("alertdialog");
  const keepEditing = notice.getByRole("button", { name: "Keep editing", exact: true });
  const written = () => [providerWrites.length, shareWrites.length];
  const beforeSale = written();
  await open();
  await codexOpen.waitFor();
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  await frame.getByRole("tab", { name: "Shared (global)", exact: true }).click();
  await frame.getByRole("radio", { name: /Claude.*swe-2-1-max/ }).check();
  await frame.getByRole("button", { name: "Use global policy" }).click();
  await save.click();
  await notice.getByText("1 paying buyer is using this service", { exact: true }).waitFor();
  assert.match(await notice.innerText(), /Codex fixed model · Buyer’s choice → swe-2-1-max/);
  assert.match(await notice.innerText(), /30 minutes in 7 days/);
  for (const width of [320, 390, 1360]) {
    await page.setViewportSize({ width, height: 844 });
    assert.ok(await notice.evaluate((el) => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth + 1),
      "Buyer notice overflow at " + width);
  }
  await page.setViewportSize(viewportBeforeSale);
  await keepEditing.click();
  await notice.waitFor({ state: "hidden" });
  await codexOpen.click();
  await save.click();
  await notice.getByText(/Turning off the Codex API/).waitFor();
  assert.doesNotMatch(await notice.innerText(), /fixed model|Metered/);
  await keepEditing.click();
  await notice.waitFor({ state: "hidden" });
  assert.deepEqual(written(), beforeSale);
  await cancel.click();
  sold = false;
  await open();
  await codexOpen.click();
  await save.click();
  await save.waitFor({ state: "hidden" });
  assert.deepEqual(written(), [beforeSale[0], beforeSale[1] + 1]);
  console.log("PASS the real Client warns about paying buyers before either application saves");
  await style.evaluate((el) => el.remove());
  console.log(
    "PASS real Client/Router policy scrolling, bilingual merge layout, scope changes, partial save retry and legacy host controls",
  );
}
