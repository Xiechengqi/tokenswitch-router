"use client";
import { MaintenanceLine } from "@/components/market/maintenance";
import { useWords } from "@/components/market/token/common";
import Link from "next/link";
// Shared rental card for Client → Mine and the installation-specific dialog.
import { canEnter, workspaceChanged, workspaceEntry, workspaceStep, workspaceWindow } from "@/lib/client-workspace";
import { bindVisibleInterval } from "@/lib/visible-interval";
import { useDashboardData } from "../dashboard-data";
import { preloadOnIntent } from "@/components/common/lazy-module";
import { ShareConnectDialog, preloadShareConnect, preloadConnectionTests } from "../lazy-share-connect";
import { ClientAfterTrialDialog, RentalDetailDrawer, preloadAfterTrial, preloadRentalDrawer } from "./lazy-dialogs";
import type { ClientRentalSummary } from "@/lib/client-rentals";
import { clientTerminationHref } from "@/lib/client-termination";
import type { DashboardClient, ShareView } from "@/lib/types";
import { shareOperationalSummary } from "../operational-status";
import { canConnectShare } from "@/lib/share-onboarding";
import { offline, useRentalDrawer, type useRentedWorkspaces } from "./use-rented-workspaces";
import * as React from "react";
import { Button, toast } from "@heroui/react";
import { Check, Copy, ExternalLink, Loader2, Settings2, TriangleAlert } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { ProviderContactButton } from "@/components/common/provider-contacts";
import { leaseSeller } from "@/lib/seller-contact";
import { useClientConsole } from "@/components/dashboard/client-console";
import { ClientConsoleIcon } from "../client-console/client-console-icon";
import { MarketShareCardMetric, MARKET_SHARE_CARD_GRID_CLASS } from "../share-market/card-metric";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { outageDuration, trialDuration } from "@/lib/client-checkout";
import { formatUsdMoney } from "@/lib/market-money";
import { IdleRelease } from "./idle-release";
import { knownReclaimReason } from "@/lib/online-client-market";
import { reclaimComingText } from "./seller-record";
import { clientDisplayName, clientLeaseTerm, clientLeaseTermText, clientReclaimBannerKey, getCurrentOnlineLeases, type OnlineLease } from "@/lib/online-client-market";
import { cn } from "@/lib/utils";
import type { ClientAfterTrialTarget } from "./client-after-trial-dialog";
import { CLIENT_MARKET_POLL_MS, leaseChangeText } from "./host-utils";
import { LeaseActions } from "./lease-actions";
import { MoveHint, useMoveCard, useWorkspaceMoves } from "./workspace-move";
import { LeaseExpiry } from "./lease-expiry";
import { ClientEgressLine } from "./online-shop";
import { ClientAiReachStatus } from "./client-ai-reach";

const focusRing = "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary";

function inTrial(lease: OnlineLease) {
  return (
    !!lease.contractId &&
    !lease.paidStarted &&
    (lease.trialSecondsRemaining ?? 0) > 0 &&
    lease.cyclePriceMinor > 0 &&
    ["pending_activation", "trialing"].includes(lease.contractStatus || "")
  );
}

type RentalsProps = {
  onEnter?: () => void;
  revision: number;
  /** A rental the buyer just ordered: highlighted and scrolled into view. */
  highlightId: string | null;
  onTerminationOpen: (id: string) => void;
  /** Only this Client's rental, for the board's "My rental" dialog. */
  installationId?: string;
  /** Called with each read, so a scoped caller can tell "none" from "loading". */
  onLoaded?: (count: number | null) => void;
};

export function MyClientRentals(props: RentalsProps) {
  const { session } = useAuth();
  const actor = session?.authenticated ? session.user?.id : undefined;
  return actor ? <Rentals key={actor} {...props} /> : null;
}

type Connect = (share: ShareView, test?: boolean) => void;

