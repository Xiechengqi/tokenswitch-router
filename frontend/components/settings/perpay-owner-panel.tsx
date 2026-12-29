"use client";

import * as React from "react";
import Image from "next/image";
import { dismissTopupPayment } from "@/lib/market-wallet-api";
import { PaymentReportDetails } from "./topup-payment-report";
import { useSearchParams } from "next/navigation";
import { Alert, Button, Modal } from "@heroui/react";
import { OWNER_DIALOG_CLASS, OwnerField } from "@/components/settings/market-finance-shared";
import { perpayChoice, type PerpayChoice } from "@/lib/perpay-review";
import { ChevronRight, RefreshCw, SlidersHorizontal } from "lucide-react";
import { channelHealthText } from "@/lib/topup-methods";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MarketChannelSettingsDialog } from "@/components/settings/market-channel-settings-dialog";
import { ApiError } from "@/lib/api";
import { formatCnyFen, formatMinorUsd, parseNonNegativeUsdMinor } from "@/lib/market-wallet-money";
import {
  perpayCompare, perpayDecide, perpayEvent, perpayMode, perpaySave, perpaySummary,
  type PerpayComparison, type PerpayConfig, type PerpayDecision, type PerpayMode, type PerpayOrder, type PerpayPreview, type PerpaySummary,
} from "@/lib/perpay-api";
import { useHashScroll } from "@/lib/use-hash-scroll";

const field = "h-9 w-full min-w-0 rounded-lg border border-input bg-white px-3 text-sm text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const button = "h-9 bg-white";
const row = "flex flex-wrap items-center gap-2";
const grid = "grid min-w-0 gap-3 sm:grid-cols-2";
const hint = "text-xs leading-5 text-slate-600";
const warning = "rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-900";

function credentials(form: HTMLFormElement, expectedVersion: number) {
  const values = new FormData(form);
  const get = (key: string) => String(values.get(key) ?? "").trim();
  return {
    expectedVersion, origin: get("origin"), siteId: get("siteId"), clientId: get("clientId"),
    webhookKeyId: get("webhookKeyId"), apiSecret: get("apiSecret"), webhookSecret: get("webhookSecret"),
  };
}

function CredentialFields({ config }: { config?: PerpayConfig }) {
  const { t } = useLocaleText();
  return (
    <div className={grid}>
      {(["origin", "siteId", "clientId", "webhookKeyId", "apiSecret", "webhookSecret"] as const).map((name) => {
        const secret = name === "apiSecret" || name === "webhookSecret";
        return <label key={name} className="grid min-w-0 gap-1 text-sm">
          {t(("perpay.owner." + name) as Parameters<typeof t>[0])}
          <input name={name} className={field} type={secret ? "password" : name === "origin" ? "url" : "text"}
            autoComplete={secret ? "new-password" : "off"} defaultValue={secret ? "" : config?.[name]}
            readOnly={!!config && (name === "origin" || name === "siteId")} required maxLength={secret ? 43 : 270}
            pattern={secret ? "[A-Za-z0-9_\\-]{43}" : undefined} spellCheck={false} />
        </label>;
      })}
    </div>
  );
}

type Execute = (fn: () => Promise<string>, refresh?: boolean) => Promise<void>;

const reviewReasons: Record<string, Parameters<ReturnType<typeof useLocaleText>["t"]>[0]> = {
  perpay_manual: "perpay.owner.manual",
  perpay_disputed: "perpay.owner.disputed",
  perpay_price_mismatch: "perpay.owner.priceMismatch",
  perpay_external_refund: "perpay.owner.recordedHelp",
  perpay_refund_or_amount_conflict: "perpay.owner.block.terms",
  perpay_reassigned: "perpay.owner.changeHelp",
  topup_perpay_unexpected_order: "perpay.owner.late",
};

