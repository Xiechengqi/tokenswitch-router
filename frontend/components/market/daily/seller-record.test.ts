import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import React, { createElement, type ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { interpolate, messages } from "@/lib/i18n-all";
import { SellerHistory } from "./seller-record";

const record = { sellingDays: 10, deliveredDays: 8, renewals: null, claims: { pending: false } };
const profile = { id: "mp_maple", displayName: "枫".repeat(32), official: false };

function history(props: ComponentProps<typeof SellerHistory>) {
  return renderToStaticMarkup(createElement(LocaleProvider, { children: createElement(SellerHistory, props) }));
}

test("the seller name opens its public profile in a new tab, with a formal rank only", () => {
  const ranked = history({ record, profile: { ...profile, rankPosition: 3 } });
  assert.match(ranked, /Seller record[\s\S]*Seller<a [\s\S]*Supplier rank #3/);
  assert.match(ranked, /href="\/providers\/\?provider=mp_maple"/);
  assert.match(ranked, /target="_blank" rel="noopener"/);
  assert.match(ranked, /focus-visible:ring-inset/);
  assert.match(ranked, /class="sr-only">Opens in a new tab/);
  assert.ok(ranked.includes(`title="${profile.displayName}"`));
  const collecting = history({ record, profile });
  assert.ok(collecting.includes(`>${profile.displayName}</span>`));
  assert.doesNotMatch(collecting.replace(/<[^>]*>/g, ""), /rank|score|unlisted|collecting|· $/i);
  const official = history({ record, profile: { ...profile, official: true } });
  assert.ok(official.includes(messages.en["providers.officialName"]));
  assert.ok(!official.includes(profile.displayName));
});

test("no standalone profile, no placeholder and no change to compact records", () => {
  assert.equal(history({ profile }), "");
  const unnamed = history({ record });
  assert.match(unnamed, /Seller record/);
  assert.doesNotMatch(unnamed, /<a |\/providers\/|rank|Opens in a new tab/i);
  assert.equal(history({ record, compact: true, profile }), history({ record, compact: true }));
});

for (const locale of ["zh-CN", "en"] as const) {
  test(`seller records omit a sole rank and keep legacy positions in ${locale}`, ctx => {
    const useState = React.useState;
    ctx.mock.method(React, "useState", (initial: unknown) => useState(initial === "en" ? locale : initial));
    const ranked = { ...profile, rankPosition: 1 };
    const withTotal = (rankedCount?: number) => history({ record, profile: { ...ranked, rankedCount } });
    assert.equal(withTotal(1), history({ record, profile }));
    assert.ok(withTotal(2).includes(locale === "zh-CN" ? "· 供应商第 1 名，共 2 家<" : "· Supplier rank #1 of 2<"));
    assert.ok(withTotal().includes(locale === "zh-CN" ? "· 供应商第 1 名<" : "· Supplier rank #1<"));
  });
}

test("Share uses the supplier page's official name and describes the generated name in both languages", () => {
  const zh = messages["zh-CN"];
  assert.equal(zh["providers.officialName"], "官方供应商");
  assert.equal(interpolate(zh["shareMarket.record.rank"], { rank: 3 }), "供应商第 3 名");
  assert.equal(zh["shareMarket.record.newTab"], "在新标签页打开");
  assert.equal(zh["shareMarket.switch.sameSeller"], "还是现在这个卖家");
  assert.match(zh["providerStanding.name.hint"], /供应商页.*Share 商品/);
  assert.match(messages.en["providerStanding.name.hint"], /suppliers page.*Share listings/);
  assert.match(zh["providerStanding.name.generated"], /付款前.*系统起的/);
  assert.match(messages.en["providerStanding.name.generated"], /before they pay.*generated/);
});