export function useWorkspaceConnect(rows: OnlineLease[]) {
  const { data } = useDashboardData();
  const clients = new Map(data?.clients.map(client => [client.installation.id, client]));
  const shares = (data?.shares ?? []).filter(s => canConnectShare(s) && rows.some(row => row.shareIds?.includes(s.shareId)));
  const [target, setTarget] = React.useState<{ id: string; test?: boolean }>();
  const share = shares.find(s => s.shareId === target?.id);
  const connect: Connect = (item, test) => setTarget({ id: item.shareId, test });
  const dialog = share && <ShareConnectDialog share={share} open initialTab={target?.test ? "test" : "setup"}
    clientLeaseId={rows.find(row => row.shareIds?.includes(share.shareId))?.leaseId}
    onOpenChange={open => { if (!open) setTarget(undefined); }} />;
  return { clients, shares, connect, dialog };
}

function Rentals({ onEnter, revision, highlightId, onTerminationOpen, installationId, onLoaded }: RentalsProps) {
  const { t } = useLocaleText();
  const [error, setError] = React.useState(false);
  const [all, setLeases] = React.useState<OnlineLease[] | null>(null);
  const leases = all?.filter(l => !installationId || l.installationId === installationId);
  const moves = useWorkspaceMoves(all ?? []);
  const { openConsole } = useClientConsole();
  const { clients, shares, connect, dialog } = useWorkspaceConnect(leases ?? []);
  const settingUp = leases?.some(lease => lease.setup && !lease.setup.called);
  const [local, bump] = React.useReducer((n: number) => n + 1, 0);
  const [afterTrial, setAfterTrial] = React.useState<ClientAfterTrialTarget | null>(null);
  const onLoadedRef = React.useRef(onLoaded);
  onLoadedRef.current = onLoaded;
  React.useEffect(() => {
    const control = new AbortController();
    const read = () =>
      void getCurrentOnlineLeases(control.signal)
        .then((value) => {
          if (control.signal.aborted) return;
          const next = value.leases.filter(
            (lease) => lease.releasedAt == null && (!installationId || lease.installationId === installationId),
          );
          setError(false);
          setLeases(value.leases.filter(l => l.releasedAt == null));
          onLoadedRef.current?.(next.length);
        })
        .catch(() => { if (!control.signal.aborted) { setError(true); onLoadedRef.current?.(null); } });
    const stop = bindVisibleInterval(read, settingUp ? 5000 : CLIENT_MARKET_POLL_MS);
    window.addEventListener(workspaceChanged, bump);
    return () => {
      control.abort();
      stop();
      window.removeEventListener(workspaceChanged, bump);
    };
  }, [revision, local, installationId, settingUp]);
  const scrolled = React.useRef<string | null>(null);
  React.useEffect(() => {
    if (!highlightId || scrolled.current === highlightId) return;
    const card = document.getElementById(`my-client-${highlightId}`);
    if (!card) return;
    scrolled.current = highlightId;
    card.scrollIntoView({ block: "nearest", behavior: "smooth" });
    card.focus({ preventScroll: true });
  }, [highlightId, leases]);
  if (error) return <p role="alert">{t("clientRentals.error")} <Button onPress={bump}>{t("common.retry")}</Button></p>;
  if (!leases) return <p role="status">{t("common.loading")}</p>;
  if (!leases.length) return null;
  return (
    <section className="grid min-w-0 gap-2" aria-labelledby="my-clients-title">
      <h3 id="my-clients-title" className="shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500">
        {t("clientMarket.mine.title")}
        <span className="ml-1.5 tabular-nums text-slate-400">{leases.length}</span>
      </h3>
      <div className={installationId ? "grid min-w-0 grid-cols-1 gap-3" : MARKET_SHARE_CARD_GRID_CLASS}>
        {leases.map((lease) => (
          <RentalCard
            key={lease.leaseId}
            lease={lease}
            moves={moves}
            openConsole={openConsole}
            disconnected={offline(lease, clients)}
            shares={shares}
            connect={connect}
            onEnter={onEnter}
            highlighted={lease.leaseId === highlightId}
            onChanged={bump}
            onAfterTrial={setAfterTrial}
            onTerminationOpen={onTerminationOpen}
          />
        ))}
      </div>
      {afterTrial && <ClientAfterTrialDialog target={afterTrial} onClose={() => setAfterTrial(null)} onChanged={bump} />}
      {dialog}
    </section>
  );
}

