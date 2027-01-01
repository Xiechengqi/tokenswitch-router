import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { DepartedBuyers, DepartureSummary } from "./buyers";
import { DAY, type DepartedBuyer, type Offer, type Words } from "./model";

const zh: Words = a => a;
const en: Words = (_, b) => b;
const text = (html: string) => html.replace(/<[^>]*>/g, "");
const row = (i: number): DepartedBuyer => ({
  id: `sub-${i}`, buyerEmail: `buyer-${i}@example.test`, whole: false, dailyUsd: 30,
  startedMs: DAY, endedMs: 5 * DAY, reason: "cancelled", earnedUnits: "8640000", refundedUnits: "4320000", settling: false,
});
const render = (rows?: DepartedBuyer[], buyer?: string, w = zh, total?: number) =>
  renderToStaticMarkup(createElement(DepartedBuyers, { rows, buyer, w, day: () => "Jan 5", total }));

test("departures add no markup to legacy or empty listings, then show three rows until expanded", () => {
  assert.equal(render(), "");
  assert.equal(render([]), "");
  for (const size of [1, 3, 4]) {
    const html = render(Array.from({ length: size }, (_, i) => row(i)));
    assert.match(html, /border-t border-slate-200/);
    assert.match(html, /max-lg:grid-cols-2/);
    assert.equal((html.match(/@example.test<\/span>/g) ?? []).length, Math.min(size, 3));
    assert.equal(html.includes("全部 4 位"), size > 3);
    assert.ok(text(html).includes("最近离开的买家" + size));
    assert.ok(!html.includes("buyer-3@"));
  }
  const rows = Array.from({ length: 50 }, (_, i) => row(i));
  const compact = render(rows, undefined, en, 55);
  assert.match(compact, /Show all 50/);
  assert.match(compact, /Only the 50 most recent/);
  const linked = render(rows, "sub-49", en, 55);
  assert.ok(text(linked).includes("Buyers who left55"));
  assert.equal((linked.match(/aria-current="true"/g) ?? []).length, 1);
  assert.match(linked, /aria-current="true"[^>]*ring-inset[^>]*ring-sky-200[^>]*><td[^>]*>.*buyer-49@/);
  assert.doesNotMatch(linked, /Show all/);
  assert.match(render(rows, "other"), /全部 50 位/);
});

test("unsettled income hides zero, retains positive income and never reveals a whole rental's nominal size", () => {
  const empty = { ...row(0), settling: true, earnedUnits: "0", whole: true, dailyUsd: null };
  const cn = text(render([empty]));
  assert.match(cn, /整租.*用了4 天.*离开Jan 5.*到手结算中.*退给买家\$0.50.*买家关了续订/);
  assert.doesNotMatch(cn, /\$0\.00|\$0\/天/);
  const pending = text(render([{ ...row(1), settling: true }], undefined, en));
  assert.match(pending, /Earned\$1.00still settling/);
  const final = text(render([{ ...empty, settling: false }], undefined, en));
  assert.match(final, /Earned\$0\.00/);
  assert.doesNotMatch(final, /still settling/);
});

test("the thirty-day summary links up to three listings, including a retired one, to their latest buyer", () => {
  const summary = (n: number, w: Words) => {
    const offers = Array.from({ length: n }, (_, i) => ({
      id: String(i), shareId: `share-${i}`, shareName: `name-${i}`, status: i ? "active" : "closed",
      departed30d: i + 1, departedIds: [`new-${i}`, `old-${i}`],
    } as Offer));
    offers.push({ departed30d: 0, departedIds: ["outside"] } as Offer, {} as Offer);
    return renderToStaticMarkup(createElement(DepartureSummary, { offers, w }));
  };
  assert.equal(summary(0, zh), "");
  assert.equal(text(summary(1, zh)), "近 30 天离开 1 位买家：name-0 1 位");
  assert.match(text(summary(1, en)), /1 buyer left in the last 30 days/);
  const four = summary(4, zh);
  assert.equal(text(four), "近 30 天离开 10 位买家：name-0 1 位、name-1 2 位、name-2 3 位等 4 个");
  assert.equal((four.match(/<a /g) ?? []).length, 3);
  assert.match(four, /focus-visible:ring-inset/);
  assert.ok(four.includes('href="/share-market/?view=selling&amp;focus=share-0&amp;buyer=new-0"'));
  assert.doesNotMatch(four, /old-|outside|name-3/);
  assert.match(text(summary(4, en)), /10 buyers left.*and 1 more/);
});
