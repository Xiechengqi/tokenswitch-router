import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup as render } from "react-dom/server";
import { marketStock, type GuideShareOffer, type MarketGuideResponse } from "@/components/market/guide/compare";
import { guideTrials } from "@/components/market/guide/trials";
import { interpolate } from "@/lib/i18n";
import { messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { ShareView } from "@/lib/types";
import { boardShareOffers, searchFoundNothing, showShareBuyingHint } from "./board-share-view";
import { NoShareOptions } from "./gateway-no-shares";
import { ShareBuyingHint, ShareOfferRow } from "./share-offer-row";

const share = (shareId: string, flags: Partial<ShareView> = {}) =>
  ({ shareId, shareStatus: "active", ...flags } as ShareView);
const offer: GuideShareOffer = {
  shareId: "a", offerId: "offer-a", dailyUsd: 30, monthlyCents: 2100, whole: false, more: true, trial: false,
};
const guide = (shares: boolean, tokens: boolean, trial = false): MarketGuideResponse => ({
  share: { open: true, offers: 0, from30: null, listed: ["b"], apps: shares ? ["claude"] : [] },
  token: { open: true, models: 1, lowestPpm: 10, apps: tokens ? ["codex"] : [],
    trial: trial ? { model: "test", supplier: "sample" } : null },
  client: null, families: [],
});
const legacy = { ...guide(false, true), share: { open: true, offers: 0, from30: null } };
// Outside a Next build, Link drops the trailing slash.
const hrefs = (html: string) => Array.from(html.matchAll(/href="([^"]+)"/g),
  hit => hit[1].replaceAll("&amp;", "&").replace(/^(\/[a-z-]+)(?=\?|$)/, "$1/"));
const plain = (html: string) => html.replace(/<[^>]*>/g, "").replaceAll("&#x27;", "'");

