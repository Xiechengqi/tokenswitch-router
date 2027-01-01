"use client";

import * as React from "react";
import type { AccountUsagePeriod } from "@/lib/types";
import { currentPageHref, historyStateForQueryRewrite, replaceCurrentSearch } from "@/lib/url-search";

export function usageLocation(params: Pick<URLSearchParams, "get">) {
  const period = params.get("period");
  return {
    id: params.get("view") === "provider" ? "" : params.get("conversation") || "",
    period: (period === "24h" || period === "30d" ? period : "7d") as AccountUsagePeriod,
  };
}

export function usageDetailHref(href: string, id: string, period: AccountUsagePeriod) {
  return currentPageHref(href, (p) => {
    p.set("conversation", id);
    p.set("period", period);
  });
}

export function useUsageNavigation(initial: Pick<URLSearchParams, "get">) {
  const [page, setPage] = React.useState(() => usageLocation(initial));
  const origin = React.useRef<{ id: string; y: number; period: AccountUsagePeriod } | null>(null);
  const back = React.useRef<HTMLButtonElement>(null);
  React.useEffect(() => {
    function pop() {
      if (location.pathname.replace(/\/$/, "") !== "/account/usage") return;
      const next = usageLocation(new URLSearchParams(location.search));
      if (next.id && !page.id) origin.current = { id: next.id, y: window.scrollY, period: page.period };
      setPage(next);
    }
    window.addEventListener("popstate", pop);
    return () => window.removeEventListener("popstate", pop);
  }, [page]);
  React.useLayoutEffect(() => {
    if (page.id) {
      back.current?.focus({ preventScroll: true });
      window.scrollTo(0, 0);
    } else if (origin.current) {
      const { id, y } = origin.current;
      const frame = requestAnimationFrame(() => {
        document.getElementById("usage-conversation-" + id)?.focus({ preventScroll: true });
        window.scrollTo(0, y);
        origin.current = null;
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [page.id]);
  function open(id: string) {
    origin.current = { id, y: window.scrollY, period: page.period };
    history.pushState({ ...historyStateForQueryRewrite(history.state), usageConversation: id }, "",
      usageDetailHref(location.href, id, page.period));
    setPage({ ...page, id });
  }
  function close() {
    if (history.state?.usageConversation === page.id) history.back();
    else {
      replaceCurrentSearch((p) => p.delete("conversation"));
      setPage({ ...page, id: "" });
    }
  }
  function setPeriod(period: AccountUsagePeriod) {
    replaceCurrentSearch((p) => p.set("period", period));
    setPage({ ...page, period });
  }
  return { ...page, open, close, setPeriod, back, listPeriod: page.id ? origin.current?.period : page.period };
}
