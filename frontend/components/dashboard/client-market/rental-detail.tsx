"use client";
import { MaintenanceLine } from "@/components/market/maintenance";

import { LeaseActions } from "./lease-actions";
import { MoveHint, useWorkspaceMoves } from "./workspace-move";
import { pendingMove } from "@/lib/client-moves";
import { LeaseExpiry } from "./lease-expiry";
import * as React from "react";
import { Button } from "@heroui/react";
import { ChevronDown, Loader2, MessageCircle, TriangleAlert } from "lucide-react";
import { useClientChat } from "@/components/chat/client-chat";
import { ProviderContactButton } from "@/components/common/provider-contacts";
import { InfoHint } from "@/components/common/info-hint";
import { DetailRows } from "@/components/common/detail-rows";
import { RecordDetailList } from "@/components/common/expandable-record-table";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { MarketWalletRenewalCard } from "@/components/dashboard/market-wallet-renewal-card";
import { MarketServiceDisputeControl } from "@/components/dashboard/market-service-dispute-control";
import { ApiError } from "@/lib/api";
import { IdleRelease } from "./idle-release";
import { knownReclaimReason } from "@/lib/online-client-market";
import { reclaimComingText } from "./seller-record";
import { ClientReclaimResult } from "@/components/market/client-reclaim-result";
import { clientReclaimBannerKey, getOnlineLease, type OnlineLease } from "@/lib/online-client-market";
import { leaseSeller } from "@/lib/seller-contact";
import { outageDuration } from "@/lib/client-checkout";
import { clientRentalLabel, getClientRentalDetail, CLIENT_RENTAL_MONEY_FIELDS,
  type ClientRentalRecord, type ClientRentalDetail } from "@/lib/client-rentals";
import { rentalAuditMessagesEn } from "@/lib/client-rental-audit-messages";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import { formatUsdMoney } from "@/lib/market-money";
import type { MessageKey } from "@/lib/i18n";
import { CLIENT_MARKET_POLL_MS, endReasonText, leaseChangeText } from "./host-utils";
import { preloadOnIntent } from "@/components/common/lazy-module";
import type { ClientAfterTrialTarget } from "./client-after-trial-dialog";
import { ClientAfterTrialDialog, preloadAfterTrial, preloadTermination } from "./lazy-dialogs";
import { ClientEgressLine, useBilledTime } from "./online-shop";
import { ClientAiReachStatus } from "./client-ai-reach";