function RentalCard({
  onEnter, board, lease, moves, openConsole, disconnected, shares, connect,
  highlighted,
  onChanged,
  onAfterTrial,
  onTerminationOpen,
}: {
  lease: OnlineLease;
  moves: ReturnType<typeof useWorkspaceMoves>;
  onEnter?: () => void;
  board?: { attention?: ClientRentalSummary["attention"]; manage: () => void };
  openConsole: ReturnType<typeof useClientConsole>["openConsole"];
  disconnected: boolean;
  shares: ShareView[];
  connect: Connect;
  highlighted: boolean;
  onChanged: () => void;
  onAfterTrial: (target: ClientAfterTrialTarget) => void;
  onTerminationOpen: (id: string) => void;
}) {
  const { locale, t } = useLocaleText();
  const w = useWords();
  const move = useMoveCard(lease, moves);
  const step = move.blocked ? undefined : workspaceStep(lease, disconnected);
  const called = lease.setup?.called;
  const previous = React.useRef(called);
  React.useEffect(() => {
    if (previous.current === false && called) toast.success(t("workspace.connected"));
    previous.current = called;
  }, [called, t]);
  const items = (lease.shareIds ?? []).flatMap(id => shares.find(s => s.shareId === id && canConnectShare(s)) ?? []);
  const name = clientDisplayName({ title: lease.title, label: lease.alias });
  const ready = !move.blocked && canEnter(lease);
  const online = items.filter((s) => s.isOnline && s.shareStatus === "active");
  const selling = online.find((s) => lease.tokenShareIds?.includes(s.shareId));
  const target = selling ?? online[0];
  const active = lease.state === "active";
  const starting = lease.state === "starting";
  // Anything else (ending, cleaning) is on its way out.
  const leaving = !active && !starting;
  const idleNotice = lease.reclaimMode === "idle";
  const reclaimAt = leaving || idleNotice ? null : lease.reclaimEffectiveAt ?? null;
  const reason = knownReclaimReason(lease?.reclaimReason);
  const coming = reclaimComingText(lease, lease.paidThrough, locale, t);
  const trial = inTrial(lease);
  const trialOnly = trial && lease.afterTrial === "end";
  const paused = lease.contractStatus === "suspended";
  const consoleDown = active && !paused && lease.consoleUnreachable;
  const outage = active && !paused && lease.outage?.startedAt != null ? lease.outage : null;
  const date = (sec: number | null | undefined) =>
    sec ? new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(sec * 1000)) : "";
  const status = lease.releasedAt != null
    ? t(lease.activatedAt ? "lease.ended" : "workspace.failed")
    : paused ? t("lease.unavailable")
    : consoleDown ? t(lease.paidStarted ? "clientMarket.outage.consolePaid" : "clientMarket.outage.console")
    : outage ? t(trial ? "clientMarket.outage.trial" : outage.continuousSeconds >= 3600 ? "clientMarket.outage.down" : "clientMarket.outage.recent", {
      duration: outageDuration(outage.continuousSeconds, locale),
    })
    : move.moved ? t("clientMarket.mine.status.active")
    : disconnected && active ? t("workspace.offline")
    : active && !ready && !move.blocked ? t("lease.unavailable")
    : reclaimAt
    ? t("clientMarket.mine.status.reclaim", { date: date(reclaimAt) })
    : starting
      ? t("clientMarket.mine.status.starting")
      : leaving
        ? t("clientMarket.mine.status.ending")
        : trialOnly
          ? t("clientMarket.mine.status.trialOnly", { duration: trialDuration(lease.trialSecondsRemaining ?? 0, locale) })
          : trial
            ? t("clientMarket.mine.status.trial", { duration: trialDuration(lease.trialSecondsRemaining ?? 0, locale) })
            : t("clientMarket.mine.status.active");
  const change = leaseChangeText(lease.change, locale, t, "buyer", lease.outage?.exitFree);
  const tone = change || consoleDown || outage || idleNotice || reclaimAt || leaving || (active && ((!ready && !move.blocked) || disconnected)) ? "attention" : starting ? "pending" : "good";
  // The status line already shows the trial time left and that a rental is ending.
  const leaseTerm = clientLeaseTerm(lease);
  const term = leaseTerm?.labelKey === "clientMarket.term.trial" || leaseTerm?.labelKey === "clientMarket.term.ending"
    ? ""
    : clientLeaseTermText(leaseTerm, t, date, (seconds) => trialDuration(seconds, locale));
  const price = lease.cyclePriceMinor > 0 ? formatUsdMoney(lease.cyclePriceMinor, locale) : t("online.free");
  const showAfterTrial = trial && !reclaimAt && !!lease.contractId;
  const changeTrial = () => onAfterTrial({
    contractId: lease.contractId!, name, price, to: trialOnly ? "continue" : "end",
    trialSecondsRemaining: lease.trialSecondsRemaining ?? 0,
  });
  return (
    <article
      id={`my-client-${lease.leaseId}`}
      tabIndex={-1}
      aria-label={name}
      className={cn(
        "grid min-w-0 scroll-mt-20 content-start gap-2.5 rounded-xl border bg-white p-3 shadow-sm outline-none",
        board && "flex flex-col scroll-mb-40 gap-3 p-4",
        highlighted
          ? "border-primary ring-2 ring-inset ring-primary/20"
          : tone === "attention"
            ? "border-amber-300 ring-1 ring-amber-200"
            : "border-slate-200",
      )}
    >
      <header className="flex min-w-0 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          {tone === "pending" ? (
            <Loader2 className="size-3 shrink-0 animate-spin text-slate-400 motion-reduce:animate-none" aria-hidden />
          ) : (
            <span className={cn("h-2 w-2 shrink-0 rounded-full", tone === "attention" ? "bg-amber-500" : "bg-emerald-500")} aria-hidden />
          )}
          <strong className="min-w-0 truncate text-sm font-semibold text-foreground" title={name}>{name}</strong>
        </div>
        <strong className="shrink-0 whitespace-nowrap text-[13px] font-semibold tabular-nums text-slate-900">
          {price}
          {lease.cyclePriceMinor > 0 ? <span className="text-[11px] font-normal text-muted-foreground">{t("online.perMonth")}</span> : null}
        </strong>
      </header>
      {!paused && move.panel}
      {step && <WorkspaceSetup step={step} share={items[0]} connect={connect}
        add={move.actions(() => { onEnter?.(); openConsole(workspaceWindow(lease, true)); })} />}
      <MaintenanceLine plan={lease.maintenance} />

      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <EgressIp lease={lease} />
        {/* The notice below already says why a paused rental is closed. */}
        {paused && lease.suspensionEndsAt ? null : <p className={cn(
          "rounded-md px-2 py-1 text-[11px] font-medium leading-4",
          tone === "attention" ? "bg-amber-50 text-amber-900" : tone === "pending"
            ? "bg-slate-100 text-slate-700" : "bg-emerald-50 text-emerald-800",
        )}>
          {status}
        </p>}
      </div>
      {consoleDown && trial && <p className="text-xs text-amber-800">{t("clientMarket.outage.trialPaused")}</p>}
      {change ? (
        <p role="status" className="min-w-0 text-xs leading-5 text-amber-800">{change}</p>
      ) : outage && lease.paidStarted && !reclaimAt && (
        <p className="min-w-0 text-xs leading-5 text-amber-800">
          {outage.exitFree ? t("clientMarket.outage.free") : t(consoleDown ? "clientMarket.outage.waitExit" : "clientMarket.outage.wait", {
            duration: outageDuration(outage.waitSeconds, locale, true),
          })}
        </p>
      )}
      {!paused && !move.blocked && (change || outage?.exitFree || reclaimAt) && <MoveHint />}
      <LeaseExpiry key={lease.priceChange?.version} lease={lease} moved={move.blocked} hint={!change && !outage?.exitFree && !reclaimAt} onChanged={onChanged} continueTrial={trialOnly && showAfterTrial ? changeTrial : undefined} />
      <ClientAiReachStatus reach={lease.aiReach} />
      {ready && target && (
        <Link href={"/token-market/?view=selling&share=" + encodeURIComponent(target.shareId)}
          className={cn("justify-self-start rounded text-xs leading-5 text-sky-800 underline underline-offset-2 hover:text-sky-950", focusRing)}>
          {selling ? w("正在 Token 市场卖", "Selling on the Token Market")
            : w("把用不完的额度按用量卖掉", "Sell your unused quota by usage")}
        </Link>
      )}

      {active && <IdleRelease lease={lease} onChanged={onChanged} />}
      {lease.endReason === "idle" && lease.idleDays ? (
        <p className="text-xs text-slate-700">{t("clientMarket.idle.ended", { days: lease.idleDays })}</p>
      ) : lease.endReason === "unused" ? (
        <p className="text-xs text-slate-700">{t("clientMarket.endReason.unused")}</p>
      ) : reclaimAt || lease.reclaimed ? (
        <div role="status" className="flex gap-2 rounded-lg border border-amber-200 bg-amber-50 px-2.5 py-2 text-[11px] leading-5 text-amber-950">
          <TriangleAlert className="mt-0.5 size-3.5 shrink-0 text-amber-600" aria-hidden />
          <p className="min-w-0">
            {reclaimAt ? t(clientReclaimBannerKey(reclaimAt, lease.paidThrough), { date: date(reclaimAt) }) : t("clientMarket.mine.reclaimedBanner")}
            {reason ? ` ${t("clientMarket.mine.reclaimReason", { reason: t(`clientMarket.reclaim.reason.${reason}`) })}` : ""}
            {reclaimAt && coming ? ` ${coming}` : ""}
            {lease.reclaimNote ? (
              <span className="mt-1 block whitespace-pre-wrap break-words text-amber-900">{t("clientMarket.mine.reclaimNote", { note: lease.reclaimNote })}</span>
            ) : null}
          </p>
        </div>
      ) : starting ? (
        <p className="text-xs leading-5 text-muted-foreground">
          {lease.activationDeadline
            ? t("lease.provisioning", { time: date(lease.activationDeadline) })
            : t("clientMarket.mine.provisioning")}
        </p>
      ) : null}

      {term || showAfterTrial ? (
        <dl className="grid gap-2">
          {term ? <MarketShareCardMetric label={t("account.market.col.term")} value={term} title={term} /> : null}
          {showAfterTrial ? (
            <div className="min-w-0">
              <dt className="truncate text-[11px] text-muted-foreground">{t("clientMarket.mine.afterTrial")}</dt>
              <dd>
                <button
                  type="button"
                  className={cn("max-w-full rounded text-left text-xs font-semibold text-accent hover:underline", focusRing)}
                  {...preloadOnIntent(preloadAfterTrial)} onClick={changeTrial}
                >
                  {t(trialOnly ? "clientMarket.mine.afterTrialEnd" : "clientMarket.mine.afterTrialContinue")}
                  <span className="ml-1 font-normal text-muted-foreground">· {t("clientMarket.mine.change")}</span>
                </button>
              </dd>
            </div>
          ) : null}
        </dl>
      ) : null}

      {board?.attention && board.attention !== "none" && <p className="text-xs text-amber-800">{t(`rentalAudit.attention.${board.attention}`)}</p>}
      {board && active && ready && <WorkspaceLinks lease={lease} items={step === "connect" ? items.slice(1) : items} connect={connect} />}
      <footer className="flex min-w-0 flex-wrap items-center gap-2 border-t border-slate-200 pt-3 mt-auto">
        {ready && !disconnected ? (
          <Button
            size="sm"
            variant={step ? "outline" : "primary"}
            className={cn("h-9", board && "flex-1")}
            onPress={() => { onEnter?.(); openConsole(workspaceWindow(lease)); }}
          >
            <ClientConsoleIcon className="h-3.5 w-3.5 shrink-0 text-sky-600" />
            {t("online.console")}
          </Button>
        ) : null}
        {board ? (
          <button type="button" className={cn("inline-flex h-9 grow items-center justify-center gap-1.5 rounded-lg border border-input bg-white px-3 text-xs font-medium text-slate-800 transition-colors hover:bg-slate-50", focusRing)}
            {...preloadOnIntent(preloadRentalDrawer)} onClick={board.manage}>
            <Settings2 className="size-3.5" aria-hidden />
            {t("clientRentals.manage")}
          </button>
        ) : <LeaseActions
          id={lease.leaseId}
          active={active}
          moved={move.moved}
          interrupted={!!outage}
          canEnd={active || starting}
          showConsole={false}
          onChanged={onChanged}
        />}
        <ProviderContactButton seller={leaseSeller(lease)} beforeChat={onEnter} />
        {lease.terminationId ? (
          <button type="button" className={cn("h-9 rounded px-1 text-xs text-accent hover:underline", focusRing)} onClick={() => onTerminationOpen(lease.terminationId!)}>
            {t("online.exitRecord")}
          </button>
        ) : null}
      </footer>
    </article>
  );
}

