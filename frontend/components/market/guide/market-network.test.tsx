import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { Catalog as DailyCatalog } from "../daily/model";
import { isEmptyShop } from "../daily/shop-summary";
import type { Model, Words } from "../token/common";
import type { MarketGuideResponse } from "./compare";
import { emptyGuide, emptyTokenMarket, networkPanel } from "./market-network";
import type { NetworkSite } from "./use-market-guide";

const zh: Words = (cn) => cn;
const en: Words = (_, english) => english;
const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const token = { models: 2, lowestPpm: 100_000 };
const share = { offers: 3, from30: 2520 };
const client = { available: 5, fromCents: 0 };
const site = (name: string, stock: Partial<NetworkSite>): NetworkSite => ({
  name, origin: `https://${name}.example.org`, token: null, share: null, client: null, ...stock,
});
const links = (html: string) => Array.from(html.matchAll(/href="([^"]+)"/g), (m) => m[1]);

test("daily and Client requests depend on the unfiltered catalog", () => {
  const data: DailyCatalog = { items: [], policy: {} as DailyCatalog["policy"] };
  assert.ok(isEmptyShop({ data }));
  assert.ok(!isEmptyShop({ data, error: "offline" }));
  assert.ok(!isEmptyShop({}));
  assert.ok(!isEmptyShop({ data: { ...data, items: [{} as DailyCatalog["items"][number]] } }));
  assert.match(source("../daily/shop.tsx"), /if \(empty\) return \(\s*<EmptyShop/);
  assert.match(source("../daily/empty-shop.tsx"), /Available now[\s\S]*<MarketNetwork market="share" \/>[\s\S]*Notify me when available/);
  const page = source("../../dashboard/client-market/online-market.tsx");
  assert.match(page, /setCatalog\(page.listings\)/);
  assert.match(page, /!mine && !viewError && catalog\?\.length === 0 && <MarketNetwork market="client" \/>/);
});

test("empty or site-paused Token catalogs qualify, loading, failed and filtered ones do not", () => {
  const data = { enabled: true, open: true, models: [{} as Model] };
  assert.ok(!emptyTokenMarket({}));
  assert.ok(!emptyTokenMarket({ data }));
  assert.ok(emptyTokenMarket({ data: { ...data, enabled: false } }));
  assert.ok(emptyTokenMarket({ data: { ...data, open: false } }));
  assert.ok(emptyTokenMarket({ data: { ...data, models: [] } }));
  assert.ok(!emptyTokenMarket({ data: { ...data, models: [] }, error: "offline" }));
  assert.match(source("../token/workspace.tsx"), /view === "catalog"[\s\S]*emptyTokenMarket\(catalog\) && <MarketNetwork market="token" \/>/);
});

test("the home cards need all three local markets to be known and empty", () => {
  const empty: MarketGuideResponse = {
    token: { ...token, open: true, models: 0 }, share: { ...share, open: true, offers: 0 },
    client: { ...client, available: 0, approval: false }, families: [],
  };
  assert.ok(emptyGuide(empty));
  assert.ok(emptyGuide({ ...empty, token: { ...token, open: false }, share: { ...share, open: false } }));
  assert.ok(!emptyGuide());
  for (const key of ["token", "share", "client"]) assert.ok(!emptyGuide({ ...empty, [key]: null }));
  assert.ok(!emptyGuide({ ...empty, token: { ...token, open: true } }));
  assert.ok(!emptyGuide({ ...empty, share: { ...share, open: true } }));
  assert.ok(!emptyGuide({ ...empty, client: { ...client, approval: false } }));
  assert.ok(!emptyGuide({ ...empty, share: { open: true, offers: 0, from30: null, items: [
    { shareId: "s", offerId: "o", dailyUsd: 15, monthlyCents: 1260, whole: false, more: false, trial: false },
  ] } }));
  assert.match(source("./market-guide.tsx"), /settled && !failed && emptyGuide\(guide\) && <MarketNetwork \/>/);
});

test("no markup for missing, empty or irrelevant data", () => {
  for (const sites of [undefined, [], [site("empty", {})], [site("client", { client })]]) {
    assert.equal(networkPanel(sites, "token", zh), null);
  }
  assert.equal(networkPanel([site("empty", {})], undefined, en), null);
});

test("each market links the whole row to the corresponding site and reuses its localized prices", () => {
  const sites = [site("sgp", { token, share, client }), site("empty", {})];
  for (const [market, cn, english] of [
    ["token", "2 个模型可用 · 1 折起", "2 models available · up to 90% off"],
    ["share", "3 个可买 · 每天 $30 额度，30 天 $25.20 起", "3 available · $30 a day, 30 days from $25.20"],
    ["client", "5 台可租 · 免费", "5 machines rentable · Free"],
  ] as const) {
    for (const w of [zh, en]) {
      const html = renderToStaticMarkup(networkPanel(sites, market, w));
      assert.deepEqual(links(html), [`https://sgp.example.org/${market}-market/`]);
      assert.match(html, /target="_blank" rel="noopener"/);
      assert.ok(html.includes(w("其他站现在有货", "In stock on other sites")));
      assert.ok(html.includes(w("每个站的账号、余额和密钥是分开的", "Accounts, balances and API keys are separate")));
      assert.ok(html.includes(w(cn, english)));
      assert.match(html, /<a [^>]*>.*sgp.*(去看看|Take a look).*<\/a>/);
    }
  }
});

test("stock without a price shows only the count", () => {
  const sites = [site("sgp", { token: { models: 2, lowestPpm: null }, share: { offers: 3, from30: null }, client: { available: 5, fromCents: null } })];
  for (const [market, cn] of [["token", "2 个模型可用"], ["share", "3 个可买"], ["client", "5 台可租"]] as const) {
    const html = renderToStaticMarkup(networkPanel(sites, market, zh));
    assert.ok(html.includes(cn) && !html.includes(`${cn} ·`));
  }
});

test("rank three sites by the selected market, or each site's largest stock at home", () => {
  const sites = [
    site("a", { token, share, client }),
    site("b", { token: { ...token, models: 4 } }),
    site("c", { token: { ...token, models: 1 }, share }),
    site("d", { token: { ...token, models: 3 }, client: { available: 8, fromCents: 200 } }),
  ];
  const home = renderToStaticMarkup(networkPanel(sites, undefined, zh));
  assert.deepEqual(links(home), ["d", "a", "b"].map((name, i) => `https://${name}.example.org/${i === 2 ? "token" : "client"}-market/`));
  assert.ok(home.includes("8 台可租 · $2.00/月起"));
  const models = renderToStaticMarkup(networkPanel(sites, "token", en));
  assert.deepEqual(links(models), ["b", "d", "a"].map((name) => `https://${name}.example.org/token-market/`));
  const daily = renderToStaticMarkup(networkPanel(sites.slice(0, 3), undefined, en));
  assert.ok(links(daily).includes("https://c.example.org/share-market/"));
});
