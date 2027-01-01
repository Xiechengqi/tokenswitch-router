"use client";

import { usePathname, useSearchParams } from "next/navigation";
import { useEffect } from "react";
import { isPrivateQuery, publicPages, publicPath, type PublicPath } from "@/lib/public-pages";

// Titles, descriptions and Open Graph text belong to Next's page metadata.
// Host-specific tags come from the Router. A soft navigation does not fetch
// another HTML document, so update those tags in place at the same origin.
function graph(origin: string, path: PublicPath) {
  return {
    "@context": "https://schema.org",
    "@graph": path === "/" ? [
      { "@type": "WebSite", name: "TokenSwitch", alternateName: "TokenSwitch Router", url: origin + "/" },
      { "@type": "Organization", name: "TokenSwitch", url: "https://tokenswitch.org/", logo: origin + "/router-logo.svg" },
    ] : [{
      "@type": "BreadcrumbList",
      itemListElement: [
        { "@type": "ListItem", position: 1, name: "TokenSwitch Router", item: origin + "/" },
        { "@type": "ListItem", position: 2, name: publicPages[path].name, item: origin + path },
      ],
    }],
  };
}

function updateHead(pathname: string) {
  // Leave tenant documents and Next's own error document alone.
  if (document.head.querySelector('meta[name="robots"][content*="nofollow"]') ||
      document.head.querySelector('meta[name="robots"]:not([data-router])')) return;
  const path = publicPath(pathname);
  const canonical = document.head.querySelector<HTMLLinkElement>('link[rel="canonical"]');
  const previous = canonical && new URL(canonical.href);
  const origin = previous?.origin ?? location.origin;
  const model = previous?.searchParams.get("model");
  const url = origin + (path ?? pathname);
  const params = new URLSearchParams(location.search);
  const restricted = !path || (path === "/login/" && params.size > 0) || isPrivateQuery(params);
  const robots = document.head.querySelector<HTMLMetaElement>('meta[data-router][name="robots"]');
  // Only the server can verify a published model. Keep its canonical and
  // breadcrumb (or noindex) when the drawer resolves ?model= to ?offer=.
  if (path === "/token-market/" && !restricted) {
    const offer = params.get("offer");
    const requested = offer === null ? params.get("model") : offer.slice(offer.indexOf("/") + 1);
    if (requested && (requested === model || robots)) return;
  }
  if (restricted && !robots) {
    const tag = document.createElement("meta");
    tag.dataset.router = "";
    tag.name = "robots";
    tag.content = "noindex";
    document.head.append(tag);
  } else if (!restricted) robots?.remove();
  const link = canonical ?? document.createElement("link");
  link.rel = "canonical";
  link.href = url;
  if (!canonical) document.head.append(link);
  const og = document.head.querySelector<HTMLMetaElement>('meta[property="og:url"]');
  const meta = og ?? document.createElement("meta");
  meta.setAttribute("property", "og:url");
  meta.content = url;
  if (!og) document.head.append(meta);
  const schema = document.getElementById("router-schema");
  if (!path || restricted) schema?.remove();
  else if (model || schema?.dataset.path !== path) {
    schema?.remove();
    const tag = document.createElement("script");
    tag.id = "router-schema";
    tag.type = "application/ld+json";
    tag.dataset.path = path;
    tag.textContent = JSON.stringify(graph(origin, path)).replaceAll("<", "\\u003c");
    document.head.append(tag);
  }
}

export function RouteHead() {
  const pathname = usePathname();
  const params = useSearchParams();
  useEffect(() => {
    updateHead(pathname);
    // Dashboard tab edits can preserve the Next history state, in which
    // case useSearchParams will not re-render. Observe those edits too.
    const changed = () => {
      if (location.pathname === pathname) updateHead(pathname);
    };
    window.navigation?.addEventListener("currententrychange", changed);
    return () => window.navigation?.removeEventListener("currententrychange", changed);
  }, [pathname, params]);
  return null;
}
