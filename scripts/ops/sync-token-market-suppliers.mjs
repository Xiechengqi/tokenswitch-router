// Release-time import only. Both the Router and the web app consume the
// checked-in output. A Client checkout is never needed to build the Router.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const client = process.env.TOKENSWITCH_CLIENT_ROOT;
if (!client) throw new Error("Set TOKENSWITCH_CLIENT_ROOT to a tokenswitch-client checkout");
const read = (path) => JSON.parse(readFileSync(resolve(client, path), "utf8"));
const registry = read("assets/contract/provider-registry.json");
const profiles = new Map(registry.profiles.map((p) => [p.profileId, p]));
const locales = ["zh", "en"].map((locale) => read(`web-src/src/i18n/server-locales/${locale}.json`));
const presentation = JSON.parse(readFileSync(new URL("../../assets/provider-presentation.json", import.meta.url)));
const output = new URL("../../frontend/lib/generated/token-market-suppliers.json", import.meta.url);

// Keep existing price, order and Key IDs. Several unrelated families share
// a compatibilityProviderType, so that field cannot identify a supplier.
const aliases = new Map([
  ["family.openai_oauth", "codex_oauth"],
  ["family.openai_api_key", "codex"],
  ["family.anthropic_api_key", "claude"],
  ["family.gemini_api_key", "gemini"],
  ["family.custom_http", "router_verified"],
]);
const suppliers = Object.create(null);
const capabilities = [];
const drivers = new Map(registry.drivers.map((d) => [d.driverId, d]));
const execution = read("assets/contract/token-market-capabilities.json");
const apps = { messages: "claude", responses: "codex", chat: "codex", gemini: "gemini" };
for (const [id, rule] of Object.entries(execution)) {
  const driver = drivers.get(id);
  assert.equal(driver?.driverContractRevision, rule.revision, id);
  assert.equal(driver.upstreamProtocol, rule.protocol, id);
  assert.equal(driver.operations.forward, "supported", id);
  assert(
    Object.keys(rule.routes).every((api) => Object.hasOwn(apps, api)),
    id,
  );
  assert(
    (rule.legacyApis ?? []).every((api) => Object.hasOwn(rule.routes, api)),
    id,
  );
  assert(
    Object.keys(rule.customProviders ?? {}).every((scheme) => driver.acceptedAuthSchemes.includes(scheme)),
    id,
  );
}
for (const { familyId, label, surfaces } of registry.families) {
  // Same visibility rule as the Client FamilyPicker (filterFamilies).
  assert(surfaces.length && surfaces.every((s) => profiles.has(s.profileId)), familyId);
  if (
    !surfaces.every(({ profileId }) => {
      const profile = profiles.get(profileId);
      return profile.visibility === "visible" && profile.creationPolicy === "create_allowed";
    })
  )
    continue;
  assert(Object.hasOwn(presentation.families, familyId), `Export Client provider presentation first: ${familyId}`);
  const id = aliases.get(familyId) ?? familyId.replace(/^family\./, "");
  assert(/^[a-z][a-z0-9_]{0,99}$/.test(id) && !Object.hasOwn(suppliers, id) && !(id in {}), id);
  const [zh, en] = locales.map(({ providerBundle, providerEdit }) => {
    if (familyId === "family.custom_http") return providerBundle.familyCustom;
    if (familyId === "family.bailian_coding_plan_cn") return providerEdit.bailianCn;
    if (familyId === "family.bailian_coding_plan_global") return providerEdit.bailianGlobal;
    return label;
  });
  assert(zh && en, familyId);
  for (const { profileId } of surfaces) {
    const p = profiles.get(profileId);
    const driver = p.driverBinding.driverId;
    const custom = id === "router_verified";
    const policy = registry.customPolicies.find((item) => item.customPolicyId === p.driverBinding.customPolicyId);
    const candidates = custom ? policy.allowedDriverIds.filter((d) => execution[d]?.customApp === p.app) : [driver];
    assert(candidates.length, profileId);
    for (const actual of candidates) {
      const rule = execution[actual];
      assert(rule, "Review Token Market execution before publishing " + actual);
      const apis = Object.keys(rule.routes).filter((api) => apps[api] === p.app);
      assert(apis.length, profileId);
      const policies = p.allowedModelPolicies?.length ? p.allowedModelPolicies : [p.modelPolicy];
      const provider = custom ? p.app : p.compatibilityProviderType;
      const variants = custom ? [provider, ...Object.values(rule.customProviders ?? {})] : [provider];
      for (const variant of new Set(variants))
        capabilities.push({
          supplier: id,
          profile: profileId,
          driver: actual,
          protocol: rule.protocol,
          revision: rule.revision,
          ...(rule.blocked && { blocked: rule.blocked }),
          ...(rule.metering && { metering: rule.metering }),
          legacyApis: variant === provider ? apis.filter((api) => rule.legacyApis?.includes(api)) : [],
          provider: variant,
          apis,
          policies,
        });
    }
  }
  suppliers[id] = { familyId, en, ...(zh !== en && { zh }) };
}
assert.equal(new Set(capabilities.map((row) => row.supplier)).size, Object.keys(suppliers).length);
const rulesUrl = new URL("../../frontend/lib/generated/token-market-capabilities.json", import.meta.url);
const matrix = JSON.stringify(capabilities, null, 2) + "\n";
if (process.argv.includes("--check")) assert.equal(readFileSync(rulesUrl, "utf8"), matrix);
else writeFileSync(rulesUrl, matrix);
const content = JSON.stringify(suppliers, null, 2) + "\n";
if (process.argv.includes("--check")) {
  assert.equal(readFileSync(output, "utf8"), content, "Refresh the Token Market supplier catalog");
} else {
  writeFileSync(output, content);
}
console.log(`Token Market: ${Object.keys(suppliers).length} selectable Client provider families`);
