"use client";

/* Owner case desk: open reconciliation cases with translated codes, critical
 * badges and a reason-coded resolve dialog. Top-up cases route to recovery. */

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { ChevronRight, Loader2 } from "lucide-react";
import { WalletBadge } from "@/components/market/wallet-primitives";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { financeDeskHref } from "@/lib/finance-navigation";
import { differenceAmounts, getDifferences, type Difference } from "@/lib/market-finance-receipts";
import { ApiError } from "@/lib/api";
import {
  getMarketFinanceCases,
  getMarketFinanceCaseSummary,
  recheckMarketFinanceCases,
  type MarketFinanceCaseSummary,
  resolveMarketFinanceCase,
  validMarketReasonCode,
  type MarketFinanceCase,
} from "@/lib/market-wallet-api";
import { codeLabel, OWNER_DIALOG_CLASS, OwnerField, ownerDateText, ownerErrorText } from "@/components/settings/market-finance-shared";

export const TOPUP_RECOVERY_SECTION_ID = "market-finance-topup-recovery";

export function focusTopupRecovery(orderId?: string) {
  const inspect = orderId ? document.getElementById(`topup-inspect-${orderId}`) : null;
  const section = inspect ?? document.getElementById(TOPUP_RECOVERY_SECTION_ID);
  if (!section) {
    window.location.assign(financeDeskHref("cases", orderId));
    return;
  }
  section.scrollIntoView({ behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth", block: "start" });
  section.focus({ preventScroll: true });
  inspect?.click();
}

type Group = MarketFinanceCaseSummary["groups"][number];

function CaseGroup({ group, busy, openResolve, refreshKey, initial, owner }: {
  initial: boolean; owner: boolean;
  group: Group; busy: boolean; openResolve: (item: MarketFinanceCase) => void; refreshKey: number;
}) {
  const { t, locale } = useLocaleText();
  const [expanded, setExpanded] = React.useState(initial);
  const [cases, setCases] = React.useState<(MarketFinanceCase & { difference?: Difference })[]>([]);
  const [next, setNext] = React.useState<string | null>(null);
  const [loading, setLoading] = React.useState(false);
  const [error, setError] = React.useState("");
  const version = React.useRef(0);

  const load = React.useCallback(async (cursor?: string) => {
    const current = ++version.current;
    setLoading(true);
    setError("");
    try {
      const page = await getMarketFinanceCases(cursor, group.code);
      if (current !== version.current) return;
      const ids = page.items.filter(row => row.objectKind === "token_order").map(row => row.objectId);
      const differences: Record<string, Difference> = ids.length ? await getDifferences(ids).catch(() => ({})) : {};
      if (current !== version.current) return;
      const items = page.items.map(row => ({ ...row, difference: differences[row.objectId] }));
      setCases(rows => cursor ? [...rows, ...items] : items);
      setNext(page.nextCursor);
    } catch (cause) {
      if (current === version.current) setError(ownerErrorText(t, cause));
    } finally {
      if (current === version.current) setLoading(false);
    }
  }, [group.code, t]);

  React.useEffect(() => {
    if (!expanded) return;
    setCases([]);
    setNext(null);
    void load();
    return () => { version.current++; };
  }, [expanded, load, refreshKey]);

  return (
    <li className="grid min-w-0 gap-2 rounded-xl border border-slate-300 bg-white p-3">
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <Button size="sm" variant="ghost" className="h-9 min-w-0 justify-start whitespace-normal px-1 text-left font-semibold"
          aria-expanded={expanded} onPress={() => setExpanded(!expanded)}>
          <ChevronRight className={`size-4 shrink-0 ${expanded ? "rotate-90" : ""}`} aria-hidden />
          {codeLabel(t, "settings.marketFinance.case.", group.code)}
        </Button>
        {group.critical && <WalletBadge tone="danger">{t("settings.marketFinance.cases.critical")}</WalletBadge>}
        <span className="text-xs tabular-nums text-slate-600 sm:ml-auto">
          {t("settings.marketFinance.cases.summary", { n: group.count, u: group.heldAccounts })}
        </span>
        {group.siteWide && <span className="text-xs font-semibold text-red-700">{t("settings.marketFinance.cases.siteWide")}</span>}
      </div>
      {expanded && <>
        {error && <Alert status="danger" role="alert"><MoneyError>{error}</MoneyError></Alert>}
        <ul className="min-w-0 divide-y divide-slate-200 border-t border-slate-200">
          {cases.map((item) => (
            <li key={item.id} className="grid min-w-0 gap-2 py-3 text-sm sm:grid-cols-[minmax(0,1fr)_auto] sm:items-center">
              <div className="grid min-w-0 gap-1">
                {item.userEmails.length > 0 && <span className="break-all font-medium">{item.userEmails.join(" · ")}</span>}
                <span className="break-words tabular-nums">{item.objectKind === "token_order"
                  ? item.difference ? t(`settings.receipts.diff.${item.difference.kind}`, differenceAmounts(item.difference))
                    : t("settings.receipts.unknown")
                  : item.detailCode ? codeLabel(t, "settings.marketFinance.caseDetail.", item.detailCode)
                    : codeLabel(t, "settings.marketFinance.case.", item.code)}</span>
                <span className="break-all font-mono text-xs text-slate-600">{item.objectKind} · {item.objectId}</span>
                <span className="text-xs text-slate-600">{t("settings.marketFinance.cases.opened", { time: ownerDateText(item.createdAt, locale) })}</span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {owner && item.objectKind === "token_order" && <a className="inline-flex h-9 items-center text-accent hover:underline"
                  href={`/token-market/?view=manage&tab=audit&order=${encodeURIComponent(item.objectId)}`}>{t("settings.receipts.viewOrder")}</a>}
                <Button size="sm" variant="outline" className="h-9 whitespace-nowrap" isDisabled={busy}
                onPress={() => item.objectKind === "topup" ? focusTopupRecovery(item.objectId) : openResolve(item)}>
                {t(item.objectKind === "topup" ? "settings.marketFinance.cases.openRecovery" : "settings.marketFinance.cases.resolve")}
                </Button>
              </div>
            </li>
          ))}
        </ul>
        {loading ? <Loader2 className="size-4 animate-spin" aria-label={t("common.loading")} /> : (next || error) && (
          <Button size="sm" variant="outline" className="h-9 justify-self-start" onPress={() => void load(next ?? undefined)}>
            {t(error ? "common.reload" : "settings.marketFinance.casesLoadMore")}
          </Button>
        )}
      </>}
    </li>
  );
}

export function MarketFinanceCaseDesk({ refreshKey, onChanged, owner, initialCode, criticalOnly }: {
  initialCode?: string; criticalOnly?: boolean;
  refreshKey: number; onChanged: () => Promise<unknown>; owner: boolean;
}) {
  const { t } = useLocaleText();
  const [summary, setSummary] = React.useState<MarketFinanceCaseSummary | null>(null);
  const [selected, setSelected] = React.useState<MarketFinanceCase | null>(null);
  const [reason, setReason] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [dialogError, setDialogError] = React.useState<{ text: string; topup: boolean } | null>(null);
  const [notice, setNotice] = React.useState("");
  const [progress, setProgress] = React.useState<{ checked: number; closed: number; error?: string } | null>(null);

  React.useEffect(() => {
    let active = true;
    setError("");
    getMarketFinanceCaseSummary()
      .then((value) => { if (active) setSummary(value); })
      .catch((cause) => { if (active) setError(ownerErrorText(t, cause)); });
    return () => { active = false; };
  }, [refreshKey, t]);

  const recheck = async () => {
    if (busy) return;
    setBusy(true);
    setNotice("");
    let checked = 0, closed = 0;
    let cursor: string | null = null;
    setProgress({ checked, closed });
    try {
      do {
        const page = await recheckMarketFinanceCases(cursor);
        checked += page.checked;
        closed += page.closed;
        cursor = page.nextCursor;
        setProgress({ checked, closed });
      } while (cursor);
    } catch (cause) {
      setProgress({ checked, closed, error: ownerErrorText(t, cause) });
    } finally {
      setBusy(false);
      await onChanged();
    }
  };

  const openResolve = (item: MarketFinanceCase) => {
    setProgress(null);
    setSelected(item);
    setReason("");
    setDialogError(null);
    setNotice("");
  };

  const reasonValid = validMarketReasonCode(reason);
  const submit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!selected || busy || !reasonValid) return;
    setBusy(true);
    setDialogError(null);
    try {
      await resolveMarketFinanceCase(selected.id, reason.trim());
      setSelected(null);
      setNotice(t("settings.marketFinance.cases.resolved"));
      await onChanged();
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 403) {
        setDialogError({ text: t(selected.critical ? "settings.marketFinance.cases.ownerOnlyCritical" : "settings.marketFinance.owner.ownerOnly"), topup: false });
      } else if (cause instanceof ApiError && cause.status === 409 && selected.objectKind === "topup") {
        setDialogError({ text: t("settings.marketFinance.cases.topupConflict"), topup: true });
      } else {
        setDialogError({ text: ownerErrorText(t, cause), topup: false });
      }
    } finally {
      setBusy(false);
    }
  };

  const groups = summary?.groups.filter(g => !criticalOnly || g.critical)
    .sort((a, b) => Number(b.code === initialCode) - Number(a.code === initialCode));
  const goToRecovery = () => {
    setSelected(null);
    window.setTimeout(focusTopupRecovery, 0);
  };

  return (
    <section className="grid min-w-0 gap-3" aria-labelledby="market-finance-case-desk-title">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 id="market-finance-case-desk-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">
          {t("settings.marketFinance.cases.title")}
        </h3>
        <InfoHint>{t("settings.marketFinance.cases.note")}</InfoHint>
        {owner && <Button variant="outline" size="sm" className="ml-auto h-9 shrink-0"
          isDisabled={busy || !summary?.criticalCases} onPress={() => void recheck()}>
          {busy && progress && <Loader2 className="size-4 animate-spin" aria-hidden />}
          {t("settings.marketFinance.cases.recheck")}
        </Button>}
      </div>
      {criticalOnly && <div className="flex flex-wrap items-center gap-3 text-sm">
        {t("settings.receipts.onlyCritical", { n: summary?.criticalCases ?? 0 })}
        <a className="inline-flex h-9 items-center text-accent hover:underline" href={financeDeskHref("cases")}>{t("settings.receipts.allCases")}</a>
      </div>}
      {summary && !criticalOnly && (
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-medium tabular-nums">
          {t("settings.marketFinance.cases.summary", { n: summary.openCases, u: summary.heldAccounts })}
          {summary.criticalCases > 0 && <WalletBadge tone="danger">{t("settings.marketFinance.cases.critical")} {summary.criticalCases}</WalletBadge>}
          {summary.siteWide && <strong className="text-red-700">{t("settings.marketFinance.cases.siteWide")}</strong>}
        </div>
      )}
      {!summary && !error && <p className="text-sm text-slate-600">{t("common.loading")}</p>}
      {error && <Alert status="danger" role="alert"><MoneyError>{error}</MoneyError></Alert>}
      <div aria-live="polite">
        {notice && <Alert status="success">{notice}</Alert>}
        {progress && <Alert status={progress.error ? "danger" : busy ? "default" : progress.checked > progress.closed ? "warning" : "success"}>
          {t(progress.error ? "settings.marketFinance.cases.stopped" : busy ? "settings.marketFinance.cases.progress" : "settings.marketFinance.cases.result",
            { n: progress.checked, m: progress.closed, k: progress.checked - progress.closed })}
          {progress.error && <p><MoneyError>{progress.error}</MoneyError></p>}
        </Alert>}
      </div>
      {groups?.length === 0 && <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">{t("settings.marketFinance.cases.empty")}</p>}
      <ul className="grid min-w-0 gap-2">
        {groups?.map((group) => <CaseGroup key={group.code} owner={owner} initial={group.code === initialCode} group={group} busy={busy} openResolve={openResolve} refreshKey={refreshKey} />)}
      </ul>

      <Modal.Backdrop isOpen={!!selected} onOpenChange={(open) => { if (!open && !busy) setSelected(null); }}>
        <Modal.Container placement="center">
          <Modal.Dialog className={OWNER_DIALOG_CLASS}>
            <Modal.CloseTrigger />
            <Modal.Header><Modal.Heading>{t("settings.marketFinance.cases.resolveTitle")}</Modal.Heading></Modal.Header>
            <form onSubmit={(event) => void submit(event)}>
              <Modal.Body className="grid gap-3 text-sm">
                {selected ? <div className="grid gap-1">
                  <p className="font-medium">{codeLabel(t, "settings.marketFinance.case.", selected.code)}</p>
                  <p className="break-all font-mono text-xs text-muted-foreground">{selected.objectKind}:{selected.objectId}</p>
                </div> : null}
                <p className="text-xs text-muted-foreground">{t("settings.marketFinance.cases.resolveNote")}</p>
                <OwnerField
                  label={t("settings.marketFinance.owner.reasonCode")}
                  help={t("settings.marketFinance.owner.reasonCodeHelp")}
                  value={reason}
                  onChange={(event) => setReason(event.target.value)}
                  invalid={!!reason && !reasonValid}
                  maxLength={64}
                  placeholder="verified_no_impact"
                  autoFocus
                  inputClassName="font-mono"
                />
                {dialogError ? <Alert status="danger" role="alert">
                  <div className="grid gap-2">
                    <span><MoneyError>{dialogError.text}</MoneyError></span>
                    {dialogError.topup ? <Button size="sm" variant="outline" className="h-9 justify-self-start" onPress={goToRecovery}>{t("settings.marketFinance.cases.openRecovery")}</Button> : null}
                  </div>
                </Alert> : null}
              </Modal.Body>
              <Modal.Footer>
                <Button type="button" className="min-h-11" variant="outline" isDisabled={busy} onPress={() => setSelected(null)}>{t("common.cancel")}</Button>
                <Button type="submit" className="min-h-11" isDisabled={busy || !reasonValid}>
                  {busy ? <Loader2 className="size-4 animate-spin" aria-hidden="true" /> : null}
                  {t("settings.marketFinance.cases.resolve")}
                </Button>
              </Modal.Footer>
            </form>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </section>
  );
}
