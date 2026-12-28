import { currentPageHref, historyStateForQueryRewrite, replaceCurrentSearch } from "./url-search";

type RentalKey = "subscriptionId" | "recordId";

// Keep the originating filter and scroll position. Back dismisses a detail
// opened here; closing an incoming link must not take the buyer off site.
export function openRental(key: RentalKey, id: string) {
  const href = currentPageHref(location.href, params => {
    params.set("view", "catalog");
    params.set("scope", "mine");
    params.set(key, id);
    if (key === "recordId") params.delete("leaseAction");
    params.delete("section");
    params.delete("focus");
  });
  history.pushState({ ...historyStateForQueryRewrite(history.state), rentalOverlay: key }, "", href);
}

export function closeRental(key: RentalKey) {
  if (history.state?.rentalOverlay === key) {
    history.back();
  } else {
    replaceCurrentSearch(params => {
      params.delete(key);
      if (key === "recordId") params.delete("leaseAction");
      if (key === "subscriptionId") {
        params.delete("marketShare");
        params.delete("seatId");
      }
    });
  }
}

export function scrollToRentalHistory(id: string) {
  if (new URLSearchParams(location.search).get("section") !== "history") return;
  const heading = document.getElementById(id);
  if (!heading) return;
  heading.scrollIntoView({ block: "center" });
  replaceCurrentSearch(params => params.delete("section"));
}