function EgressIp({ lease }: { lease: OnlineLease }) {
  const { t } = useLocaleText();
  const ip = lease.egressIp;
  const copy = async (value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      toast.success(t("common.copySuccess"));
    } catch {
      toast.danger(t("common.copyFailed"));
    }
  };
  return (
    <div className="grid min-w-0 gap-0.5">
      <div className="flex min-w-0 items-center gap-1.5">
        <ClientEgressLine listing={{ country: lease.country, egressIp: ip ?? null }} />
        {ip ? (
          <button
            type="button"
            aria-label={t("clientMarket.mine.copyIp")}
            title={t("clientMarket.mine.copyIp")}
            className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md border border-slate-200 bg-white text-slate-700 transition-colors hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-primary/30"
            onClick={() => void copy(ip)}
          >
            <Copy className="h-3 w-3" aria-hidden />
          </button>
        ) : null}
      </div>
      {ip && lease.egressDiffers ? <p className="text-[11px] text-amber-800">{t("clientRentals.egressDiffers")}</p> : null}
    </div>
  );
}

function WorkspaceSetup({ step, share, connect, add }: {
  step: NonNullable<ReturnType<typeof workspaceStep>>; share?: ShareView; connect: Connect; add: React.ReactNode;
}) {
  const { t } = useLocaleText();
  const current = step === "test" ? 2 : step === "connect" ? 1 : 0;
  const labels = [t("workspace.account"), t("workspace.tool"), t(step === "test" ? "workspace.waitCall" : "workspace.firstCall")];
  return <ol aria-live="polite" className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-2.5 text-xs">
    {labels.map((label, index) => (
      <li key={index} aria-current={index === current ? "step" : undefined}
        className={cn("flex min-w-0 flex-wrap items-center gap-2", index < current ? "text-slate-500" : index === current && "font-semibold text-slate-900")}>
        {index < current ? <Check className="size-4 shrink-0" aria-label={t("workspace.done")} /> :
          <span aria-hidden className="w-4 text-center tabular-nums">{index + 1}</span>}
        <span className="min-w-0 flex-1 basis-28">{label}</span>
        {index === current && (step === "pending" ? (
          <span role="status" className="flex items-center gap-1 font-normal"><Loader2 aria-hidden className="size-3.5 motion-safe:animate-spin" />{t("workspace.generating")}</span>
        ) : step === "add" ? add : (
          <Button size="sm" className="h-9 max-w-full" variant={step === "test" ? "outline" : "primary"}
            isDisabled={!share || shareOperationalSummary(share).state === "disabled"}
            {...preloadOnIntent(() => {
              preloadShareConnect();
              if (step === "test") preloadConnectionTests();
            })}
            onPress={() => share && connect(share, step === "test")}>
            {t(step === "connect" ? "dashboard.connect" : "dashboard.connectDialog.goTest")}
          </Button>
        ))}
      </li>
    ))}
  </ol>;
}