function Review({ order, busy, execute, error }: { order: PerpayOrder; busy: boolean; execute: Execute; error: string }) {
  const { t, locale } = useLocaleText();
  const [preview, setPreview] = React.useState<{ decision: PerpayDecision; value: PerpayPreview } | null>(null);
  const [comparison, setComparison] = React.useState<PerpayComparison | null>(null);
  const [choice, setChoice] = React.useState<PerpayChoice>("credit_received");
  const returning = comparison && choice === "refund";
  const [prior, setPrior] = React.useState("");
  const [unassigned, setUnassigned] = React.useState(false);
  const [event, setEvent] = React.useState("");
  const [action, setAction] = React.useState<PerpayDecision["action"]>("check");
  const base = { expectedVersion: order.version, expectedReceivedFen: order.receivedFen };
  const current = order.version > 0 && order.notifiedVersion <= order.version;
  const reasonKey = order.review && reviewReasons[order.review];
  const credited = order.status === "credited" || !!order.correctionOrderId;
  const remaining = order.payMinor - order.reversedMinor;
  const canReview = !credited && order.status === "review_required" && order.review
    && (order.payment === "CONFIRMED" || order.payment === "DISPUTED") && (order.receivedFen ?? 0) > 0;
  const canResolve = order.review && !order.refundRef && (credited || order.payment === "DISPUTED" || (order.payment === "UNPAID" && order.checkout !== "OPEN" && !order.notifiedVersion));
  const isRefund = action === "refund" || action === "reverse";
  const money = (value: number | null) => value == null ? "—" : formatCnyFen(value);
  const terms = t("perpay.owner.terms", {
    total: formatMinorUsd(order.payMinor), fee: formatMinorUsd(order.payMinor - order.creditMinor),
    credit: formatMinorUsd(order.creditMinor), reversed: formatMinorUsd(order.reversedMinor),
  });
  const show = (next: PerpayDecision["action"], payment: PerpayComparison | null = null) => {
    setComparison(payment);
    if (payment) setChoice(perpayChoice(payment).decision);
    setAction(next);
    setPreview(null);
    setPrior("");
    setUnassigned(false);
  };
  const submit = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    const form = new FormData(e.currentTarget);
    const decision: PerpayDecision = preview?.decision ?? {
      ...base, action: returning ? "refund" : action, reason: String(form.get("reason")), evidence: String(form.get("evidence")),
      ...(comparison && !returning ? { creditReceived: choice === "credit_received", relatedOrderId: prior.trim() || undefined, unassignedConfirmed: unassigned } : {}),
      ...(isRefund ? { amountMinor: parseNonNegativeUsdMinor(String(form.get("amount"))) ?? 0 } : {}),
    };
    const dryRun = !comparison && !preview;
    void execute(async () => {
      const value = await perpayDecide(order.id, { ...decision, expectedShortfallMinor: preview?.value.shortfallMinor }, dryRun);
      if (dryRun) {
        setPreview({ decision, value });
        return "";
      }
      show("check");
      return t(value.blocked ? "perpay.owner.blocked" : "perpay.owner.done");
    }, !dryRun);
  };
  const heading = action === "credit" ? "perpay.owner.credit" : action === "reverse" ? "perpay.owner.reverse"
    : action === "refund" ? "perpay.owner.record" : "perpay.owner.resolve";
  const credit = comparison && choice === "credit_received" ? comparison.creditMinor : order.creditMinor;
  const fee = comparison && choice === "credit_received" ? comparison.feeMinor : order.payMinor - order.creditMinor;
  const reason = comparison && perpayChoice(comparison).reason;
  return <div className="grid min-w-0 gap-2 border-t border-border p-3 text-sm">
    <PaymentReportDetails report={order.paymentReport} alipay busy={busy} onDismiss={() => void execute(async () => {
      await dismissTopupPayment(order.id, order.paymentReport!.count);
      return t("marketCheckout.report.dismissed");
    })} />
    <div className="grid gap-1 break-all text-xs tabular-nums text-slate-700">
      <p>{t("perpay.owner.references", { local: order.id, merchant: order.merchantNo, remote: order.gatewayId ?? "—" })}</p>
      <p>{t("perpay.owner.facts", { payment: order.payment ?? "—", basis: order.basis ?? "—", checkout: order.checkout ?? "—", refund: order.refund ?? "—" })}</p>
      {order.journalId || order.relatedOrderId ? <p>{t("perpay.owner.ledgerRefs", { journal: order.journalId ?? "—", related: order.relatedOrderId ?? "—" })}</p> : null}
      <p>{t("perpay.owner.identity", { user: order.userId, version: order.version, time: order.checkedAt ? new Date(order.checkedAt).toLocaleString(locale) : "—" })}</p>
      <p>{terms}</p>
      <p>{t("perpay.owner.available", { balance: formatMinorUsd(order.availableMinor), version: order.notifiedVersion, count: order.failures })}</p>
      {order.lastActor ? <p>{t("perpay.owner.operator", { actor: order.lastActor, reason: order.lastReason ?? "—" })}</p> : null}
      {order.correctionOrderId && <p>{t("perpay.owner.correction", { id: order.correctionOrderId })}</p>}
      {order.refundRef && !order.refundMinor && <p>{t("perpay.returned", { reference: order.refundRef })}</p>}
      {order.refundMinor ? <p className={warning}>{t("perpay.owner.registered", { amount: formatMinorUsd(order.refundMinor) })} · {order.refundRef}</p> : null}
      <p>{t("perpay.owner.money", {
        quoted: money(order.cnyFen), due: money(order.payableFen), received: money(order.receivedFen),
        delta: money(order.receivedFen == null || order.payableFen == null ? null : order.receivedFen - order.payableFen),
      })} · USD/CNY {order.rateMicros / 1_000_000}</p>
      {order.review || order.error ? <p className={warning}>{reasonKey ? t(reasonKey) : order.review ?? order.error}</p> : null}
      {order.notifiedVersion > order.version ? <p className={hint}>{t("perpay.owner.awaitCheck")}</p> : null}
      {event ? <p role="status">{event}</p> : null}
    </div>
    <div className={row}>
      <Button size="sm" className={button} variant="outline" isDisabled={busy}
        onPress={() => void execute(async () => {
          await perpayDecide(order.id, { ...base, action: "check" }, false);
          return t("perpay.owner.done");
        })}>{t("perpay.owner.check")}</Button>
      {order.eventId ? <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => void execute(async () => {
        const info = await perpayEvent(order.eventId!);
        setEvent([info.eventId, info.eventType, info.orderId, "v" + info.version].join(" · "));
        return "";
      }, false)}>{t("perpay.owner.event")}</Button> : null}
      {current && canReview ? <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => void execute(async () => {
        show("credit", await perpayCompare(order));
        return "";
      }, false)}>{t("perpay.owner.credit")}</Button> : null}
      {current && canResolve ? <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => show("resolve")}>{t("perpay.owner.resolve")}</Button> : null}
      {current && credited && remaining > 0 && !order.refundRef ? <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => show("refund")}>{t("perpay.owner.record")}</Button> : null}
      {current && credited && remaining > 0 && (order.refundRef || order.payment === "DISPUTED") ? <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => show("reverse")}>{t("perpay.owner.reverse")}</Button> : null}
    </div>
    {action !== "check" && <Modal.Backdrop isOpen onOpenChange={open => { if (!open && !busy) show("check"); }}>
      <Modal.Container placement="center">
        <Modal.Dialog className={OWNER_DIALOG_CLASS}>
          <Modal.CloseTrigger />
          <Modal.Header><Modal.Heading>{t(heading)}</Modal.Heading></Modal.Header>
          <form onSubmit={submit}>
            <Modal.Body className="grid max-h-[65vh] gap-3 overflow-y-auto text-sm">
              <p className="text-base font-semibold tabular-nums">{t("perpay.owner.compare", {
                due: money(comparison?.dueFen ?? order.payableFen), received: money(comparison?.receivedFen ?? order.receivedFen),
              })}</p>
              {comparison && !returning && <div className="grid gap-1 rounded-lg border border-slate-300 bg-slate-50 p-3">
                <span className="font-medium tabular-nums">{t("walletPolicy.ownerCreditSplit", { credit: formatMinorUsd(credit), fee: formatMinorUsd(fee) })}</span>
                {choice === "credit_received" && <p className={hint}>{t("settings.marketFinance.topupRecovery.correctionNote")}</p>}
                {comparison.receivedFen > comparison.dueFen && <p className={hint}>{t("perpay.owner.over")}</p>}
              </div>}
              <p className={hint + " break-all"}>{order.userId} · {order.merchantNo}</p>
              {comparison && <>
                <fieldset className="grid gap-2" disabled={busy}>
                  {(["credit_received", "credit", "refund"] as const).map(option =>
                    (option === "credit" && comparison.orderBlock === "short") || (option === "credit_received" && !comparison.orderBlock) ? null : (
                      <label key={option} className="flex min-h-9 items-center gap-2 rounded-lg border border-input px-3 has-[:checked]:bg-slate-50 has-[:disabled]:text-slate-500">
                        <input type="radio" name="payment-decision" className="size-4" value={option} checked={choice === option}
                          disabled={option === "credit" ? !!comparison.orderBlock : option === "credit_received" && !!comparison.receivedBlock}
                          onChange={() => setChoice(option)} />
                        {t(`settings.marketFinance.topupRecovery.${option}`)}
                      </label>
                    ))}
                </fieldset>
                {reason && <Alert status="warning">{t(reason)}</Alert>}
                {comparison.orderBlock && comparison.orderBlock !== "short" && comparison.orderBlock !== comparison.receivedBlock &&
                  <Alert status="warning">{t(`perpay.owner.block.${comparison.orderBlock}`)}</Alert>}
                {returning ? <Alert status="warning">{t("perpay.owner.returnNote")}</Alert>
                  : <p className={warning}>{t("perpay.owner.reviewRule")}</p>}
              </>}
              <fieldset disabled={busy || !!preview} className={grid}>
                <OwnerField key={returning ? "return" : "payment"} label={t(returning ? "perpay.owner.returnReference" : "perpay.owner.evidence")}
                  name="evidence" defaultValue={order.refundRef ?? ""} readOnly={!!order.refundRef} required
                  minLength={8} maxLength={128} pattern="[A-Za-z0-9_.:\-]{8,128}" inputClassName="h-9" />
                <OwnerField label={t("perpay.owner.reason")} name="reason" required minLength={3} maxLength={64} pattern="[A-Za-z0-9_\-]{3,64}" inputClassName="h-9" />
                {isRefund && <>
                  <OwnerField label={t("perpay.owner.refund")} inputClassName="h-9" name="amount" type="number" step="0.01" min="0.01"
                    max={remaining / 100} readOnly={!!order.refundRef} defaultValue={((order.refundMinor ?? remaining) / 100).toFixed(2)} required />
                  <p className={warning}>{t(action === "refund" ? "perpay.owner.recordRule" : "perpay.owner.refundRule")}</p>
                </>}
                {comparison && !returning && <>
                  <OwnerField label={t("perpay.owner.prior")} inputClassName="h-9" value={prior} disabled={unassigned} required={!unassigned}
                    maxLength={64} pattern=".*\S.*" onChange={e => setPrior(e.target.value)} />
                  <label className="flex min-h-9 items-center gap-2"><input type="checkbox" disabled={!!prior} checked={unassigned}
                    onChange={e => setUnassigned(e.target.checked)} />{t("perpay.owner.free")}</label>
                </>}
              </fieldset>
              <p className={hint}>{t("perpay.owner.code")}</p>
              {preview && <Alert status="warning">{action === "reverse" ? t("perpay.owner.debit", {
                principal: formatMinorUsd(preview.value.principalMinor!), fee: formatMinorUsd(preview.value.feeMinor!),
                wallet: formatMinorUsd(preview.value.fromWalletMinor!), shortfall: formatMinorUsd(preview.value.shortfallMinor!),
              }) : action === "refund" ? t("perpay.owner.recordPreview", { amount: formatMinorUsd(preview.decision.amountMinor!) }) : t("perpay.owner.resolve")}</Alert>}
              {error && <Alert status="danger">{error}</Alert>}
            </Modal.Body>
            <Modal.Footer>
              <Button className="h-11" variant="outline" type="button" isDisabled={busy} onPress={() => show("check")}>{t("perpay.owner.cancel")}</Button>
              <Button className="h-11" variant="primary" type="submit" isDisabled={busy}>
                {comparison ? t(`settings.marketFinance.topupRecovery.${choice}`) : t(preview ? "perpay.owner.confirm" : "perpay.owner.preview")}
              </Button>
            </Modal.Footer>
          </form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>}
  </div>;
}