export function RentalDetail({ id, refreshKey, onChanged, onTerminationOpen, onForbidden, beforeChat }: {
  id: string; refreshKey: string; onChanged: () => void; onTerminationOpen: (id: string) => void; onForbidden: (error: ApiError) => void;
  beforeChat?: () => void;
}) {
  const { locale, t } = useLocaleText();
  const { openChat } = useClientChat();
  const [detail, setDetail] = React.useState<ClientRentalDetail | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState(false);
  const request = React.useRef<AbortController | null>(null);
  const latest = React.useRef(detail); latest.current = detail;
  const load = React.useCallback(async (kind: "initial" | "refresh" | "periods" | "events" = "initial") => {
    request.current?.abort(); const controller = new AbortController(); request.current = controller;
    setBusy(true); setError(false);
    const previous = latest.current;
    try {
      const next = await getClientRentalDetail(id, kind === "periods" ? { periodCursor: previous?.periodsNextCursor ?? undefined } : kind === "events" ? { eventCursor: previous?.eventsNextCursor ?? undefined } : {}, controller.signal);
      if (controller.signal.aborted) return;
      setDetail(current => {
        if (!current || kind === "initial") return next;
        if (kind === "periods") return { ...next, periods: [...current.periods, ...next.periods.filter(p => !current.periods.some(old => old.id === p.id))], events: current.events, eventsNextCursor: current.eventsNextCursor };
        if (kind === "events") return { ...next, events: [...current.events, ...next.events.filter(e => !current.events.some(old => old.id === e.id))], periods: current.periods, periodsNextCursor: current.periodsNextCursor };
        return { ...next,
          periods: [...next.periods, ...current.periods.filter(p => !next.periods.some(head => head.id === p.id))],
          periodsNextCursor: current.periods.length > next.periods.length ? current.periodsNextCursor : next.periodsNextCursor,
          events: [...next.events, ...current.events.filter(e => !next.events.some(head => head.id === e.id))],
          eventsNextCursor: current.events.length > next.events.length ? current.eventsNextCursor : next.eventsNextCursor,
        };
      });
    } catch (cause) {
      if (controller.signal.aborted) return;
      setError(true);
      if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403 || cause.status === 404)) { setDetail(null); onForbidden(cause); }
    } finally { if (request.current === controller) { request.current = null; setBusy(false); } }
  }, [id, onForbidden]);
  React.useEffect(() => { void load("refresh"); return () => request.current?.abort(); }, [load, refreshKey]);
  const opening = detail?.record.status === "opening";
  const live = detail?.record.group === "current";
  React.useEffect(() => {
    if (!live) return;
    const poll = () => { if (!request.current && document.visibilityState === "visible") void load("refresh"); };
    const timer = window.setInterval(poll, opening ? 5000 : CLIENT_MARKET_POLL_MS);
    document.addEventListener("visibilitychange", poll);
    return () => { clearInterval(timer); document.removeEventListener("visibilitychange", poll); };
  }, [opening, live, load]);
  const changed = React.useCallback(() => { void load("refresh"); onChanged(); }, [load, onChanged]);
  const row = detail?.record;
  // The audit record's installationId identifies the lease. Chat needs the physical Client.
  const leaseId = row?.installationId;
  const [lease, setLease] = React.useState<OnlineLease | null>();
  React.useEffect(() => {
    if (!leaseId) return;
    const controller = new AbortController();
    void getOnlineLease(leaseId, controller.signal).catch(() => null).then(value => {
      if (!controller.signal.aborted) setLease(value);
    });
    return () => controller.abort();
  }, [leaseId, row?.endedAt, refreshKey]);
  const seller = leaseSeller(lease);
  const chatId = lease?.installationId ?? leaseId;
  const rental = detail?.rental;
  const moves = useWorkspaceMoves([], rental?.leaseId);
  const moved = moves.data.moves.find(m => m.oldLeaseId === rental?.leaseId && !m.backup && m.state === "completed");
  // A backup taken halfway would carry logins that are about to change machines.
  const moving = moves.data.moves.some(m => pendingMove(m) && [m.oldLeaseId, m.newLeaseId].includes(rental?.leaseId ?? ""));
  const paused = rental?.contractStatus === "suspended";
  const outage = paused ? null : rental?.outage;
  const change = leaseChangeText(rental?.change, locale, t, "buyer", outage?.exitFree);
  const [afterTrial, setAfterTrial] = React.useState<ClientAfterTrialTarget | null>(null);
  const billedTime = useBilledTime();
  const reason = knownReclaimReason(rental?.reclaimReason);
  const coming = rental ? reclaimComingText(rental, row?.periodEnd ? Date.parse(row.periodEnd) / 1000 : null, locale, t) : "";
  const money = (value: string) => formatWalletUnits(value, "$", locale);
  const date = (value: string | null) => value ? new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(value)) : "—";
  const price = (record: ClientRentalRecord) =>
    record.cyclePriceMinor !== null
      ? t("rentalAudit.monthlyPrice", { price: formatUsdMoney(record.cyclePriceMinor, locale) })
      : record.dailyRateMinor !== null
        ? t("rentalAudit.dailyPrice", { price: formatUsdMoney(record.dailyRateMinor, locale) })
        : record.pricingModel === "free"
          ? t("shareMarket.free")
          : "—";
  // The trial-only choice can still change while the trial runs and nothing was paid.
  const trialChoice = !!row && !!rental && !!row.contractId && row.group === "current" && !rental.reclaimEffectiveAt
    && (row.cyclePriceMinor ?? 0) > 0 && (row.trialSecondsRemaining ?? 0) > 0
    && ["pending_activation", "trialing"].includes(rental.contractStatus || row.contractStatus || "") && !!rental.afterTrial;
  const changeTrial = trialChoice ? () => setAfterTrial({
    contractId: row.contractId!, name: rental.title || clientRentalLabel(row), to: rental.afterTrial === "end" ? "continue" : "end",
    price: formatUsdMoney(row.cyclePriceMinor!, locale), trialSecondsRemaining: row.trialSecondsRemaining ?? 0,
  }) : undefined;
  return (
    <div className="grid min-w-0 gap-3" data-testid="client-rental-detail">
      {busy ? (
        <p role="status" className="text-sm text-muted-foreground">
          {t("common.loading")}
        </p>
      ) : null}
      {error ? (
        <div role="alert" className="text-sm text-destructive">
          {t("clientRentals.detailError")}
          <Button variant="ghost" size="sm" onPress={() => void load()}>
            {t("common.retry")}
          </Button>
        </div>
      ) : null}
      {detail && row ? (
        <>
          <p className="break-all text-sm font-semibold">{clientRentalLabel(row)}</p>
          <MaintenanceLine plan={rental?.maintenance} />
          {change && (
            <p role="status" className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm leading-5 text-amber-950">
              {change}
            </p>
          )}
          {outage?.startedAt != null && (
            <div role="status" className="grid min-w-0 gap-1 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm leading-5 text-amber-950">
              <p>{t("clientMarket.outage.since", {
                time: date(new Date(outage.startedAt * 1000).toISOString()),
                duration: outageDuration(outage.continuousSeconds, locale),
              })}</p>
              {rental?.contractStatus === "trialing" ? <p>{t("clientMarket.outage.trialPaused")}</p>
                : rental?.contractId && <p>{rental.outageUnchargedSeconds
                  ? t("clientMarket.outage.uncharged", { duration: outageDuration(rental.outageUnchargedSeconds, locale) })
                  : t("clientMarket.outage.pending")}</p>}
            </div>
          )}
          {row.status === "activation_failed" && <p role="status">{t("lease.activationFailed")}</p>}
          {moved && <p className="break-all text-sm font-medium">{t("workspace.move.old", { new: moved.new })}</p>}
          {!paused && !moved && !moving && (change || outage?.exitFree || (rental?.reclaimMode !== "idle" && rental?.reclaimEffectiveAt)) && <MoveHint />}
          {rental && <LeaseExpiry key={rental.priceChange?.version} drawer
            lease={{ ...rental, paidThrough: row.periodEnd ? Date.parse(row.periodEnd) / 1000 : null }} moved={!!moved || moving} hint={!change && !outage?.exitFree && !rental.reclaimEffectiveAt} onChanged={changed}
            continueTrial={rental.afterTrial === "end" ? changeTrial : undefined} />}
          {rental && <IdleRelease lease={rental} onChanged={changed} />}
          {rental?.reclaimEffectiveAt && rental.reclaimMode !== "idle" ? (
            <div role="status" className="flex gap-2.5 rounded-xl border border-amber-200 bg-amber-50 px-3 py-2.5 text-sm leading-6 text-amber-950">
              <TriangleAlert aria-hidden className="mt-1 size-4 shrink-0 text-amber-600" />
              <p className="min-w-0">
                {t(clientReclaimBannerKey(rental.reclaimEffectiveAt, row.periodEnd ? Date.parse(row.periodEnd) / 1000 : null), { date: date(new Date(rental.reclaimEffectiveAt * 1000).toISOString()) })}
                {reason ? ` ${t("clientMarket.mine.reclaimReason", { reason: t(`clientMarket.reclaim.reason.${reason}`) })}` : ""}
                {coming ? ` ${coming}` : ""}
                {rental.reclaimNote ? <span className="mt-1 block whitespace-pre-wrap break-words text-amber-900">{t("clientMarket.mine.reclaimNote", { note: rental.reclaimNote })}</span> : null}
              </p>
            </div>
          ) : null}
          {rental && <div className="grid gap-3 rounded-lg border border-border p-3 text-sm">
            {rental.migrationRequired && <p>{t("lease.migrationHelp")}</p>}
            {opening && <p role="status">{t("lease.provisioning", { time: date(new Date(rental.activationDeadline
              ? rental.activationDeadline * 1000 : Date.parse(row.createdAt) + 600000).toISOString()) })}</p>}
            {rental.egressIp || rental.country ? (
              <div className="grid gap-1">
                <span className="text-xs text-muted-foreground">{t("clientRentals.egress")}</span>
                <ClientEgressLine listing={{ country: rental.country ?? row.countryCode, egressIp: rental.egressIp ?? null }} emphasize />
                {rental.egressDiffers ? <span className="text-xs text-amber-800">{t("clientRentals.egressDiffers")}</span> : null}
              </div>
            ) : null}
            <ClientAiReachStatus reach={rental.aiReach} mode="detail" />
            <RecordDetailList
              items={[
                { label: t("rentalAudit.status"), value: t(row.status === "free" ? "shareMarket.free" : `rentalAudit.status.${row.status}`) },
                { label: t("rentalAudit.price"), value: price(row) },
                { label: t("account.market.col.term"), value: date(rental.endingAt ? new Date(rental.endingAt * 1000).toISOString() : row.periodEnd || row.expiresAt) },
                ...(billedTime(rental) ? [{ label: t("clientRentals.billedHours"), value: billedTime(rental) }] : []),
                ...(trialChoice ? [{
                  label: t("clientMarket.mine.afterTrial"),
                  value: <button type="button" className="rounded text-left font-medium text-accent hover:underline focus-visible:outline-none focus-visible:ring-inset focus-visible:ring-2 focus-visible:ring-accent" {...preloadOnIntent(preloadAfterTrial)} onClick={changeTrial}>
                    {t(rental.afterTrial === "end" ? "clientMarket.mine.afterTrialEnd" : "clientMarket.mine.afterTrialContinue")}
                    <span className="ml-1 text-xs font-normal text-muted-foreground">· {t("clientMarket.mine.change")}</span>
                  </button>,
                }] : []),
              ]}
            />
            {!paused && rental.clientUrl && row.activatedAt && <>
              <p className="break-all"><span className="text-muted-foreground">{t("clientMarket.shop.address")} · </span>{rental.clientUrl}</p>
              <p className="text-xs leading-5 text-muted-foreground">{t("workspace.setup")}</p>
            </>}
            {rental.holdStatus && <p className="text-xs text-muted-foreground">{t(`lease.hold.${rental.holdStatus}`)}</p>}
            <LeaseActions id={rental.leaseId} moved={!!moved} showConsole={!paused && !moved} interrupted={outage?.startedAt != null}
              upgradeTarget={rental.canUpgrade ? clientRentalLabel(row) : undefined}
              active={row.canOpen !== false && !!row.activatedAt && !row.endedAt} canEnd={!row.endedAt} onChanged={changed} />
          </div>}
          {!rental ? (
            <RecordDetailList
              items={[
                { label: t("rentalAudit.status"), value: t(row.status === "free" ? "shareMarket.free" : `rentalAudit.status.${row.status}`) },
                { label: t("account.market.col.provider"), value: <span className="inline-flex flex-wrap items-center gap-x-1.5">{row.providerEmail || "—"}<ViolationBadge count={row.violations30d} /></span> },
                { label: t("rentalAudit.price"), value: price(row) },
                { label: t("rentalAudit.ended"), value: date(row.endedAt) },
              ]}
            />
          ) : null}
          {row.group === "history" && row.attention !== "none" ? (
            <p className="text-xs text-amber-800">{t("clientRentals.followup")}</p>
          ) : null}
          {detail.settlement ? (
            <section className="grid gap-2 rounded-lg border border-border p-3">
              <h5 className="text-sm font-medium">{t("clientRentals.settlement")}</h5>
              <RecordDetailList
                items={[
                  { label: t("clientRentals.reason"), value: row.idleDays ? t("clientMarket.idle.ended", { days: row.idleDays }) : endReasonText(detail.settlement.reason, detail.settlement.changeWaiver, locale, t) },
                  {
                    label: t("clientRentals.responsibility"),
                    value: t(
                      detail.settlement.responsibility === "buyer"
                        ? "clientRentals.responsibility.buyer"
                        : detail.settlement.responsibility === "undetermined"
                          ? "clientRentals.responsibility.undetermined"
                          : "clientRentals.responsibility.provider",
                    ),
                  },
                  ...(detail.settlement.reclaimCompensation ? [
                    { label: t("rentalAudit.returnedUnits"), value: money(detail.settlement.returnedUnits) },
                    { label: t("clientTermination.reclaim.amount"), value: money(detail.settlement.reclaimCompensation.paidUnits) },
                  ] : [
                    { label: t("rentalAudit.held"), value: money(detail.settlement.heldUnits) },
                    { label: t("rentalAudit.returnedUnits"), value: money(detail.settlement.returnedUnits) },
                    { label: t("rentalAudit.compensationUnits"), value: money(detail.settlement.compensationUnits) },
                  ]),
                ]}
              />
              {row.terminationId ? (
                <ClientReclaimResult terminationId={row.terminationId} value={detail.settlement.reclaimCompensation}
                  note={detail.settlement.claim} buyer onChanged={changed} />
              ) : null}
              {row.terminationId ? (
                <Button
                  variant="outline"
                  size="sm"
                  className="justify-self-start"
                  {...preloadOnIntent(preloadTermination)} onPress={() => onTerminationOpen(row.terminationId!)}
                >
                  {t("clientRentals.discussion")}
                </Button>
              ) : null}
            </section>
          ) : null}
          {rental && row.group === "current" ? (
            <DetailRows>
              {row.cyclePriceMinor != null && row.contractId && !rental.reclaimEffectiveAt && (!rental.priceChange || paused) && !(trialChoice && rental.afterTrial === "end") ? (
                <MarketWalletRenewalCard
                  contractId={row.contractId}
                  refreshKey={JSON.stringify([
                    row.contractStatus,
                    row.renewalPolicy,
                    row.periodEnd,
                    row.trialSecondsRemaining,
                  ])}
                  onChanged={changed}
                />
              ) : null}
              {rental.canDispute && rental.contractId ? (
                <MarketServiceDisputeControl
                  contractId={rental.contractId}
                  initiallyOpen={rental.openDispute}
                  onChanged={changed}
                />
              ) : null}
            </DetailRows>
          ) : null}
          <details className="group min-w-0 rounded-lg border border-border">
            <summary className="flex min-h-9 cursor-pointer list-none items-center justify-between gap-3 px-3 text-sm font-medium focus-visible:outline-none focus-visible:ring-inset focus-visible:ring-2 focus-visible:ring-accent [&::-webkit-details-marker]:hidden">
              {t("clientRentals.ledger")}
              <ChevronDown aria-hidden className="size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-180 motion-reduce:transition-none" />
            </summary>
            <div className="grid gap-3 border-t border-border p-3">
              <RecordDetailList
                items={[
                  { label: t("clientRentals.recordId"), value: <span className="break-all">{row.id}</span> },
                  { label: t("online.clientColumn"), value: <span className="break-all">{clientRentalLabel(row)}</span> },
                  { label: t("account.market.col.provider"), value: <span className="inline-flex flex-wrap items-center gap-x-1.5">{row.providerEmail || "—"}<ViolationBadge count={row.violations30d} /></span> },
                  { label: t("rentalAudit.created"), value: date(row.createdAt) },
                  { label: t("rentalAudit.activated"), value: date(row.activatedAt) },
                  { label: t("rentalAudit.ended"), value: date(row.endedAt) },
                  { label: t("rentalAudit.cleanupAt"), value: date(row.cleanupConfirmedAt) },
                  { label: t("rentalAudit.attention"), value: t(`rentalAudit.attention.${row.attention}`) },
                  { label: t("clientRentals.cleanup"), value: t(`rentalAudit.cleanup.${row.cleanupStatus}`) },
                ]}
              />
              {row.trialSecondsRemaining !== null ? (
                <p className="text-xs text-muted-foreground">
                  {t("clientRentals.trial", {
                    used: detail.trialConsumedSeconds,
                    remaining: row.trialSecondsRemaining,
                  })}
                  {trialChoice && <span className="block">{t("workspace.trialStart")}</span>}
                </p>
              ) : null}
              <section className="grid gap-2">
                <div className="flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
                  <span>{t("rentalAudit.money")}</span>
                  <InfoHint>{t("clientRentals.financialHelp")}</InfoHint>
                </div>
                {row.money ? (
                  <RecordDetailList
                    items={CLIENT_RENTAL_MONEY_FIELDS.filter((key) => key !== "refundedUnits" || row.money![key] !== "0").map((key) => ({
                      label: t(key === "netUnits" ? "clientRentals.netUnits" : `rentalAudit.${key}`),
                      value: money(row.money![key]),
                    }))}
                  />
                ) : (
                  <p className="text-xs text-muted-foreground">{t("rentalAudit.moneyUnavailable")}</p>
                )}
              </section>
              <div className="grid gap-2 text-xs">
                <strong className="text-sm font-medium">{t("rentalAudit.periods")}</strong>
                {detail.periods.length ? (
                  detail.periods.map((p) => (
                    <div key={p.id} className="grid gap-1 border-t border-border pt-2">
                      <strong>{t("rentalAudit.period", { sequence: p.sequence })}</strong>
                      <span>
                        {date(p.startedAt)} → {date(p.endedAt)}
                      </span>
                      <span>
                        {t("clientRentals.periodAmount", {
                          amount: money(p.amountUnits),
                          returned: money(p.returnedUnits),
                        })}
                      </span>
                    </div>
                  ))
                ) : (
                  <p className="text-muted-foreground">{t("rentalAudit.noPeriods")}</p>
                )}
                {detail.periodsNextCursor !== null ? (
                  <Button size="sm" variant="ghost" isDisabled={busy} onPress={() => void load("periods")}>
                    {t("rentalAudit.morePeriods")}
                  </Button>
                ) : null}
              </div>
              <div className="grid gap-2 text-xs">
                <strong className="text-sm font-medium">{t("rentalAudit.events")}</strong>
                <ol className="grid gap-2">
                  {detail.events.map((event) => {
                    const key = `rentalAudit.event.${event.action}`;
                    return (
                      <li key={event.id} className="grid min-w-0 gap-1 border-t border-border pt-2">
                        <span>
                          {date(event.createdAt)} ·{" "}
                          {t((key in rentalAuditMessagesEn ? key : "rentalAudit.event.updated") as MessageKey)}
                          {(event.occurrences ?? 0) > 1 && ` ×${event.occurrences}`}
                        </span>
                        {event.note ? (
                          <p className="whitespace-pre-wrap break-words text-muted-foreground">{event.note}</p>
                        ) : null}
                      </li>
                    );
                  })}
                </ol>
                {detail.eventsNextCursor ? (
                  <Button size="sm" variant="ghost" isDisabled={busy} onPress={() => void load("events")}>
                    {t("rentalAudit.moreEvents")}
                  </Button>
                ) : null}
              </div>
            </div>
          </details>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-xs text-muted-foreground">
              {t(row.provenance === "historical_record" ? "rentalAudit.historical" : "rentalAudit.snapshot")}
            </p>
            {seller ? <ProviderContactButton seller={seller} beforeChat={beforeChat} /> : chatId && lease !== undefined ? (
              <Button size="sm" variant="ghost" className="h-9 !outline-offset-[-2px]" onPress={() => {
                beforeChat?.();
                void openChat(chatId);
              }}>
                <MessageCircle aria-hidden className="h-4 w-4" />
                {t("clientTermination.chat")}
              </Button>
            ) : null}
          </div>
          {afterTrial && <ClientAfterTrialDialog target={afterTrial} onClose={() => setAfterTrial(null)} onChanged={changed} />}
        </>
      ) : null}
    </div>
  );
}
