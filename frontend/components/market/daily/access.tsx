"use client";

import { Alert, Button, toast } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { cancelMarketAccessRequest, createMarketAccessRequest } from "@/lib/api";
import { loginRequested, sub, useTask } from "./common";
import { accessMessage } from "./messages";
import type { DailyAccess } from "./model";

export function BuyerAccess({ access, targetKind, targetId, refresh, expired, actionOnly }: {
  access: DailyAccess;
  targetKind: "share_daily_offer" | "share_daily_pool";
  targetId: string;
  refresh: () => void;
  expired?: boolean;
  actionOnly?: boolean;
}) {
  const { session } = useAuth();
  const { t } = useLocaleText();
  const task = useTask();
  const message = accessMessage(access, t);
  const submit = () => {
    if (!session?.authenticated) return loginRequested();
    void task.run(async () => {
      if (access.status === "requested") {
        await cancelMarketAccessRequest(access.id, access.revision);
      } else if (access.status === "apply") {
        await createMarketAccessRequest({ targetKind, targetId });
        toast.success(t("marketAccess.requestSent"));
      }
      refresh();
    });
  };
  return (
    <div className={actionOnly ? "contents" : "flex min-w-0 flex-wrap items-center gap-2"}>
      {!actionOnly && <span className={sub}>{message.text}</span>}
      {message.button && (
        <Button size="sm" variant={message.variant} className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          isDisabled={task.busy || (expired && access.status === "apply")} onPress={submit}>
          {message.button}
        </Button>
      )}
      {task.error && <Alert status="danger" className={actionOnly ? "col-span-full" : undefined}>{task.error}</Alert>}
    </div>
  );
}