function WorkspaceLinks({ lease, items, connect }: {
  lease: OnlineLease; items: ShareView[]; connect: Connect;
}) {
  const { t } = useLocaleText();
  const [all, setAll] = React.useState(false);
  return <div className="grid min-w-0 gap-2 rounded-lg bg-slate-50 p-2.5 text-xs">
    <div className={cn("flex min-w-0 items-center gap-1", (items.length > 0 || !lease.setup) && "border-b border-slate-200 pb-2")}>
      <a href={workspaceEntry(lease.leaseId)} target="_blank" rel="noopener noreferrer"
        title={t("workspace.newTab")} aria-label={t("workspace.newTab")}
        className={cn("flex h-8 min-w-0 flex-1 items-center gap-1.5 rounded px-1 text-slate-800 hover:underline", focusRing)}>
        <span className="truncate">{lease.clientUrl}</span>
        <ExternalLink className="size-3.5 shrink-0" aria-hidden />
      </a>
      <button type="button" className={cn("shrink-0 rounded-md p-2 text-slate-700 hover:bg-slate-200", focusRing)} aria-label={t("workspace.copy")} title={t("workspace.copy")}
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(new URL(workspaceEntry(lease.leaseId), location.origin).href);
            toast.success(t("common.copySuccess"));
          } catch { toast.danger(t("common.copyFailed")); }
        }}><Copy size={14} /></button>
    </div>
    {items.length ? <>
      {(all ? items : items.slice(0, 2)).map(share => <div key={share.shareId} className="flex min-w-0 items-center gap-2">
        <span className="min-w-0 flex-1 truncate">{share.subdomain || share.shareName}</span>
        <Button variant="outline" size="sm" isDisabled={shareOperationalSummary(share).state === "disabled"}
          {...preloadOnIntent(preloadShareConnect)} onPress={() => connect(share)}>{t("dashboard.connect")}</Button>
      </div>)}
      {items.length > 2 && <Button variant="ghost" size="sm" onPress={() => setAll(!all)}>{t(all ? "workspace.less" : "workspace.more", { count: items.length })}</Button>}
    </> : !lease.setup && <p className="leading-5 text-muted-foreground">{t(lease.shareIds?.length || lease.shareUrl ? "workspace.sync" : "workspace.setup")}</p>}
  </div>;
}

