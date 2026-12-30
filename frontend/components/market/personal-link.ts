import * as React from "react";

/** Use the requested destination before a guest falls back to the shop. */
export function signInTarget(page: "share" | "token" | "client" | "account", params?: URLSearchParams) {
  if (page === "account") return "account";
  if (!params) return;
  const view = params.get("view");
  if (page === "share") {
    if (view === "mine" || params.get("scope") === "mine") return "subscriptions";
    if (view === "selling" && (params.get("focus") || params.get("buyer"))) return "listings";
  }
  if (page === "token" && !params.get("offer") && !params.get("model")) {
    if (view === "keys") return "keys";
    if (view === "usage" && params.get("tab") !== "earnings") return "usage";
    if (view === "selling" && params.has("share")) return "hours";
  }
  if (page === "client") {
    if (params.get("terminationId")) return "settlement";
    if (params.get("scope") === "mine") return "rentals";
  }
}

type Read = { data?: unknown; loading: boolean; error?: string };

// Polls can retain a previous result during a refresh and after a failure.
export function loaded(...reads: Read[]) {
  return reads.every(read => read.data != null && !read.loading && !read.error);
}

/** Only null means a requested item is absent from a successful read. */
export function linkedItem<T extends { id: string }>(id: string | undefined, read: Read & { data?: { items: T[] } }) {
  if (!id || !loaded(read) || !read.data) return;
  return read.data.items.find(item => item.id === id) ?? null;
}

/** Keep the last answer for the same link while its list refreshes or a refresh fails. */
export function useMissing(id: string, missing: boolean | undefined) {
  const [known, know] = React.useState({ id, missing: false });
  React.useEffect(() => {
    // A new subscription can be selected one render before its list starts refreshing.
    if (known.id !== id) know({ id, missing: false });
    else if (missing !== undefined && missing !== known.missing) know({ id, missing });
  }, [id, missing, known]);
  return known.id === id && (missing ?? known.missing);
}
