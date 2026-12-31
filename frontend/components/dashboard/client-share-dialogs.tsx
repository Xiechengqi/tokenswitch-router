"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { clientSeatAction } from "@/lib/client-share-market";
import { readShareCheckoutRecovery } from "@/lib/share-checkout-recovery";
import type { ClientShareDialogProps } from "./client-share-market";
import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import { useClientChat } from "@/components/chat/client-chat";
import { MarketAccessDialog } from "@/components/common/seller-approval-dialog";
import { ShareRentalDetail, ShareRentalHeader } from "./share-market/share-rental-detail";
import { useShareMarketRentalActions } from "./share-market/rental-controls";
import { useShareSeatCheckout, type ShareCheckoutSeat } from "./share-market/share-seat-checkout";
import { formatSeatPrice, formatSeatQuota, subscriptionStatusKey } from "./share-market/market-utils";
import type { MarketEligibility } from "@/lib/types";

const SEAT_ACTION_KEYS = {
  login: "clientShares.login", rent: "clientShares.rent", approval: "clientShares.approval",
  occupied: "shareMarket.occupied", unavailable: "shareMarket.unavailable",
} as const;

export function ClientShareDialogs({
  actor, userId, catalog, selection, setSelection, replaceSelection, setLoginWaiting, setInteracting,
  detail, detailLoading, detailError, setDetailPages, waitingForEntry, viewingRental, groups, requestedSub, sub,
  loginWaiting, passwordSettingsOpen, current, changed, onConnect, close, retry, state, shareId, ownLive, entryMap, ownerMode,
}: ClientShareDialogProps) {
  const { session } = useAuth();
  const { t, locale } = useLocaleText();
  const chat = useClientChat();
  const [access, setAccess] = React.useState<(ShareCheckoutSeat & { eligibility: MarketEligibility }) | null>(null);
  const rentals = useShareMarketRentalActions(changed);
  const checkout = useShareSeatCheckout({ recover: !catalog, onConnect, onChanged: changed, onAccessRequired: (item, eligibility) => setAccess({ ...item, eligibility }) });
  const active = checkout.interactionActive || rentals.interactionActive || !!access;
  const blocked = active || passwordSettingsOpen || loginWaiting;
  React.useEffect(() => setInteracting(active), [active, setInteracting]);

  // Restore only a non-sensitive top-up draft; always obtain a fresh quote,
  // and never submit merely because a return link was opened.
  const restored = React.useRef("");
  React.useEffect(() => {
    if (catalog || !userId || !detail?.listing || detailLoading || detailError || blocked || !selection?.seatId) return;
    const recovery = readShareCheckoutRecovery(`${userId}:${actor}`);
    const draft = recovery?.draft;
    const seat = detail.listing.seats.find(s => s.id === selection.seatId);
    const key = `${detail.shareId}:${seat?.id}`;
    if (!recovery?.pending && draft?.shareId === detail.shareId && draft.seatId === seat?.id && seat?.canRent && restored.current !== key) {
      restored.current = key;
      void checkout.open({ listing: detail.listing, seat });
    }
  }, [catalog, userId, actor, detail, selection, detailLoading, detailError, blocked, checkout]);
  const showRental = (id: string, seatId: string) => {
    if (!selection) return;
    const next = { ...selection, subscriptionId: id, seatId };
    setSelection(next); replaceSelection(next);
  };
  const trigger = (item: ShareCheckoutSeat) => {
    checkout.setError("");
    if (!userId) {
      const next = { shareId: item.listing.shareId, seatId: item.seat.id };
      setSelection(next); replaceSelection(next); setLoginWaiting(true);
      window.dispatchEvent(new CustomEvent("router-open-login"));
    } else if (clientSeatAction(item.seat, true) === "approval") {
      setAccess({ ...item, eligibility: item.seat.eligibility });
    } else if (item.seat.canRent && !detailError) void checkout.open(item);
  };
  return <>
    <Modal.Backdrop isOpen={!!selection && !ownerMode && !blocked && current()} onOpenChange={value => !value && close()}>
      <Modal.Container placement="center">
        <Modal.Dialog className="light flex max-h-[calc(100dvh-1rem)] w-[min(560px,calc(100vw-1rem))] max-w-none flex-col overflow-hidden !bg-white !p-0 !text-slate-900">
          <Modal.CloseTrigger />
          <Modal.Header className="shrink-0 border-b border-slate-200 !px-4 !py-4 sm:!px-5">
            {sub ? <ShareRentalHeader subscription={sub} /> : <div className="min-w-0 pr-11"><Modal.Heading>{t(viewingRental ? "shareMarket.workspace.rentals" : "clientShares.title")}</Modal.Heading><p className="mt-1 break-all text-xs text-slate-600">{detail?.listing?.shareName || entryMap.get(shareId ?? "")?.subdomain || shareId}</p></div>}
          </Modal.Header>
          <Modal.Body className="grid min-h-0 flex-1 content-start gap-3 overflow-y-auto !px-4 !py-4 sm:!px-5">
            {(detailLoading || waitingForEntry) && !sub && !groups ? <p role="status" className="flex gap-2 text-sm"><Loader2 className="h-4 w-4 animate-spin" />{t("common.loading")}</p> : null}
            {detailError || checkout.error || rentals.error ? <div role="alert" className="flex items-center justify-between gap-3 rounded-xl border border-rose-200 bg-rose-50 px-3 py-2 text-sm text-rose-900">
              <span className="min-w-0 break-words">{detailError ? t("clientShares.loadError") : checkout.error || rentals.error}</span>
              {detailError ? <Button size="sm" variant="outline" className="h-9 shrink-0" onPress={retry}>{t("common.retry")}</Button> : null}
            </div> : null}
            {state && state !== "listed" ? <p className="text-xs text-muted-foreground">{t(state === "missing" ? "clientShares.missing" : "clientShares.unlisted")}</p> : null}
            {sub ? <ShareRentalDetail key={sub.id} showHistory={!catalog} subscription={sub} busy={detailError || rentals.busyId === sub.id} {...(!detailError ? rentals.rowActions(sub) : {})} onChanged={changed} /> : groups ? <>
              {groups.mine.length ? <section className="grid gap-2"><h3 className="text-sm font-semibold">{t("clientShares.mine")}</h3>{groups.mine.map(s => <Button key={s.id} variant="outline" className="min-h-11 justify-between whitespace-normal" onPress={() => showRental(s.id, s.seatId)}><span>#{s.seatPosition}</span><span>{t(subscriptionStatusKey(s.status) ?? "shareMarket.unavailable")}</span></Button>)}</section> : null}
              {!ownLive && detail?.listing && !detail.listing.isOwner && <SellerRequestNotice />}
              {!ownLive && detail?.listing ? <>{[["clientShares.available", groups.available], ["clientShares.occupied", groups.occupied]].map(([heading, items]) => {
                const seats = items as typeof groups.available;
                return seats.length ? <section key={heading as string} className="grid gap-2"><h3 className="text-sm font-semibold">{t(heading as "clientShares.available")}</h3>{seats.map(seat => {
                  const action = clientSeatAction(seat, !!userId);
                  const canAct = !ownLive && !detailError && ["login", "rent", "approval"].includes(action);
                  return <div key={seat.id} data-client-share-seat={seat.id} className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-md border border-border p-3">
                    <div className="min-w-0"><p className="text-sm font-medium">#{seat.position} · {formatSeatPrice(seat, locale, t("shareMarket.free"), t("market.day"))}</p><p className="mt-1 break-words text-xs text-muted-foreground">{formatSeatQuota(seat, locale, t("common.unlimited"), p => t(`shareMarket.period.${p}`), amount => t("shareMarket.quota.usdAmount", { amount }))}</p></div>
                    <Button size="sm" variant="primary" isDisabled={!canAct} onPress={() => detail?.listing && trigger({ listing: detail.listing, seat })}>{t(SEAT_ACTION_KEYS[action])}</Button>
                  </div>;
                })}</section> : null;
              })}</> : null}
              {!ownLive && groups.history.length ? <section className="grid gap-2"><h3 className="text-sm font-semibold">{t("clientShares.history")}</h3>{groups.history.map(s => <Button key={s.id} variant="outline" className="min-h-11 justify-between whitespace-normal" onPress={() => showRental(s.id, s.seatId)}><span>#{s.seatPosition}</span><span>{t("clientShares.settlement")}</span></Button>)}</section> : null}
              {!groups.mine.length && !groups.available.length && !groups.occupied.length && !groups.history.length && !detailLoading ? <p className="text-sm text-muted-foreground">{t("clientShares.empty")}</p> : null}
              {detail?.nextCursor ? <Button variant="outline" onPress={() => setDetailPages(n => n + 1)}>{t("clientShares.more")}</Button> : null}
            </> : null}
          </Modal.Body>
          {!catalog && requestedSub && groups?.mine.length !== 1 ? <Modal.Footer className="shrink-0 justify-start border-t border-slate-200 !px-4 !py-3 sm:!px-5">
            <Button size="sm" variant="ghost" className="h-9" onPress={() => { const next = { shareId: shareId! }; setSelection(next); replaceSelection(next); }}>{t("clientShares.previous")}</Button>
          </Modal.Footer> : null}
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
    {checkout.dialog}{rentals.dialog}
    {access && <MarketAccessDialog key={access.seat.id} open={current()} product="share" ownerEmail={access.listing.ownerEmail ?? ""} buyerEmail={session?.user?.email ?? ""} targetKind="share_seat" targetId={access.seat.id} eligibility={access.eligibility} onOpenChange={value => !value && setAccess(null)} onOpenChat={() => chat.openClientChat(access.listing.installationId)} onRequestChanged={changed} />}
  </>;
}
