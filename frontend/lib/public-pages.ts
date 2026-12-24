import type { Metadata } from "next";
import pages from "./public-pages.json";
import privateViews from "./private-views.json";

export type PublicPath = keyof typeof pages;
export const publicPages = pages;
export const markets = ["/token-market/", "/share-market/", "/client-market/"] as const;

export function publicPath(pathname: string): PublicPath | undefined {
  const path = pathname.endsWith("/") ? pathname : pathname + "/";
  return Object.hasOwn(pages, path) ? path as PublicPath : undefined;
}

// The same rules run before serving HTML and on in-page tab changes.
export function isPrivateQuery(params: URLSearchParams) {
  for (const [key, value] of params) {
    if (privateViews.parameters.includes(key) ||
        (key === "scope" && value === "mine") ||
        ((key === "tab" || key === "view") && privateViews.views.includes(value))) return true;
  }
  return false;
}

// Next owns these tags in both the static document and the route's flight data.
// Only the serving Router knows its own origin.
export function publicMetadata(path: PublicPath): Metadata {
  const { title, description } = pages[path];
  return {
    title, description,
    openGraph: { type: "website", siteName: "TokenSwitch", title, description },
    twitter: { card: "summary", title, description },
  };
}
