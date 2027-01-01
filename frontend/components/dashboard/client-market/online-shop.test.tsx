import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { blockedAiServices, hasAiReach, matchesAiReach, type ClientAiReach } from "@/lib/client-ai-reach";
import { interpolate, messages } from "@/lib/i18n-all";
import { ClientAiReachStatus } from "./client-ai-reach";
import { ApiError } from "@/lib/api";
import { listingBlocker, onlineMarketError, type OnlineListing } from "@/lib/online-client-market";
import { onlineListingCatalogVisible, sortShopListings } from "./host-utils";
import { ClientOfferAction, ClientReliability } from "./online-shop";
import { rentalAccountState, type RentalAccount } from "@/lib/client-checkout";
import { ApprovalTrial, RentalAccountQuestion } from "./rental-account";
import { publicPages } from "@/lib/public-pages";

test("an unreachable console shows a public explanation instead of Online and cannot be rented", () => {
  const down: OnlineListing = {
    installationId: "down", label: "test", providerId: null, revision: 1, state: "listed", owned: false,
    cyclePriceMinor: 0, freeDays: null, trialHours: 0, country: null, egressIp: null, egressDiffers: false,
    clientUrl: null, lastError: null, attempts: null, occupied: false, observedAt: 100,
    onlineRate24h: 100, observedMinutes24h: 1440, observationCoverage24h: 100,
    healthy: false, availability: "unavailable", consoleUnreachable: true,
  };
  const render = (listing: OnlineListing) => renderToStaticMarkup(<LocaleProvider>
    <ClientReliability listing={listing} offer />
    <ClientOfferAction listing={listing} authenticated busy={false} onRent={() => {}} />
  </LocaleProvider>);
  assert.equal(onlineListingCatalogVisible(down), false);
  const up = { ...down, installationId: "up", cyclePriceMinor: 100, availability: "available" as const, healthy: true, consoleUnreachable: undefined };
  for (const sort of ["price", "age", "stability"] as const) {
    assert.deepEqual(sortShopListings([down, up], sort), [up, down]);
  }
  for (const healthy of [false, true]) {
    const html = render({ ...down, healthy });
    assert.match(html, /console.*rentable again/i);
    assert.doesNotMatch(html, />Online<|<button|tokenswitch-client/);
  }
  const legacy = render({ ...down, consoleUnreachable: undefined });
  assert.doesNotMatch(legacy, /console|<button/i);
  assert.match(legacy, new RegExp(messages.en["online.unavailable"]));
});

