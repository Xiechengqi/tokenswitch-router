import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { basename, join, resolve } from "node:path";

// Called by share-settings-browser-test with a built Client web-dist as its argument.
// Only the HTTP services are fixtures. Both applications, including the ticket handshake,
// model editor, host checkboxes and outer save button, run in separate browser origins.
export async function testShareInterfaces(page, distDir, shareWrites) {
  const dist = resolve(distDir);
  const cssDir = fileURLToPath(new URL("../out/_next/static/chunks/", import.meta.url));
  const styles = (await readdir(cssDir)).filter((name) => name.endsWith(".css"));
  assert.ok(styles.length, "Build the Router frontend before running the paired browser check");
  const css = await Promise.all(styles.map((name) => readFile(join(cssDir, name), "utf8")));
  const style = await page.addStyleTag({ content: css.join("\n") });
  const clientOrigin = "http://localhost:" + new URL(page.url()).port;
  const appNames = ["claude", "codex"];
  const providerWrites = [];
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
  await page.route(clientOrigin + "/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/policy-frame") return route.fulfill({ path: join(dist, "index.html") });
    if (path.startsWith("/assets/")) return route.fulfill({ path: join(dist, "assets", basename(path)) });
    if (path === "/web-api/auth/router-exchange")
      return route.fulfill({ json: { token: "test-session", expiresAt: "2099-01-01T00:00:00Z" } });
    if (path === "/web-api/context") return route.fulfill({ json: { mode: "local-admin" } });
    if (path.endsWith("/get_provider_bundle")) return route.fulfill({ json: bundle });
    if (path.endsWith("/get_provider_bundle_delete_preview"))
      return route.fulfill({ json: { bundleId: bundle.id, shareIds: ["filter-share"] } });
    if (path.endsWith("/auth_list_accounts"))
      return route.fulfill({ json: [{ id: "test-account", provider: "devin_oauth", authIdentityGeneration: 1 }] });
    if (path.endsWith("/fetch_devin_account_models"))
      return route.fulfill({
        json: { ...route.request().postDataJSON(), models: [], stale: false, fetchedAtMs: 1 },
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
  });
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
  const save = page.getByRole("button", { name: "Save", exact: true });
  const cancel = page.getByRole("button", { name: "Cancel", exact: true });
  const codexOpen = frame.getByRole("switch", { name: "Codex API · Open on this Share" });
  const start = shareWrites.length;
  await open();
  await codexOpen.waitFor();
  assert.equal(await page.getByRole("checkbox", { name: "Codex API", exact: true }).count(), 0);
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  assert.equal(await codexOpen.isChecked(), true);
  await frame.getByRole("tab", { name: "Allowlist", exact: true }).click();
  await frame.getByRole("combobox", { name: /exact model ID/i }).fill("unsaved");
  for (const width of [320, 375, 414, 768]) {
    const iframe = page.locator('iframe[title="Provider model policy · supply"]');
    await iframe.evaluate((el, w) => {
      el.style.width = w + "px";
    }, width);
    assert.equal(
      await frame.locator("html").evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
      true,
      "Client editor overflows at " + width,
    );
  }
  await cancel.click();
  await open();
  await frame.getByRole("button", { name: "Codex API", exact: true }).click();
  assert.equal(await frame.getByRole("tab", { name: "Denylist" }).getAttribute("aria-selected"), "true");
  assert.equal(await frame.getByRole("combobox", { name: /exact model ID/i }).inputValue(), "");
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
  await frame.getByRole("tab", { name: "Allowlist", exact: true }).click();
  await frame.getByRole("combobox", { name: /exact model ID/i }).fill("Case-Sensitive-ID");
  await codexOpen.focus();
  await codexOpen.press("Space");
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
  await page.getByText("Last published by the Client", { exact: true }).waitFor();
  assert.equal(await page.locator('iframe[title^="Provider model policy"]').count(), 0);
  await page.getByRole("button", { name: "Close", exact: true }).last().click();
  await style.evaluate((el) => el.remove());
  console.log(
    "PASS real Client/Router interface rows, merge and split, partial save retry, partial bindings and legacy host controls",
  );
}
