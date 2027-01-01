"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getShareFreeUserCount } from "@/lib/api";

export function ShareFreeUsers({ shareId, action }: { shareId: string; action: "list" | "close" }) {
  const [result, setResult] = React.useState<{ id: string; count: number }>();
  React.useEffect(() => {
    const controller = new AbortController();
    void getShareFreeUserCount(shareId, controller.signal).then(count => {
      if (!controller.signal.aborted) setResult({ id: shareId, count });
    });
    return () => controller.abort();
  }, [shareId]);
  return result?.id === shareId && result.count ? <ShareFreeUserNotice count={result.count} action={action} /> : null;
}

export function ShareFreeUserNotice({ count, action }: { count: number; action: "list" | "close" }) {
  const { t } = useLocaleText();
  const key = action === "list"
    ? count === 1 ? "shareMarket.freeUser" : "shareMarket.freeUsers"
    : count === 1 ? "dashboard.access.freeUser" : "dashboard.access.freeUsers";
  return <span role="status" className="block text-xs leading-5 text-slate-700">{t(key, { count })}</span>;
}