export function PerpayOwnerPanel({ active, canEdit }: { active: boolean; canEdit: boolean }) {
  // Unmount the form, including any unsaved secrets, on section or role changes.
  return active && canEdit ? <OwnerPanel /> : null;
}

function OwnerPanel() {
  const { t, locale } = useLocaleText();
  const params = useSearchParams();
  const initialOrder = params.get("perpayOrder")?.slice(0, 80) ?? "";
  const [data, setData] = React.useState<PerpaySummary>();
  const [open, setOpen] = React.useState(true);
  const [editing, setEditing] = React.useState(false);
  const [settings, setSettings] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [notice, setNotice] = React.useState("");
  const [search, setSearch] = React.useState(initialOrder);
  const [event, setEvent] = React.useState("");
  useHashScroll("perpay", !!data);
  const current = React.useRef<{ order: string; before?: number }>({ order: "" });
  const version = React.useRef(0);
  const lock = React.useRef(false);
  const region = React.useId();
  const load = React.useCallback(async (query = current.current) => {
    const request = ++version.current;
    const result = await perpaySummary(query.order, query.before);
    if (version.current !== request) return;
    current.current = query;
    setData(result);
  }, []);

  const failure = React.useCallback((cause: unknown) => {
    if (cause instanceof ApiError) {
      if (cause.code === "PERPAY_PROOF_REQUIRED") return t("perpay.owner.proof");
      if (cause.code === "PERPAY_FX_STALE") return t("perpay.fxStale");
      if (cause.code === "PERPAY_NOT_READY") return t("perpay.owner.wait");
      if (cause.status === 409) return t("settings.marketFinance.versionChanged");
    }
    return t("perpay.owner.failed");
  }, [t]);

  React.useEffect(() => {
    void load({ order: initialOrder }).catch((cause) => setError(failure(cause)));
    return () => { version.current++; };
  }, [load, failure, initialOrder]);

  const execute: Execute = async (fn, refresh = true) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      setNotice(await fn());
      if (refresh) await load();
    } catch (cause) {
      setError(failure(cause));
    } finally {
      setBusy(false);
      lock.current = false;
    }
  };
  const filter = (order: string, before?: number) => void execute(async () => {
    await load({ order, before });
    return "";
  }, false);
  const channel = data?.channel;
  const save = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = e.currentTarget;
    const input = credentials(form, channel?.version ?? 0);
    form.reset();
    void execute(async () => {
      const result = await perpaySave(input);
      setEditing(false);
      return t(result.ready ? "perpay.owner.saved" : "perpay.owner.wait");
    });
  };
  const mode = (value: PerpayMode) => void execute(async () => {
    await perpayMode(value, channel!.version);
    return t("perpay.owner.done");
  });
  const label = (value: PerpayMode) => t(("perpay.owner." + value) as Parameters<typeof t>[0]);
  return <section id="perpay" className="min-w-0 scroll-mt-16 rounded-lg border border-border">
    <header className={row + " px-4 py-2 sm:px-5"}>
      <h3>
        <button type="button" className="flex h-9 items-center gap-2 rounded-md px-1 font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          aria-controls={region} aria-expanded={open} onClick={() => { setOpen(!open); setEditing(false); }}>
          <ChevronRight className={open ? "size-4 rotate-90" : "size-4"} aria-hidden />
          <Image width={18} height={18} src="/payment-icons/alipay.svg" alt="" />
          {t("perpay.owner.title")}
        </button>
      </h3>
      {channel ? <span className="rounded-full bg-slate-100 px-2 py-1 text-xs font-medium text-slate-700">{label(channel.rolloutState ?? "off")}</span> : null}
      <Button size="sm" variant="ghost" className="ml-auto h-9" isDisabled={busy}
        onPress={() => void execute(async () => "")}><RefreshCw className="size-4" aria-hidden />{t("perpay.owner.refresh")}</Button>
    </header>
    {channel ? <p className={`break-words px-4 pb-3 text-sm sm:px-5 ${channel.availability === "down" || channel.availability === "unstable" ? "text-amber-800" : "text-slate-600"}`}>{channelHealthText(channel, t)}</p> : null}
    {open ? <div id={region} className="grid min-w-0 gap-4 border-t border-border px-4 py-4 sm:px-5">
      <div className="grid gap-1 text-sm leading-6 text-slate-700">
        <p>{t("perpay.owner.intro")}</p>
        {data ? <p className="break-all">{t("perpay.owner.origins", { origin: data.routerOrigin })}</p> : null}
        {data?.notifyUrl ? <code className="break-all text-xs">{data.notifyUrl}</code> : null}
      </div>
      {!data && !error ? <p role="status" className={hint}>{t("common.loading")}</p> : null}
      {channel && data?.config ? <>
        <div className="grid gap-2 rounded-lg border border-border p-3">
          <p className="break-all text-sm font-semibold">{data.config.origin} · {data.config.siteId}</p>
          <p className={hint}>{t("perpay.owner.health", {
            revision: channel.currentRevision, webhook: t(channel.webhookVerified ? "perpay.owner.yes" : "perpay.owner.no"),
            count: channel.verifiedLiveTopupsCurrentRevision,
          })}</p>
          <p className={hint}>{t("perpay.owner.proof")}</p>
          {data.creditPaused ? <p className={warning}>{t("perpay.owner.paused")}</p> : null}
          <div className={row}>
            {(["off", "canary", "live"] as const).map((value) =>
              <Button key={value} size="sm" className={channel.rolloutState === value ? "h-9" : button}
                variant={channel.rolloutState === value ? "primary" : "outline"}
                isDisabled={busy || channel.rolloutState === value || !!data.creditPaused
                  || (value === "live" && (!channel.webhookVerified || !channel.verifiedLiveTopupsCurrentRevision))} onPress={() => mode(value)}>{label(value)}</Button>)}
            <Button size="sm" className={button} variant="outline" isDisabled={busy}
              onPress={() => mode(data.creditPaused ? "resume" : "pause")}>{label(data.creditPaused ? "resume" : "pause")}</Button>
            <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => setSettings(true)}>
              <SlidersHorizontal className="size-4" aria-hidden />{t("settings.marketFinance.channel.settings")}
            </Button>
            <Button size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => setEditing(!editing)}>{t(editing ? "perpay.owner.cancel" : "perpay.owner.change")}</Button>
          </div>
        </div>
        <MarketChannelSettingsDialog channel={settings ? channel : null} onClose={() => setSettings(false)}
          onSaved={async () => { setSettings(false); await load(); }} onConflict={async () => { setSettings(false); await load(); setError(t("settings.marketFinance.versionChanged")); }} />
      </> : null}
      {data && (!channel || editing) ? <form className="grid gap-3" onSubmit={save} autoComplete="off" key={channel?.version ?? 0}>
        <p className={warning}>{t("perpay.owner.keys")}</p>
        <CredentialFields config={data.config} />
        <Button type="submit" isDisabled={busy} size="sm" variant="primary" className="h-9 justify-self-start">{t("perpay.owner.save")}</Button>
      </form> : null}
      {data?.stats ? <>
        <div className="grid gap-2">
          <p className="text-sm font-medium tabular-nums">{t("perpay.owner.stats", { ...data.stats, orphans: data.orphans ?? 0 })}</p>
          {data.health ? <>
            <p className={hint}>{t("perpay.owner.queue", {
              due: data.health.due, age: data.health.oldestSeconds, ms: data.health.lastLookupMs, count: data.health.rejected,
            })}</p>
            {data.health.sourceAgeSeconds != null && data.health.fetchedAgeSeconds != null ?
              <p className={hint}>{t("perpay.owner.fxAge", {
                source: Math.floor(data.health.sourceAgeSeconds / 60), fetched: Math.floor(data.health.fetchedAgeSeconds / 60),
              })}</p> : null}
            {!data.health.fxReady ? <p className={warning}>{t("perpay.fxStale")}</p> : null}
          </> : null}
          <div className={row}>{data.capacity?.map((item) => <span className="rounded-md bg-slate-100 px-2 py-1 text-xs text-slate-700" key={item.fen}>
            {t("perpay.owner.capacity", { amount: formatCnyFen(item.fen), busy: item.busy, total: item.total })}
          </span>)}</div>
          {data.exceptions?.map((item) => <div className={row} key={item.id + item.time}>
            <span className="break-all text-xs text-amber-900">{item.time} · {item.outcome} · {item.id}</span>
            <Button size="sm" variant="outline" className={button} isDisabled={busy} onPress={() => void execute(async () => {
              const result = await perpayEvent(item.id);
              setEvent([result.eventId, result.orderId, result.eventType, "v" + result.version].join(" · "));
              return "";
            }, false)}>{t("perpay.owner.event")}</Button>
          </div>)}
          {event ? <p className={hint + " break-all"}>{event}</p> : null}
        </div>
        <form className={row} onSubmit={(e) => { e.preventDefault(); filter(search.trim()); }}>
          <input className={field + " flex-1 basis-56"} value={search} onChange={(e) => setSearch(e.target.value)}
            maxLength={80} placeholder={t("perpay.owner.query")} aria-label={t("perpay.owner.query")} />
          <Button type="submit" size="sm" className={button} variant="outline" isDisabled={busy}>{t("perpay.owner.search")}</Button>
          <Button type="button" size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => { setSearch(""); filter(""); }}>{t("perpay.owner.all")}</Button>
          <Button type="button" size="sm" className={button} variant="outline" isDisabled={busy} onPress={() => { setSearch(""); filter("review"); }}>{t("perpay.review")}</Button>
        </form>
      </> : null}
      {error ? <p role="alert" className="text-sm text-destructive">{error}</p> : null}
      {notice ? <p role="status" className="text-sm text-slate-700">{notice}</p> : null}
      {channel && data ? <div className="grid min-w-0 gap-2">
        {data.orders.length === 0 ? <p className={hint}>{t("perpay.owner.none")}</p> : null}
        {data.orders.map((order) => <details className="min-w-0 rounded-lg border border-border" key={order.id} open={initialOrder === order.id || undefined}>
          <summary className="cursor-pointer break-all rounded-lg px-3 py-2 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            <span className="font-medium tabular-nums">{formatCnyFen(order.cnyFen)} · {formatMinorUsd(order.creditMinor)}</span>
            <span className="ml-2 text-xs text-slate-600">{new Date(order.createdAt).toLocaleString(locale)} · {t(("marketWallet.status." + order.status) as Parameters<typeof t>[0])}</span>
            {order.paymentReport && !order.paymentReport.result ? <span className="ml-2 text-xs font-medium text-amber-800">{t("marketCheckout.report.reported")}</span> : null}
            {order.review ? <span className="ml-2 text-xs font-medium text-amber-800">{t("perpay.review")}</span> : null}
          </summary>
          <Review key={[order.version, order.notifiedVersion, order.status, order.review, order.reversedMinor, order.refundRef].join("-")} order={order} busy={busy} execute={execute} error={error} />
        </details>)}
        {data.orders.length === 40 ? <Button size="sm" variant="outline" className={button + " justify-self-start"} isDisabled={busy}
          onPress={() => filter(current.current.order, data.orders.at(-1)?.cursor)}>{t("perpay.owner.older")}</Button> : null}
      </div> : null}
    </div> : null}
  </section>;
}
