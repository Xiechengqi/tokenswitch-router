/* The Share Market holds two products for a while: daily quota, and seats that
 * were rented before it. Links to a seat keep working. */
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

export type BuyDeepLink = { offerId: string; dailyUsd: number; start: "now" | "next" };
/** The checkout deep link is strict: a malformed one is a shop link, never a guess. */
export function buyDeepLinkOf(params: URLSearchParams): BuyDeepLink | null {
  const offerId = params.get("buy") ?? "";
  const start = params.get("start") ?? "";
  const dailyUsd = Number.parseInt(params.get("dailyUsd") ?? "", 10);
  if (!/^[A-Za-z0-9_-]{1,256}$/.test(offerId)
    || !/^(now|next)$/.test(start)
    || !Number.isSafeInteger(dailyUsd) || dailyUsd < 1 || dailyUsd > 100000) return null;
  return { offerId, dailyUsd, start: start as "now" | "next" };
}