test("only signed-in users with access or management rights skip the all-Shares hint", () => {
  for (const flags of [{ canConnect: true }, { canViewSecret: true }, { canManage: true, canConnect: false }]) {
    const shares = [share("a"), share("b", flags)];
    assert.equal(showShareBuyingHint(shares, true), false);
    assert.equal(showShareBuyingHint(shares, false), true);
  }
  assert.ok(showShareBuyingHint([share("a", { userBlocked: true })], true));
  assert.equal(marketStock(legacy), undefined);
  assert.equal(marketStock({ ...guide(true, true), token: null }), undefined);
  assert.equal(marketStock({ ...guide(true, true), share: { ...legacy.share, apps: [] } }), undefined);
});

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const hint = (count: number, token?: boolean, trial?: string, settled = true) =>
    render(<ShareBuyingHint {...{ count, token, trial, settled, t }} total={3} />).match(/<p\b.*?<\/p>/)?.[0] ?? "";

  test(`the count follows the actual Buy links, not raw offers or seats (${locale})`, () => {
    const shares = [share("a"), share("b"), share("c", { userBlocked: true })];
    const byId = new Map(shares.map(s => [s.shareId, s]));
    for (const count of [1, 2]) {
      const items = ["missing", "a", "a", "c", ...(count === 2 ? ["b"] : [])].map(shareId => ({ ...offer, shareId }));
      const { offers } = boardShareOffers(byId, { ...legacy.share, items }, new Set(["b"]), false);
      const cards = shares.map(s => render(<ShareOfferRow locale={locale} offer={offers.get(s.shareId)} />));
      assert.equal(hrefs(cards.join("")).length, count);
      assert.equal(offers.size, count);
      const html = hint(offers.size, true);
      assert.equal(plain(html), t(count === 1 ? "dashboard.buying.one" : "dashboard.buying.some", { count }));
      assert.deepEqual(hrefs(html), []);
    }
    assert.equal(hint(3, true), "");
    assert.equal(hint(0, undefined, undefined, false), "");
    assert.equal(plain(hint(0)), t("dashboard.buying.unknown"));
    assert.deepEqual(hrefs(hint(0)), []);
  });

  test(`stock and trial eligibility determine the one next link (${locale})`, () => {
    const trial = guideTrials(guide(false, true, true)).token!;
    for (const [token, allowed, href, label] of [
      [true, trial, trial, "dashboard.buying.try"],
      [true, undefined, "/token-market/", "dashboard.buying.market"],
      [false, trial, "/share-market/", "dashboard.buying.notify"],
    ] as const) {
      const html = hint(0, token, allowed);
      assert.equal(plain(html), t(token ? "dashboard.buying.token" : "dashboard.buying.none") + " " + t(label));
      assert.deepEqual(hrefs(html), [href]);
    }
  });

  test(`stock sold outside these cards is never called unavailable (${locale})`, () => {
    assert.ok(!render(<ShareBuyingHint t={t} count={0} total={3} settled elsewhere token />).includes("<p"));
    assert.ok(render(<ShareBuyingHint t={t} count={1} total={3} settled elsewhere token />).includes("<p"));
  });

  test(`a search that finds nothing hides the count but keeps its place (${locale})`, () => {
    const board = (query: string, found: number) => render(<ShareBuyingHint t={t} count={1} total={3} token
      settled={!searchFoundNothing(query, found)} />);
    const none = board("missing", 0);
    assert.ok(!none.includes("data-share-buying-hint"));
    assert.ok(none.includes("invisible"));
    for (const html of [board("a", 2), board("", 0), board("  ", 0)]) assert.ok(html.includes("data-share-buying-hint"));
  });

  test(`only the drawer explains a listed or private Share (${locale})`, () => {
    const stock = marketStock(guide(true, true));
    const detail = (s: ShareView, data: typeof stock, price?: GuideShareOffer) =>
      render(<ShareOfferRow locale={locale} offer={price} detail={data && { share: s, listed: data.listed, t }} />);
    assert.equal(detail(share("a"), stock, offer), render(<ShareOfferRow locale={locale} offer={offer} />));
    const listed = detail(share("b"), stock);
    assert.deepEqual(hrefs(listed), ["/share-market/"]);
    assert.equal(plain(listed), t("dashboard.buying.listed") + " " + t("dashboard.buying.view"));
    const seat = (id: string) => render(<ShareOfferRow locale={locale}
      detail={{ share: share(id), listed: ["b"], seats: new Set(["a"]), t }} />);
    assert.equal(seat("a"), "");
    assert.deepEqual(hrefs(seat("b")), ["/share-market/?focus=b"]);
    assert.equal(plain(seat("c")), t("dashboard.buying.private"));
    assert.equal(plain(detail(share("c"), stock)), t("dashboard.buying.private"));
    for (const flags of [{ canManage: true }, { canConnect: true }, { userBlocked: true }, { shareStatus: "disabled" }]) {
      assert.equal(detail(share("b", flags), stock), "");
      assert.equal(detail(share("c", flags), stock), "");
    }
    assert.equal(detail(share("c", { freeAccess: true }), stock), "");
    assert.equal(detail(share("b"), marketStock(legacy)), "");
    assert.equal(detail(share("c"), undefined), "");
    assert.equal(render(<ShareOfferRow locale={locale} />), "");
  });

  test(`gateway options wait for the guide and put the primary destination first (${locale})`, () => {
    const options = (data?: MarketGuideResponse, settled = true, failed = false) =>
      render(<NoShareOptions t={t} guide={{ data, settled, failed }} />);
    const market = "/share-market/", client = "/?tab=mine&view=client", token = "/token-market/";
    assert.deepEqual(hrefs(options(undefined, false)), []);
    for (const html of [options(legacy), options(undefined, true, true)]) {
      assert.ok(plain(html).includes(t("gateway.noShare.description")));
      assert.deepEqual(hrefs(html), [market, client]);
    }
    for (const [shares, tokens, links] of [
      [true, false, [market, client]], [true, true, [market, client, token]],
      [false, true, [token, client, market]], [false, false, [client, market]],
    ] as const) {
      const html = options(guide(shares, tokens, true));
      assert.deepEqual(hrefs(html), links);
      assert.ok(plain(html).includes(t(shares ? "gateway.noShare.buy" : "gateway.noShare.empty")));
      assert.equal(plain(html).includes(t("gateway.noShare.notify")), !shares);
      assert.equal(plain(html).includes(t("gateway.noShare.token")), tokens);
      assert.equal(plain(html).includes(zh ? "新用户可免费试 $0.10" : "New users can try $0.10 free"), tokens);
      const buttons = html.match(/<a\b[^>]*>/g) ?? [];
      assert.deepEqual(buttons.map(b => b.includes("shadow-sm")), links.map((_, i) => i === 0));
    }
    assert.ok(!plain(options(guide(false, true))).includes("$0.10"));
  });
}
