"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, getShareRentalOrderStatus } from "@/lib/api";
import { shareMarketTenantHref } from "@/lib/dashboard-nav";
import {
  connectHref,
  reminderChanged,
  reminders,
  remember,
  type RentalReceipt,
} from "@/lib/share-onboarding";
import { useLoginContextKey } from "@/lib/use-login-context";

export function ShareRentalReminders() {
  const { session } = useAuth();
  const login = useLoginContextKey();
  const scope = session?.authenticated ? session.user?.id + login : "";
  return scope ? <Queue key={scope} scope={scope} /> : null;
}

function Queue({ scope }: { scope: string }) {
  const [items, setItems] = React.useState(() => reminders(scope));
  React.useEffect(() => {
    const update = () => setItems(reminders(scope));
    window.addEventListener(reminderChanged, update);
    return () => window.removeEventListener(reminderChanged, update);
  }, [scope]);
  return items.map((item) => <Reminder key={item.subscriptionId} scope={scope} item={item} />);
}

function Reminder({ scope, item }: { scope: string; item: ReturnType<typeof reminders>[number] }) {
  const { t } = useLocaleText();
  const [receipt, setReceipt] = React.useState<RentalReceipt>();
  React.useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    const poll = async () => {
      if (Date.now() - item.created >= 86400000) {
        remember(scope, item, true);
        return;
      }
      if (!document.hidden && !document.querySelector("[data-share-receipt]")) {
        try {
          const order = await getShareRentalOrderStatus(item.subscriptionId, controller.signal);
          if (controller.signal.aborted) return;
          if (
            order.subscriptionId !== item.subscriptionId ||
            (order.shareId && order.shareId !== item.shareId)
          )
            return;
          setReceipt({ ...order, shareId: item.shareId });
          if (order.state !== "pending") return;
        } catch (error) {
          if (
            !controller.signal.aborted &&
            error instanceof ApiError &&
            [401, 403, 404].includes(error.status)
          ) {
            remember(scope, item, true);
            return;
          }
        }
      }
      if (!controller.signal.aborted)
        timer = window.setTimeout(poll, Date.now() - item.created < 60000 ? 5000 : 60000);
    };
    timer = window.setTimeout(poll, 1000);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, [item, scope]);
  if (!receipt || receipt.state === "pending") return null;
  const dismiss = () => remember(scope, item, true);
  return (
    <div
      role="status"
      className="mx-auto mb-3 flex w-[calc(100%-2rem)] max-w-7xl flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-white p-3 text-sm"
    >
      <span className="min-w-0 flex-1 break-all">
        {t(`shareRent.receipt.${receipt.state}`)} · {receipt.subdomain || receipt.shareId}
      </span>
      <a
        className="button button--outline h-9"
        href={shareMarketTenantHref(item.subscriptionId)}
        onClick={dismiss}
      >
        {t("shareRent.receipt.open")}
      </a>
      {receipt.state === "ready" && (
        <a
          className="button button--primary h-9"
          href={connectHref(item.shareId, item.subscriptionId)}
          onClick={dismiss}
        >
          {t("onboard.go")}
        </a>
      )}
      <Button size="sm" variant="ghost" onPress={dismiss}>
        {t("common.close")}
      </Button>
    </div>
  );
}