export function RentedWorkspaces({ model, clients, shares, connect, market }: {
  market?: { index?: ClientRentalSummary[]; missing: ClientRentalSummary[]; onChanged: () => void };
  model: ReturnType<typeof useRentedWorkspaces>; clients: Map<string, DashboardClient>;
  shares: ShareView[]; connect: Connect;
}) {
  const { t } = useLocaleText();
  const { openConsole } = useClientConsole();
  const [trial, setTrial] = React.useState<ClientAfterTrialTarget | null>(null);
  const { pending, rows, retry, cancel, highlight } = model;
  const moves = useWorkspaceMoves(rows);
  const id = pending || highlight;
  const found = rows.find(l => l.leaseId === id);
  React.useEffect(() => {
    if (!found) return;
    const card = document.getElementById("my-client-" + id);
    card?.scrollIntoView({ block: "center" });
    card?.focus({ preventScroll: true });
  }, [id, Boolean(found)]);
  const drawer = useRentalDrawer(!!market);
  const missing = market?.missing ?? [];
  const byLease = new Map(market?.index?.map(row => [row.installationId, row]));
  const manage = (leaseId: string) => drawer.open(byLease.get(leaseId)?.id ?? "lease:" + leaseId);
  if (!market && !rows.length && !pending && !model.failed && !model.loading) return null;
  const stopped = found && !["starting", "active"].includes(found.state);
  const pendingMessage = stopped
    ? t(found.activatedAt ? "lease.ended" : "workspace.failed")
    : model.delayed ? t("workspace.delayed")
    : found && offline(found, clients) ? t("workspace.offline")
    : t(found?.state === "starting" ? "workspace.auto" : "workspace.waiting");
  return <section className="grid min-w-0 gap-3 last:pb-32" aria-label={t("clientMarket.mine.title")}>
    <h3 className="text-sm font-semibold">{t("clientMarket.mine.title")} · {rows.length + missing.length}</h3>
    {model.failed ? <p role="alert">{t("clientRentals.error")} <Button onPress={retry}>{t("common.retry")}</Button></p>
      : model.loading && !pending ? <p role="status">{t("common.loading")}</p> : null}
    {pending && <div className="flex flex-wrap items-center gap-2 rounded-xl border border-slate-300 bg-slate-50 p-3 text-sm">
      <p role="status" className="min-w-0 flex-1">{pendingMessage}</p>
      {!stopped && model.delayed && <Button onPress={model.restart}>{t("common.retry")}</Button>}
      <Button variant="ghost" {...preloadOnIntent(preloadRentalDrawer)} onPress={() => manage(pending)}>{t("clientRentals.manage")}</Button>
      <Button variant="ghost" onPress={cancel}>{t(stopped ? "common.close" : "workspace.later")}</Button>
    </div>}
    <div className="grid min-w-0 grid-cols-[repeat(auto-fill,minmax(min(100%,21rem),1fr))] gap-3">
      {missing.map(row => <article key={row.id} className="grid min-w-0 content-start gap-3 rounded-xl border border-input bg-card p-4 text-sm">
        <h4 className="break-all font-semibold">{row.clientSubdomain || row.installationId || row.id}</h4>
        <p>{t(row.status === "free" ? "shareMarket.free" : `rentalAudit.status.${row.status}`)}</p>
        {row.attention !== "none" && <p className="text-amber-800">{t(`rentalAudit.attention.${row.attention}`)}</p>}
        <Button variant="outline" className="h-9" {...preloadOnIntent(preloadRentalDrawer)} onPress={() => drawer.open(row.id)}>{t("clientRentals.manage")}</Button>
      </article>)}
      {rows.map(lease => <RentalCard key={lease.leaseId} lease={lease} moves={moves} highlighted={id === lease.leaseId}
        board={{ attention: byLease.get(lease.leaseId)?.attention, manage: () => manage(lease.leaseId) }} onEnter={cancel}
        openConsole={openConsole} disconnected={offline(lease, clients)} shares={shares} connect={connect}
        onChanged={retry} onAfterTrial={setTrial} onTerminationOpen={key => location.assign(clientTerminationHref(key))} />)}
    </div>
    {drawer.id && <RentalDetailDrawer key={drawer.id} id={drawer.id} onClose={drawer.close}
      market={!!market} onChanged={market?.onChanged ?? retry} />}
    {trial && <ClientAfterTrialDialog target={trial} onClose={() => setTrial(null)} onChanged={retry} />}
  </section>;
}