test("console messages distinguish buyers, sellers, tenants and first-time listings in both languages", () => {
  const checks = { ownerVerified: true, activated: true, capable: true, shareClear: true, unlisted: true };
  const old = { checks, ready: true, online: true, paidReady: true, hardware: true, workspace: true, egress: true };
  assert.equal(listingBlocker(old), null);
  assert.equal(listingBlocker({ ...old, ready: false, blocker: "console_unreachable" }), "console_unreachable");
  const error = new ApiError(409, "supply changed", "CLIENT_CONSOLE_UNREACHABLE");
  const checkout = readFileSync(new URL("./client-checkout.tsx", import.meta.url), "utf8");
  assert.match(checkout, /cause\.code === "CLIENT_CONSOLE_UNREACHABLE"[\s\S]*?toast\.warning\(onlineMarketError\(cause, t\)\)/);
  assert.equal(onlineMarketError(new ApiError(409, "changed"), key => key), "lease.offerChanged");
  for (const locale of ["zh-CN", "en"] as const) {
    const m = messages[locale];
    const zh = locale === "zh-CN";
    assert.match(m["clientMarket.shop.consoleUnavailable"], zh ? /控制台.*自动可租/ : /console.*rentable again/i);
    assert.doesNotMatch(m["clientMarket.shop.consoleUnavailable"], /tokenswitch-client|心跳|heartbeat/i);
    for (const key of ["clientMarket.seller.consoleUnavailable", "clientMarket.listing.blocker.console_unreachable"] as const) {
      assert.match(m[key], zh ? /控制台.*重启.*tokenswitch-client.*日志/ : /console.*restart.*tokenswitch-client.*logs/i);
    }
    assert.match(m["clientMarket.outage.consolePaid"], zh ? /控制台.*不可用的小时不收费/ : /console.*unavailable hours/i);
    assert.match(onlineMarketError(error, key => m[key]), zh ? /控制台.*没有扣款/ : /console.*weren't charged/i);
  }
});

const ok = { state: "ok", checkedAt: 1_790_000_000 } as const;
const blocked = { state: "blocked", checkedAt: 1_790_003_600 } as const;
const unknown = { state: "unknown", checkedAt: null } as const;

function renderAccount(value: RentalAccount | null, reach?: ClientAiReach, required = true, markets = { token: true, share: true }) {
  const state = rentalAccountState({ account: value, ack: true, inCatalog: true, selfRental: false, reach });
  return renderToStaticMarkup(<LocaleProvider>
    <RentalAccountQuestion value={value} onChange={() => {}} disabled={false} required={required}
      markets={markets} blocked={state.blocked?.key} onFilter={() => {}} />
  </LocaleProvider>);
}

test("the catalog explains the prerequisites and the four checkout answers have the right next step", () => {
  const page = publicPages["/client-market/"];
  assert.match(page.description, /your chosen region.*your own Claude, ChatGPT.*API URL.*any computer/);
  assert.match(page.zhDescription, /在你选的地区.*自己的 Claude、ChatGPT.*哪台电脑都能用的 API 地址/);
  const blank = renderAccount(null);
  assert.match(blank, /Which account will you add\?.*Claude plan.*ChatGPT plan.*API key or other.*None yet/);
  assert.equal(blank.match(/type="radio"/g)?.length, 4);
  assert.doesNotMatch(blank, /checked=""/);
  assert.match(blank, /required="".*Choose one first/);
  for (const account of ["claude", "openai", "other"] as const) {
    const html = renderAccount(account, { claude: unknown, openai: unknown });
    assert.equal(html.match(/checked=""/g)?.length, 1);
    assert.match(html, /Account setup opens.*Add your account to get your API URL and key/);
    assert.doesNotMatch(html, /Show machines|href="\/(token|share)-market/);
  }
  const none = renderAccount("none");
  assert.match(none, /need an account to use this machine/);
  assert.match(none, /href="\/token-market\/?".*Pay as you go on Token Market/);
  assert.match(none, /href="\/share-market\/?".*Pay monthly on Share Market/);
  assert.doesNotMatch(renderAccount("none", undefined, true, { token: false, share: true }), /token-market/);
  assert.doesNotMatch(renderAccount("none", undefined, true, { token: true, share: false }), /share-market/);
  assert.equal(messages["zh-CN"]["clientMarket.checkout.account"], "准备放哪个账号？");
  assert.equal(messages["zh-CN"]["workspace.noAccount"], "没有账号，租来也用不了。");
});

test("the account warning is specific, and an application can skip the question", () => {
  const reach = { claude: blocked, openai: blocked };
  assert.match(renderAccount("claude", reach), /reach Claude right now.*Show machines that can connect/);
  assert.match(renderAccount("openai", reach), /reach ChatGPT right now.*Show machines that can connect/);
  assert.doesNotMatch(renderAccount("other", reach), /Show machines/);
  assert.doesNotMatch(renderAccount("openai", { claude: blocked, openai: unknown }), /Show machines/);
  const application = renderAccount(null, reach, false);
  assert.match(application, /Which account will you add/);
  assert.doesNotMatch(application, /required=""|Choose one first/);
  assert.match(renderAccount("openai", reach, false), /reach ChatGPT right now/);
});

test("approval mentions only a known free trial on a paid offer", () => {
  const listing = { cyclePriceMinor: 500, trialHours: 12, rentalRecord: { everRented: false } } as OnlineListing;
  const trial = (patch: Partial<OnlineListing>) => renderToStaticMarkup(<LocaleProvider>
    <ApprovalTrial listing={{ ...listing, ...patch }} />
  </LocaleProvider>);
  assert.match(trial({}), /Once approved, you can try it free for 12 hr\./);
  for (const patch of [{ trialHours: 0 }, { trialHours: undefined }, { cyclePriceMinor: 0 }, { owned: true }, { rentalRecord: undefined }]) {
    assert.equal(trial(patch), "");
  }
});

function renderReach(reach?: ClientAiReach, mode?: React.ComponentProps<typeof ClientAiReachStatus>["mode"]) {
  return renderToStaticMarkup(<LocaleProvider><ClientAiReachStatus reach={reach} mode={mode} /></LocaleProvider>);
}

test("only confirmed services appear on cards and satisfy the corresponding filters", () => {
  for (const reach of [undefined, { claude: unknown, openai: unknown }]) {
    assert.equal(hasAiReach(reach), false);
    assert.equal(renderReach(reach), "");
    assert.equal(matchesAiReach(reach, []), true);
    assert.equal(matchesAiReach(reach, ["claude"]), false);
    assert.deepEqual(blockedAiServices(reach), []);
  }
  const reach = { claude: ok, openai: blocked };
  assert.equal(hasAiReach(reach), true);
  assert.equal(matchesAiReach(reach, ["claude"]), true);
  assert.equal(matchesAiReach(reach, ["openai"]), false);
  assert.equal(matchesAiReach(reach, ["claude", "openai"]), false);
  assert.equal(matchesAiReach({ claude: ok, openai: ok }, ["claude", "openai"]), true);
  assert.match(renderReach(reach), /Claude available.*OpenAI unavailable/);
  assert.deepEqual(blockedAiServices({ claude: ok }), []);
  assert.deepEqual(blockedAiServices(reach), ["OpenAI"]);
  const checkout = readFileSync(new URL("./client-checkout.tsx", import.meta.url), "utf8");
  assert.match(checkout, /blockedServices\.length > 0 && \(\s*<Alert status="warning">/);
});

test("a Claude refusal and an inconclusive OpenAI check stay distinct in both languages", () => {
  const reach = { claude: blocked, openai: unknown };
  assert.equal(hasAiReach(reach), true);
  assert.doesNotMatch(renderReach(reach), /OpenAI/);
  assert.match(renderReach(reach, "detail"), /Claude unavailable.*Checked .*OpenAI not checked.*Your account may still be restricted/);
  assert.match(renderReach(reach, "checklist"), /OpenAI not checked.*Buyers will see this result/);
  assert.match(renderReach(reach, "seller"), /Claude unavailable.*Buyers will see this result/);
  assert.deepEqual(blockedAiServices(reach), ["Claude"]);
  const zh = messages["zh-CN"];
  assert.equal(interpolate(zh["clientMarket.ai.ok"], { service: "Claude" }), "Claude 可用");
  assert.equal(interpolate(zh["clientMarket.ai.blocked"], { service: "Claude" }), "Claude 不可用");
  assert.equal(interpolate(zh["clientMarket.ai.unknown"], { service: "OpenAI" }), "OpenAI 未检测");
  assert.equal(interpolate(zh["clientMarket.ai.checkout"], { services: "Claude" }), "这台机器现在连不上 Claude。");
  assert.equal(interpolate(zh["clientMarket.ai.filter"], { service: "Claude" }), "可用 Claude");
});

test("shop filters and cards use Tailwind classes instead of stripped custom CSS", () => {
  const shop = readFileSync(new URL("./online-shop.tsx", import.meta.url), "utf8");
  const css = readFileSync(new URL("../../../app/globals.css", import.meta.url), "utf8");
  assert.match(shop, /justify-between/);
  assert.doesNotMatch(shop, /clientMarket\.shop\.mine/);
  // Share Market toolbar: gray / sky chips at h-9, continents always listed
  // (disabled when empty), the toggle, then the compact search at the far right.
  assert.match(shop, /inline-flex h-9 shrink-0 items-center gap-1\.5 rounded-lg px-2\.5 text-xs/);
  assert.match(shop, /bg-sky-100 font-semibold text-sky-800/);
  assert.match(shop, /SHOP_CONTINENTS\.map\(/);
  // "全部" is never disabled; an empty continent is.
  assert.match(shop, /disabled=\{!selected && value !== "all" && members\.length === 0\}/);
  assert.match(shop, /toggles\.map[\s\S]*?<CircleDot[\s\S]*?\{toggle\.label\}[\s\S]*?<label className="flex h-9 w-44/);
  // Country chips of the chosen continent stay on one row and scroll sideways.
  assert.match(shop, /flex min-w-0 gap-1 overflow-x-auto/);
  assert.match(shop, /countries\.length > 0/);
  assert.match(shop, /ONLINE_CLIENT_CARD_GRID_CLASS/);
  assert.match(shop, /grid-cols-1 gap-3 sm:grid-cols-2 md:grid-cols-3 xl:grid-cols-4/);
  assert.match(shop, /clientMarket\.shop\.sellingSearch/);
  assert.match(shop, /clientMarket\.shop\.filter\.listed/);
  assert.match(shop, /clientMarket\.shop\.listAdd/);
  assert.doesNotMatch(shop, /filter\.listable/);
  assert.doesNotMatch(shop, /canAdd/);
  assert.doesNotMatch(css, /client-market-shop-continent/);
});

test("shop cards lead with the egress and never show the tenant", () => {
  const shop = readFileSync(new URL("./online-shop.tsx", import.meta.url), "utf8");
  assert.match(shop, /<header[\s\S]*?<ClientEgressLine listing=\{listing\} emphasize \/>/);
  assert.doesNotMatch(shop, /clientMarket\.shop\.network/);
  assert.doesNotMatch(shop, /tenantEmail/);
  assert.match(shop, /clientDisplayName\(listing\)/);
});

test("Client market buttons never use a blue fill and in-page controls stay at h-9", () => {
  const files = ["online-shop.tsx", "shop-catalog.tsx", "my-rentals.tsx", "seller-workspace.tsx", "online-market.tsx", "lease-actions.tsx"];
  for (const file of files) {
    const text = readFileSync(new URL(`./${file}`, import.meta.url), "utf8");
    assert.doesNotMatch(text, /from-accent|to-\[#4D7CFF\]|\bbg-(?:accent|primary)\b(?!\/)/, `${file} must not fill a button with blue`);
  }
  const page = ["online-shop.tsx", "shop-catalog.tsx", "my-rentals.tsx", "seller-workspace.tsx", "online-market.tsx"];
  for (const file of page) {
    const text = readFileSync(new URL(`./${file}`, import.meta.url), "utf8");
    assert.doesNotMatch(text, /\b(?:min-)?h-11\b/, `${file} in-page controls are h-9`);
  }
  const css = readFileSync(new URL("../../../app/globals.css", import.meta.url), "utf8");
  assert.match(css, /\.button--primary \{\s*--button-bg: rgb\(var\(--router-card\)\);/);
  const catalog = readFileSync(new URL("./shop-catalog.tsx", import.meta.url), "utf8");
  assert.match(catalog, /continent === "all" \|\| continentOf\(shopCountryKey\(item\.country\)\) === continent/);
});

test("Client listing dialog: Router select, no consent checkbox, no dividers, trial in hours", () => {
  const dialog = readFileSync(new URL("./client-listing-add-dialog.tsx", import.meta.url), "utf8");
  const terms = ["./client-listing-terms.tsx", "./client-listing-terms-draft.ts"].map((file) => readFileSync(new URL(file, import.meta.url), "utf8")).join("\n");
  assert.match(dialog, /<CompactSelect/);
  assert.doesNotMatch(dialog, /<select\b|type="checkbox"|border-t|listing\.change"/);
  assert.match(dialog, /acknowledged: true/);
  // A re-check keeps the last result instead of flashing back to "checking".
  assert.match(dialog, /const lastProbe = probe\?\.id === selectedId \? probe : null;/);
  assert.doesNotMatch(terms, /addTrial|setLimit|removeTrial|removeLimit|trialDays/);
  assert.match(terms, /trialHours: paid && term \? Number\(term\) : 0/);
  assert.match(terms, /noTrialPlaceholder/);
  const css = readFileSync(new URL("../../../app/globals.css", import.meta.url), "utf8");
  assert.match(css, /@layer base \{\s*a \{\s*color: inherit;/, "link colors must not override Tailwind utilities");
});

test("Client catalog keeps checkout in Mine and refresh in the filter row", () => {
  const shop = readFileSync(new URL("./online-shop.tsx", import.meta.url), "utf8");
  const catalog = readFileSync(new URL("./shop-catalog.tsx", import.meta.url), "utf8");
  const market = readFileSync(new URL("./online-market.tsx", import.meta.url), "utf8");
  assert.match(shop, /mine\.select[\s\S]+SHOP_CONTINENTS\.map/);
  assert.match(catalog, /mine\?\.selected \? mine\.content/);
  assert.doesNotMatch(market, /clientMarketTenantHref/);
  assert.match(market, /<MarketHeader<ClientMarketWorkspace>/);
  assert.match(catalog, /<ClientShopFilters\s+refreshButton=/);
  assert.doesNotMatch(market, /workspaceHref|router\.push/);
  assert.match(market, /!rentedIds\.has\(listing\.installationId\)/);
  assert.match(market, /setRecent\(id\);\s+showMine\(\)/);
  assert.match(market, /<RentedWorkspaces/);
  assert.match(catalog, /ClientOfferAction/);
});

test("the tenant's rental card follows the Share card and opens the console in the dashboard window", () => {
  const rentals = readFileSync(new URL("./my-rentals.tsx", import.meta.url), "utf8");
  const detail = readFileSync(new URL("./rental-detail.tsx", import.meta.url), "utf8");
  // Share card grid on the market page; one card wide in the board's "My rental" dialog.
  assert.match(rentals, /className=\{installationId \? "grid min-w-0 grid-cols-1 gap-3" : MARKET_SHARE_CARD_GRID_CLASS\}/);
  assert.match(rentals, /"grid min-w-0 scroll-mt-20 content-start gap-2\.5 rounded-xl border bg-white p-3 shadow-sm outline-none"/);
  assert.match(rentals, /openConsole\(workspaceWindow\(lease\)\)/);
  assert.match(rentals, /t\("online\.console"\)/);
  assert.match(rentals, /workspaceEntry\(lease.leaseId\)/);
  assert.match(rentals, /<RentalDetailDrawer/);
  assert.match(rentals, /<LeaseExpiry /);
  assert.match(detail, /<LeaseExpiry key=\{rental\.priceChange\?\.version\} drawer\s/);
});

test("Client seller history reads a page on demand and shares the expandable table", () => {
  const source = readFileSync(new URL("./seller-workspace.tsx", import.meta.url), "utf8");
  assert.match(source, /if \(installationId \|\| !historyOpen\) return/);
  assert.match(source, /getClientSellerHistory\(historyPage, search, controller\.signal\)/);
  assert.match(source, /<ExpandableRecordTable[\s\S]*?rows=\{history\.page\.items\}/);
  assert.match(source, /<MarketPagination page=\{history\.page\.page\}/);
});

test("continent and country counts follow the listings on screen, rented ones included unless rentable-only is on", () => {
  const shop = readFileSync(new URL("./online-shop.tsx", import.meta.url), "utf8");
  const catalog = readFileSync(new URL("./shop-catalog.tsx", import.meta.url), "utf8");
  // The cards come from the pool the toggle filters, so `total` is what the list shows.
  assert.match(catalog, /const pool = listed\.filter\(\(item\) => \(!rentableOnly \|\| onlineListingCatalogVisible\(item\)\) && matchesAiReach/);
  assert.match(catalog, /sortShopCountries\(aggregateOnlineShopCountries\(pool\)/);
  assert.match(shop, /list\.reduce\(\(sum, card\) => sum \+ card\.total, 0\)/);
  assert.match(shop, /<span className=\{shopChipCount\(selected\)\}>\{card\.total\}<\/span>/);
  assert.doesNotMatch(shop, /\{card\.idle\}<\/span>|sum \+ card\.idle/);
});

test("Client remembers the market tab and gives explicit catalog links precedence", () => {
  const market = readFileSync(new URL("./online-market.tsx", import.meta.url), "utf8");
  assert.match(market, /useMarketTabPreference\("client"\)/);
  assert.match(market, /explicitDestination\s*\? clientMarketWorkspaceFromQuery/);
  assert.match(market, /"provider", "focus"/);
  // Even the seller guide with no inventory needs the pause notice.
  assert.match(market, /if \(view !== "catalog" && view !== "selling"\) return/);
  assert.match(market, /if \(!showInventory\) \{[\s\S]*?getOnlineListings[\s\S]*?setRentalsPaused\(page\.rentalsPaused\)/);
  assert.match(market, /setRentalsPaused\(owned\.rentalsPaused\)/);
});

test("the listing picker shows each Client in two lines: flag, name and state; then IP and facts", () => {
  const dialog = readFileSync(new URL("./client-listing-add-dialog.tsx", import.meta.url), "utf8");
  const shop = readFileSync(new URL("./online-shop.tsx", import.meta.url), "utf8");
  assert.match(dialog, /content: <ClientPickRow client=\{c\} \{\.\.\.probedFacts\.get\(c\.installation\.id\)\} \/>/);
  // The specs and uptime live in the row now, not under the picker.
  assert.doesNotMatch(dialog, /<ClientSpecs|<ClientReliability/);
  const row = shop.slice(shop.indexOf("export function ClientPickRow"));
  // Flag, then the subdomain, then the state dot.
  assert.match(row, /<CountryFlag[\s\S]*?\{name\}<\/span>\s*<span\s+role="img"\s+aria-label=\{stateLabel\}/);
  assert.match(row, /const ip = client\.installation\.publicIp;/);
  assert.match(row, /rowShareBuyers/);
});

test("Share use blocks and guides whole-Client listing without a polling loop", () => {
  const dialog = readFileSync(new URL("./client-listing-add-dialog.tsx", import.meta.url), "utf8");
  const shared = readFileSync(new URL("./client-share-use.tsx", import.meta.url), "utf8");
  assert.match(dialog, /preferredListingClient\(mine\)/);
  assert.match(dialog, /share_in_use: "shares"/);
  assert.match(dialog, /shareMarketHref\(\{ workspace: "selling" \}\)/);
  assert.match(dialog, /ClientShareUseList shareUse=\{check\.shareUse\}/);
  assert.match(dialog, /clientMarket\.listing\.sharesOnSale/);
  assert.match(shared, /slice\(0, 4\)/);
  assert.match(shared, /clientMarket\.shareUse\.renewable/);
  const waitLoop = dialog.slice(dialog.indexOf('issue !== "workspace_busy"'), dialog.indexOf('issue !== "workspace_busy"') + 180);
  assert.doesNotMatch(waitLoop, /share_in_use/);
});

test("a Share-busy seller card is amber but not attention, explains itself, and keeps its actions", () => {
  const source = readFileSync(new URL("./seller-workspace.tsx", import.meta.url), "utf8");
  const attention = source.slice(source.indexOf("ATTENTION_STATES"), source.indexOf("ATTENTION_STATES") + 180);
  assert.doesNotMatch(attention, /share_in_use/);
  assert.match(source, /item\.state === "share_in_use" \? "attention"/);
  assert.match(source, /clientMarket\.shareUse\.sellerLine/);
  assert.match(source, /<ClientShareUseList shareUse=\{shareUse\} \/>/);
  assert.match(source, /shareMarketHref\(\{ workspace: "selling" \}\)/);
  assert.match(source, /!attention\(item\) \? editButton\(listing, rented \? item : undefined\) : null/);
  assert.match(source, /!attention\(item\) \? pauseButton\(item, listing\) : null/);
});

test("a lost checkout race closes back to the refreshed shop and says nothing was charged", () => {
  const checkout = readFileSync(new URL("./client-checkout.tsx", import.meta.url), "utf8");
  const market = readFileSync(new URL("./online-market.tsx", import.meta.url), "utf8");
  assert.match(checkout, /class OfferUnavailable extends Error/);
  assert.match(checkout, /toast\.warning\(t\("lease\.gone"\)\)/);
  assert.match(checkout, /reset\(\);\s+toast\.warning/);
  assert.match(market, /onOfferChanged: reload/);
});

test("a rental pause is a definite refusal and never a reason to requote", () => {
  const error = new ApiError(409, "changed", "MARKET_RENTALS_PAUSED");
  for (const m of [messages["zh-CN"], messages.en]) {
    assert.equal(onlineMarketError(error, key => m[key]), m["market.rentalsPaused"]);
  }
  const checkout = readFileSync(new URL("./client-checkout.tsx", import.meta.url), "utf8");
  assert.match(checkout, /cause.code === "MARKET_RENTALS_PAUSED"[\s\S]*?return;[\s\S]*?cause.status === 409/);
  assert.match(checkout, /isDisabled=\{locked \|\| !canConfirm \|\| rentalsPaused\}/);
});
