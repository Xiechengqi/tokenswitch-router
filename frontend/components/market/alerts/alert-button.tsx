"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Bell, BellRing } from "lucide-react";
import { useWords } from "@/components/market/token/common";
import { writeAlertIntent, type AlertCriteria, type AlertMarket } from "./messages";
import { useMarketAlerts, type CreateResult } from "./use-market-alerts";

/**
 * The one-click stock alert. Three states: set it, setting it, set (click again
 * to cancel). A guest click parks the condition in sessionStorage and opens the
 * login dialog; the hook creates it once signed in. Failures are visible next
 * to the button, never swallowed.
 */
export function AlertButton({
  market,
  criteria,
  alerts,
  className,
  compact,
}: {
  market: AlertMarket;
  criteria: AlertCriteria;
  alerts: ReturnType<typeof useMarketAlerts>;
  className?: string;
  /** Icon-only, for floating above a card that is itself one big button. */
  compact?: boolean;
}) {
  const w = useWords();
  const [busy, setBusy] = React.useState(false);
  const [failure, setFailure] = React.useState<CreateResult | "cancel" | "">("");
  const existing = alerts.mine(criteria);
  const caption = w("有货时通知一次，不预留，先到先得", "Notified once when in stock; nothing is reserved, first come first served");

  const click = async () => {
    if (!alerts.authed) {
      writeAlertIntent({ market, criteria, at: Date.now() });
      window.dispatchEvent(new CustomEvent("router-open-login"));
      return;
    }
    if (busy) return;
    setBusy(true);
    setFailure("");
    try {
      if (existing) {
        const ok = await alerts.cancel(existing.id);
        if (!ok) setFailure("cancel");
      } else {
        const result = await alerts.create(criteria);
        if (result === "limit" || result === "error") setFailure(result);
      }
    } finally {
      setBusy(false);
    }
  };

  const failureText = failure === "limit"
    ? w("最多 10 个提醒，先取消一个", "At most 10 alerts — cancel one first")
    : w("操作失败，请重试", "That did not work; please try again");
  return (
    <span
      className={className ?? "inline-flex flex-wrap items-center gap-2"}
      title={compact
        ? failure
          ? failureText
          : `${existing ? w("已设提醒，点击取消", "Reminder set, press to cancel") : w("有货提醒我", "Notify me when available")} — ${caption}`
        : undefined}
    >
      <Button
        size="sm"
        variant="outline"
        className={compact ? `h-9 w-9 min-w-9 px-0${failure ? " border-rose-400 text-rose-700" : ""}` : "h-9"}
        isDisabled={busy}
        aria-label={existing ? w("已设提醒，点击取消", "Reminder set, press to cancel") : w("有货提醒我", "Notify me when available")}
        onPress={() => void click()}
      >
        {existing ? <BellRing aria-hidden className="size-4" /> : <Bell aria-hidden className="size-4" />}
        {compact ? null : busy ? w("提交中…", "Saving…") : existing ? w("已设提醒", "Reminder set") : w("有货提醒我", "Notify me when available")}
      </Button>
      {failure ? (
        <span role="alert" className={compact ? "text-xs font-medium text-rose-700 [overflow-wrap:anywhere] max-w-36" : "text-xs font-medium text-rose-700"}>
          {failureText}
        </span>
      ) : compact ? null : (
        <span className="text-xs text-slate-500">
          {alerts.justAvailable(criteria) && !existing
            ? w("现在就有货，看看目录", "In stock right now — see the catalog")
            : caption}
        </span>
      )}
    </span>
  );
}
