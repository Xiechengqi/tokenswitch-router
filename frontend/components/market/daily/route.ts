/* The Share Market holds two products for a while: daily quota, and seats that
 * were rented before it. Links to a seat keep working. */
import { choices, PERIOD, STEP, WHOLE, type Item, type Term } from "./model";

const SEAT = ["legacy", "subscriptionId", "terminationId", "marketShare", "seatId", "provider"];

export function isSeatLink(params: URLSearchParams) {
  return (
    SEAT.some((key) => params.has(key)) ||
    ["rentals", "rented", "audit"].includes(params.get("view") ?? params.get("tab") ?? "") ||
    params.get("section") === "history"
  );
}

export type View = "catalog" | "pools" | "mine" | "selling" | "manage";
export function viewOf(params: URLSearchParams): View {
  const view = params.get("view") ?? params.get("tab");
  if (view === "mine" || params.get("scope") === "mine") return "mine";
  return view === "pools" || view === "selling" || view === "manage" ? view : "catalog";
}

export const validId = (id: unknown) => typeof id === "string" && /^[A-Za-z0-9_-]{1,256}$/.test(id) ? id : undefined;

export const poolParams = (pool: string) => new URLSearchParams({ view: "pools", pool });
export function offerParams(item: Pick<Item, "id" | "whole">, amount: number, days: Term = PERIOD) {
  const params = new URLSearchParams({ offer: item.id, dailyUsd: String(item.whole ? WHOLE : amount) });
  if (item.whole) params.set("whole", "1");
  else if (days === 7) params.set("days", "7");
  return params;
}

export function marketTarget(params: URLSearchParams, items?: Item[]) {
  const raw = params.get("dailyUsd") ?? "";
  const amount = Number(raw);
  const dailyUsd = /^\d+$/.test(raw) && amount >= STEP && amount <= 100000 && amount % STEP === 0 ? amount : undefined;
  const whole = params.get("whole") === "1";
  const days: Term = !whole && params.get("days") === "7" ? 7 : PERIOD;
  const view = viewOf(params);
  // A notice names only the offer. Resolve its current terms from the shop.
  const bare = !params.has("dailyUsd") && !params.has("whole");
  const offer = view === "catalog" && (dailyUsd || whole || bare) ? validId(params.get("offer")) : undefined;
  const linked = offer ? items?.find((item) => item.id === offer && (bare || item.whole === whole)) : undefined;
  return {
    dailyUsd: bare && linked ? choices(linked)[0] ?? linked.minDailyUsd : dailyUsd,
    whole: linked?.whole ?? whole, offer, linked, days,
    gone: !!offer && !!items && !linked,
    pool: view === "pools" ? validId(params.get("pool")) : undefined,
  };
}

export type BuyDeepLink = { offerId: string; dailyUsd: number; start: "now" | "next"; days?: Term };
/** The checkout deep link is strict: a malformed one is a shop link, never a guess. */
export function buyDeepLinkOf(params: URLSearchParams): BuyDeepLink | null {
  const offerId = validId(params.get("buy"));
  const start = params.get("start");
  const { dailyUsd, days } = marketTarget(params);
  if (!offerId || !dailyUsd || (start !== "now" && start !== "next")) return null;
  return { offerId, dailyUsd, start, ...(days === 7 && { days }) };
}

/** Consume only the dialog request. The public address remains useful after login. */
export function takeIntent(params: URLSearchParams) {
  const { pool, offer, whole, dailyUsd, days } = marketTarget(params);
  const action = params.get("intent");
  const buy = buyDeepLinkOf(params);
  for (const key of ["intent", "buy", "start"]) params.delete(key);
  if (action === "join" && pool) return { action, pool } as const;
  if ((action === "buy" || action === "trial") && offer && (whole || dailyUsd))
    return { action, offerId: offer, dailyUsd: whole ? WHOLE : dailyUsd!, whole, days, start: undefined } as const;
  if (!buy || viewOf(params) !== "catalog") return null;
  return { action: "buy", ...buy, whole: undefined } as const;
}
