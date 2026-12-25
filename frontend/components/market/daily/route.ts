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
