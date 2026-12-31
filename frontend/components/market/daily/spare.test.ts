import assert from "node:assert/strict";
import test from "node:test";
import { idleAccounts, idleFirst, idleText, median, moreIdle, spareText, startTerms, type Spare } from "./spare";
import type { Words } from "./model";

const zh: Words = (text) => text;
const en: Words = (_, text) => text;
const capacity = { dailyUsd: 654, windowDays: 7, usedMilli: 390, observedMs: 1 };
const spare = (over: Partial<Spare> = {}): Spare => ({
  capacityDailyUsd: 654, usedDailyUsd: 255, committedDailyUsd: 0, spareDailyUsd: 399, suggestDailyUsd: 315, days: 7, partial: false, ...over,
});
const line = (figures: Partial<Parameters<typeof spareText>[0]>, w = zh) =>
  spareText({ spare: spare(), capacity, total: 315, least: 15, ...figures }, w);

test("the most unused account comes first, unknown ones follow, unsellable ones are last", () => {
  const share = (shareId: string, usd?: number, blocked = false) => ({ shareId, blocked, spare: usd === undefined ? null : spare({ spareDailyUsd: usd }) });
  const list = [share("none"), share("rented", 900, true), share("little", 0), share("much", 390), share("also-none"), share("some", 120)];
  assert.deepEqual(idleFirst(list, (s) => s.blocked).map((s) => s.shareId), ["much", "some", "little", "none", "also-none", "rented"]);
  assert.equal(list[0].shareId, "none");
  assert.equal(idleText(spare({ spareDailyUsd: 1390 }), zh), " · 每天约闲 $1,390");
  assert.equal(idleText(null, zh), "");
  assert.equal(idleText(spare({ spareDailyUsd: 0 }), zh), "");
});

test("the form starts with the suggestion and the usual price, never with $300 for a small account", () => {
  const start = (found: Spare | null, min: number, peers: number[] = []) => {
    const { totalDailyUsd, rateMilli } = startTerms({ shareId: "a", spare: found }, { minDailyUsd: min }, peers);
    return [totalDailyUsd, rateMilli];
  };
  assert.deepEqual(start(spare(), 15, [40, 30, 90]), [315, 40]);
  assert.deepEqual(start(spare({ spareDailyUsd: 20, suggestDailyUsd: 0 }), 30), [30, 50]);
  assert.deepEqual(start(null, 15), [30, 50]);
  assert.deepEqual(start(null, 45), [45, 50]);
  assert.equal(median([]), undefined);
  assert.equal(median([30, 35]), 33);
});

test("says what the account serves, uses and leaves", () => {
  assert.deepEqual(line({}), {
    text: "这个账号每天大约能供 $654，近 7 天日均用掉 $255，还闲着约 $399。已按闲置的八成填好，可以改。",
    warning: undefined,
  });
  assert.doesNotMatch(line({ total: 200 }).text!, /八成/);
  assert.equal(line({ total: 450 }).warning, "比闲置的多 $51，用完时系统会自动给买家退款。");
  assert.match(line({ spare: spare({ partial: true }) }).text!, /部分用量没有价格，实际闲置可能更少。$/);
  assert.match(line({ spare: spare({ days: 4 }) }).text!, /近 4 天/);
  assert.equal(line({ total: 200 }, en).text, "This account can serve about $654 a day. You used $255 a day over the last 7 days and about $399 is unused.");
});

test("no figure is made up without a reading or enough days", () => {
  assert.deepEqual(line({ spare: null, capacity: null }), { text: "还没测出这个账号每天能供多少，先从少的开始，卖得好再加。" });
  assert.match(line({ spare: null }).text!, /大约能供 \$654，但用量记录还不到 3 天/);
  assert.equal(line({ spare: undefined }).warning, undefined);
});

test("warns when too little is left, and says why", () => {
  const busy = spare({ capacityDailyUsd: 100, usedDailyUsd: 95, spareDailyUsd: 5, suggestDailyUsd: 0 });
  assert.deepEqual(line({ spare: busy, total: 30 }), { warning: "近 7 天几乎用满，卖出后可能要给买家退款。" });
  const small = spare({ capacityDailyUsd: 20, usedDailyUsd: 0, spareDailyUsd: 20, suggestDailyUsd: 0 });
  assert.deepEqual(line({ spare: small, total: 30, least: 30 }), {
    text: "这个账号每天大约能供 $20，近 7 天日均用掉 $0，还闲着约 $20。",
    warning: "闲置的不够最低一份 $30，卖出后可能要给买家退款。",
  });
});

test("the listing being edited is not counted against itself", () => {
  const listed = spare({ committedDailyUsd: 300, spareDailyUsd: 99, suggestDailyUsd: 75 });
  assert.deepEqual(line({ spare: listed, total: 300, own: 300 }), {
    text: "这个账号每天大约能供 $654，近 7 天日均用掉 $255，还闲着约 $399。",
    warning: undefined,
  });
  assert.equal(line({ spare: listed, total: 420, own: 300 }).warning, "比闲置的多 $21，用完时系统会自动给买家退款。");
  // Another Share of the same account is on sale too.
  const more = line({ spare: spare({ committedDailyUsd: 500, spareDailyUsd: 0, suggestDailyUsd: 0 }), total: 300, own: 300 });
  assert.equal(more.text, "这个账号每天大约能供 $654，近 7 天日均用掉 $255，已挂出 $200，还闲着约 $199。");
  assert.equal(more.warning, "比闲置的多 $101，用完时系统会自动给买家退款。");
});

test("only an owner with something unused gets another sentence", () => {
  assert.equal(idleAccounts(undefined, zh), undefined);
  assert.equal(idleAccounts({ accounts: 0, dailyUsd: 0, shareId: null }, zh), undefined);
  assert.deepEqual(idleAccounts({ accounts: 2, dailyUsd: 520, shareId: "a b" }, zh), {
    text: "你有 2 个账号每天约闲着 $520 额度，没用完就作废。",
    href: "/share-market/?view=selling&focus=a%20b",
  });
  assert.match(idleAccounts({ accounts: 1, dailyUsd: 90, shareId: "a" }, en)!.text, /^1 of your accounts has about \$90/);
  assert.equal(moreIdle({ accounts: 3, dailyUsd: 1260, shareId: "a" }, zh), "还有 3 个账号每天约闲 $1,260");
  assert.equal(moreIdle({ accounts: 1, dailyUsd: 90, shareId: "a" }, en), "1 more account has about $90 a day unused");
  assert.equal(moreIdle(undefined, zh) + moreIdle({ accounts: 0, dailyUsd: 0, shareId: null }, zh), "");
});
