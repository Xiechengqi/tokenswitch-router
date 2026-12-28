import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createElement } from "react";
import { providerCategory, providerCategoryIdentity, providerCategoryLabel, providerLogo } from "./provider-presentation";
import { shareProviderLogoEntries, ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { listingFamilyTabs, listingMatchesFamily } from "@/components/dashboard/share-market/buyer-catalog-utils";
import type { PublicProviderIdentity, ShareMarketListing, ShareView } from "./types";

const fixtures = JSON.parse(readFileSync(new URL("../../assets/provider-identity-fixtures.json", import.meta.url), "utf8"));
const identity: PublicProviderIdentity = fixtures.find((f: { name: string }) => f.name === "family.minimax_cn").appProviders.codex[0].providerIdentity;

test("all provider families use the same frozen assets and categories", () => {
  for (const fixture of fixtures) {
    const apps = fixture.appProviders as Record<string, { providerIdentity: PublicProviderIdentity }[]>;
    const id = Object.values(apps)[0][0].providerIdentity;
    assert.equal(providerCategory(id), fixture.expectedCategory);
    assert.ok(providerLogo(id), fixture.name);
    assert.equal(providerLogo(id)?.color, "#00A67E");
  }
  assert.equal(providerCategoryLabel("openai", "zh-CN"), "OpenAI");
  assert.equal(providerCategoryLabel("anthropic", "en"), "Anthropic");
  assert.equal(providerCategoryLabel("minimax", "zh-CN"), "MiniMax");
  assert.equal(providerCategoryLabel("opencode_zen", "zh-CN"), "OpenCode Zen");
  const opencode = fixtures.find((fixture: { name: string }) => fixture.name === "family.opencode_zen").appProviders.codex[0].providerIdentity;
  assert.equal(providerLogo(opencode)?.key, "opencode");
  assert.equal(providerLogo(opencode)?.content, "/provider-marks/opencode.svg");
});

test("one Bundle exposes one logo and one market category with multiple App APIs", () => {
  const share = { providerIdentity: identity, support: { claude: true, codex: true }, appType: "codex" } as ShareView;
  const listing = { providerIdentity: identity, providerFamily: "multi", providerFamilies: ["anthropic", "openai"], seats: [] } as unknown as ShareMarketListing;
  assert.equal(shareProviderLogoEntries(share).length, 1);
  assert.equal(shareProviderLogoEntries(share)[0].provider.providerIdentity?.icon, "minimax");
  assert.equal(listingMatchesFamily(listing, "minimax"), true);
  assert.equal(listingMatchesFamily(listing, "anthropic"), false);
  assert.equal(listingMatchesFamily(listing, "openai"), false);
  assert.deepEqual(listingFamilyTabs([listing]).map((tab) => tab.value), ["minimax"]);
});

test("Muse Code and Muse Web use distinct logos and one Muse market filter", () => {
  const [code, web] = ["family.muse_oauth", "family.muse_web"].map((familyId): PublicProviderIdentity => {
    const fixture = fixtures.find((item: { name: string }) => item.name === familyId);
    assert.ok(fixture, familyId);
    return fixture.appProviders.codex[0].providerIdentity;
  });
  const render = (id: PublicProviderIdentity) =>
    renderToStaticMarkup(createElement(ShareProviderLogo, { provider: { providerIdentity: id } }));
  assert.equal(providerLogo(code)?.key, "meta");
  assert.match(render(code), /<img[^>]+src="\/provider-marks\/meta\.svg"/);
  assert.equal(providerLogo(web)?.key, "muse");
  assert.match(render(web), /<img[^>]+src="\/provider-marks\/muse\.svg"/);
  const listings = [code, web].map((providerIdentity) => ({ providerIdentity }) as ShareMarketListing);
  assert.deepEqual(listingFamilyTabs(listings), [{ value: "muse", count: 2 }]);
  assert.equal(providerCategoryIdentity("muse", "zh-CN").icon, "muse");
});

test("saved logo/color override never changes category, unknown icon is neutral", () => {
  const override = { ...identity, icon: "OpenAI", iconColor: "#123456" };
  assert.equal(providerLogo(override)?.key, "openai");
  assert.equal(providerLogo(override)?.color, "#123456");
  assert.equal(providerCategory(override), "minimax");
  assert.equal(providerLogo({ ...identity, icon: "https://evil.example/icon.svg" }), null);
  assert.equal(providerLogo({ ...identity, icon: "__proto__" }), null);
  assert.equal(providerCategory({ ...identity, category: "__proto__" }), "unknown");
  assert.equal(providerCategory(undefined), "unknown");
});

test("rendering preserves inline colors, raster/color assets and safe fallbacks", () => {
  const render = (id: PublicProviderIdentity) => renderToStaticMarkup(createElement(ShareProviderLogo, { provider: { providerIdentity: id } }));
  assert.match(render({ ...identity, icon: "openai", iconColor: "#123456" }), /background-color:#123456;[^"]*mask-image:url\(&quot;\/provider-marks\/openai\.svg/);
  assert.match(render({ ...identity, icon: "codebuddy" }), /\/provider-marks\/codebuddy\.svg/);
  assert.match(render({ ...identity, icon: "cursor" }), /\/provider-marks\/cursor\.png/);
  assert.match(render({ ...identity, icon: "cursor" }), /style="width:16px;height:16px"/);
  assert.doesNotMatch(render({ ...identity, icon: "<svg onload=evil>" }), /onload=evil/);
  assert.equal(providerLogo({ ...identity, icon: "openai", iconColor: undefined })?.color, "#111827");
});

test("a provider tab shows its category's logo, and categories without one fall back to initials", () => {
  assert.equal(providerLogo(providerCategoryIdentity("anthropic", "en"))?.key, "claude");
  assert.equal(providerLogo(providerCategoryIdentity("openai", "zh-CN"))?.key, "openai");
  assert.equal(providerCategoryIdentity("zhipu", "zh-CN").displayName, "智谱");
  assert.equal(providerLogo(providerCategoryIdentity("unknown", "en")), null);
  const markup = renderToStaticMarkup(createElement(ShareProviderLogo, { provider: { providerIdentity: providerCategoryIdentity("unknown", "en") } }));
  assert.match(markup, /aria-label="Unknown provider"/);
  const filters = readFileSync(new URL("../components/dashboard/share-market/market-listing-filters.tsx", import.meta.url), "utf8");
  const categoryTab = filters.match(/<ShareProviderLogo\b([^<>]*)\/>\s*<span className="tabular-nums">\{[^}]+\}<\/span>/);
  assert.ok(categoryTab, "the category tab shows a logo followed by the listing count");
  assert.match(categoryTab[1], /\bproviderIdentity:\s*providerCategoryIdentity\(/);
  assert.match(categoryTab[1], /\bsize=\{16\}/);
  assert.doesNotMatch(filters, /<span\b[^>]*>\s*\{\s*providerCategoryLabel\(/);
});
