import assert from "node:assert/strict";
import test from "node:test";
import { diffOf, sellerImpactText } from "./settings-diff";
import type { Editable } from "./settings-draft";

const stored: Editable = {
  suppliers: { codex_oauth: 100000, openrouter: 200000 },
  apiRules: { codex_oauth: ["responses"], openrouter: ["chat"] },
  products: [{ model: "m", priceKey: "m", enabled: true, sources: { codex_oauth: null } }],
};

test("the seller warning counts Shares and shows only a shared price change", () => {
  const zh = (v: string) => v;
  const en = (_: string, v: string) => v;
  const none = { sellers: 0, shares: 0 };
  const lower = { sellers: 2, shares: 3, fromPpm: 500000, toPpm: 100000, feeBps: 1000 };
  assert.equal(sellerImpactText(zh, { lower, stopped: none }),
    "2 位卖家的 3 个 Share 到手变少（4.5 折 → 0.9 折）。10 分钟后通知他们。");
  assert.equal(sellerImpactText(en, { lower, stopped: none }),
    "3 Shares from 2 sellers will earn less (45% of list → 9% of list). Sellers will be notified in 10 minutes.");
  const stopped = { sellers: 1, shares: 1 };
  assert.equal(sellerImpactText(zh, { lower: none, stopped }),
    "1 位卖家的 1 个 Share 将不再接停售模型的订单。10 分钟后通知他们。");
  assert.match(sellerImpactText(en, { lower, stopped })!, /1 Share from 1 seller.*discontinued models/);
  assert.doesNotMatch(sellerImpactText(zh, { lower: stopped, stopped })!, /→|。 /);
  assert.equal(sellerImpactText(zh, { lower: none, stopped: none }), undefined);
  assert.equal(sellerImpactText(en), undefined);
});

test("saving unchanged settings lists nothing", () => {
  assert.deepEqual(diffOf(stored, structuredClone(stored)), []);
});

test("an API-only edit is listed", () => {
  const next = structuredClone(stored);
  next.apiRules.codex_oauth = ["messages"];
  assert.deepEqual(diffOf(stored, next), [
    {
      kind: "supplier",
      id: "codex_oauth",
      edits: [
        { what: "api", supplier: undefined, api: "messages", on: true },
        { what: "api", supplier: undefined, api: "responses", on: false },
      ],
    },
  ]);
});

test("a model edit names every value with what it was", () => {
  const next = structuredClone(stored);
  next.products[0] = {
    model: "m",
    priceKey: "n",
    enabled: false,
    sources: { codex_oauth: 50000, openrouter: null },
    apiRules: { openrouter: ["chat"] },
  };
  assert.deepEqual(diffOf(stored, next)[0].edits, [
    { what: "status", from: true, to: false },
    { what: "priceKey", from: "m", to: "n" },
    { what: "discount", supplier: "codex_oauth", from: null, to: 50000 },
    { what: "discount", supplier: "openrouter", from: undefined, to: null },
    { what: "rules", supplier: "openrouter", own: true },
  ]);
});

test("a removed supplier and a new model are one line each", () => {
  const next = structuredClone(stored);
  delete next.suppliers.openrouter;
  delete next.apiRules.openrouter;
  next.products.push({ model: "new", priceKey: "new", enabled: true, sources: { codex_oauth: null } });
  assert.deepEqual(
    diffOf(stored, next).map((c) => [c.id, c.edits.map((e) => e.what)]),
    [
      ["openrouter", ["discount"]],
      ["new", ["status", "discount"]],
    ],
  );
});

test("rental settings link to the separate paid API switch", async () => {
  const { messages } = await import("@/lib/i18n-all");
  const { readFileSync } = await import("node:fs");
  const card = readFileSync(new URL("../../settings/official-topup-settings.tsx", import.meta.url), "utf8");
  assert.match(card, /href="\/token-market\/\?view=manage&tab=settings"/);
  assert.equal(messages["zh-CN"]["settings.wallet.marketRentals"], "新的 Share 和 Client 租用");
  assert.equal(messages.en["market.token.stopRequests"], "All paid API requests from buyers will be refused at once.");
  assert.equal(messages["zh-CN"]["market.rentalsPausedSeller"], "站长暂停了新租用，恢复前不会有新买家。已有买家照常续订。");
});

test("the settings hint covers both the market email and the reserved subdomain", async () => {
  const { messages } = await import("@/lib/i18n-all");
  assert.equal(messages["zh-CN"]["market.token.emailTaken"], "市场要用的邮箱或子域名 token 已被占用，腾出来才能接单");
  assert.equal(messages.en["market.token.emailTaken"], "The email or the subdomain “token” that the market needs is in use. Free it up to take orders.");
});
