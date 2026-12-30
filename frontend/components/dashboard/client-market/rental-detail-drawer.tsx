"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { Button, Drawer } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientTerminationDialog } from "@/components/market/client-termination-dialog";
import { ApiError } from "@/lib/api";
import { getClientRentals } from "@/lib/client-rentals";
import { clientMarketTenantHref } from "@/lib/dashboard-nav";
import { closeRental, openRental } from "@/lib/rental-navigation";
import { drawerDialogClassName } from "../share-dashboard-utils";
import { RentalDetail } from "./rental-detail";

export function useRentalDrawer(market: boolean) {
  // Next links on this same page update the query without a popstate.
  const linkedRecord = useSearchParams().get("recordId");
  const [id, setId] = React.useState("");
  React.useEffect(() => {
    if (!market) return;
    const read = () => setId(new URLSearchParams(location.search).get("recordId") ?? "");
    read();
    window.addEventListener("popstate", read);
    return () => window.removeEventListener("popstate", read);
  }, [market, linkedRecord]);
  return {
    id,
    open(record: string) {
      if (market) openRental("recordId", record);
      setId(record);
    },
    close() {
      if (market) closeRental("recordId");
      setId("");
    },
  };
}

export function RentalDetailDrawer({ id, onClose, onChanged, market }: {
  id: string;
  onClose: () => void;
  onChanged: () => void;
  market: boolean;
}) {
  const { locale, t } = useLocaleText();
  const [termination, setTermination] = React.useState<string | null>(null);
  const [revision, retry] = React.useReducer(n => n + 1, 0);
  const [record, setRecord] = React.useState<string | null>(null);
  const [unavailable, setUnavailable] = React.useState(false);
  const failed = React.useCallback((cause: unknown) => {
    setUnavailable(cause instanceof ApiError && (cause.status === 403 || cause.status === 404));
    setRecord("");
  }, []);
  // Older links carry the lease ID. Resolve within the buyer's own records.
  React.useEffect(() => {
    if (/^(lease|job|rental):/.test(id)) { setRecord(id); return; }
    const controller = new AbortController();
    const resolve = async () => {
      const current = await getClientRentals("current", 1, id, controller.signal);
      const found = current.focusedId || (await getClientRentals("history", 1, id, controller.signal)).focusedId;
      if (!controller.signal.aborted) setRecord(found ?? "");
    };
    setRecord(null);
    void resolve().catch(cause => { if (!controller.signal.aborted) failed(cause); });
    return () => controller.abort();
  }, [id, revision, failed]);
  return <Drawer.Backdrop isOpen onOpenChange={open => { if (!open) onClose(); }}>
    <Drawer.Content placement="right">
      <Drawer.Dialog className={drawerDialogClassName}>
        <Drawer.CloseTrigger />
        <Drawer.Header><Drawer.Heading>{t("clientRentals.manage")}</Drawer.Heading></Drawer.Header>
        <Drawer.Body className="min-h-0 overflow-y-auto">
          {record === null ? <p role="status">{t("common.loading")}</p>
            : unavailable ? <p role="alert">{locale === "zh-CN"
              ? "当前账号里没有这条租用记录，它可能属于你的另一个账号。"
              : "This rental isn't in the current account. It may belong to another account of yours."}</p>
            : !record ? <p role="alert">{t("clientRentals.error")} <Button variant="outline" onPress={retry}>{t("common.retry")}</Button></p>
            : <RentalDetail key={record} id={record} refreshKey={String(revision)} onChanged={onChanged}
                beforeChat={onClose} onForbidden={failed} onTerminationOpen={setTermination} />}
          {!market && <a className="mt-4 inline-block text-sm text-accent hover:underline" href={clientMarketTenantHref() + "&section=history"}>{t("clientRentals.history")}</a>}
          <ClientTerminationDialog terminationId={termination} initialRole="buyer" onClose={() => setTermination(null)}
            onChanged={() => { retry(); onChanged(); }} />
        </Drawer.Body>
      </Drawer.Dialog>
    </Drawer.Content>
  </Drawer.Backdrop>;
}
