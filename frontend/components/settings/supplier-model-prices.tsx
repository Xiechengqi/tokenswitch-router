"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2, RefreshCw } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import {
  changeSupplierModelPrice, filterSupplierPrices, getSupplierModelPrices, PRICE_STATUSES,
  resolveSupplierFilter, supplierPriceRows, supplierTabs,
  type PriceSupplier, type SupplierPriceChange, type SupplierPriceRow,
} from "@/lib/supplier-model-prices";
import { formatDateTime, formatNumber } from "@/lib/utils";
import { SupplierPriceEditor } from "./supplier-price-editor";
import { PriceChoice, PriceSearch, PriceSource, rate, rateSummary, SupplierName } from "./supplier-price-ui";

const PAGE_SIZE = 25;
const columns = "lg:grid-cols-[minmax(0,1.35fr)_minmax(0,1.25fr)_minmax(0,1fr)_5rem_9rem]";
type Notice = "loadFailed" | "saveFailed" | "saved" | "conflict" | "refreshFailed" | "gone";

export function SupplierModelPrices({ initial }: { initial: { supplier: string; status: string } | null }) {
  const { locale, t } = useLocaleText();
  const [groups, setGroups] = React.useState<PriceSupplier[]>([]);
  const [supplier, setSupplier] = React.useState(initial?.supplier ?? "");
  const [status, setStatus] = React.useState(initial?.status ?? "all");
  const [query, setQuery] = React.useState("");
  const [page, setPage] = React.useState(0);
  const [loading, setLoading] = React.useState(true);
  const [saving, setSaving] = React.useState(false);
  const [notice, setNotice] = React.useState<Notice>();
  const [editing, setEditing] = React.useState<SupplierPriceRow | null>(null);
  const [restore, setRestore] = React.useState<SupplierPriceRow | null>(null);
  const busy = loading || saving;

  const load = React.useCallback(async (signal?: AbortSignal, conflict?: SupplierPriceRow) => {
    setLoading(true);
    setNotice(undefined);
    try {
      const { suppliers } = await getSupplierModelPrices(signal);
      if (signal?.aborted) return;
      setGroups(suppliers);
      setSupplier(current => resolveSupplierFilter(suppliers, current));
      if (conflict) {
        // Refresh the revision without remounting the editor or replaying the write.
        const group = suppliers.find(g => g.supplier === conflict.group.supplier);
        const item = group?.models.find(m => m.model === conflict.item.model);
        if (group && item) setEditing(current => current && { group, item });
        setNotice(item ? "conflict" : "gone");
      }
    } catch {
      if (!signal?.aborted) setNotice(conflict ? "refreshFailed" : "loadFailed");
    } finally {
      if (!signal?.aborted) setLoading(false);
    }
  }, []);

  React.useEffect(() => {
    const controller = new AbortController();
    void load(controller.signal);
    return () => controller.abort();
  }, [load]);

  async function save(row: SupplierPriceRow, change: SupplierPriceChange) {
    if (busy) return;
    setSaving(true);
    setNotice(undefined);
    try {
      const updated = await changeSupplierModelPrice(row, change);
      setGroups(current => current.map(group => group.supplier !== row.group.supplier ? group : {
        ...group, models: group.models.map(item => item.model === row.item.model ? updated : item),
      }));
      setEditing(null);
      setNotice("saved");
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) await load(undefined, row);
      else setNotice("saveFailed");
    } finally {
      setSaving(false);
    }
  }

  const tabs = React.useMemo(() => supplierTabs(groups), [groups]);
  const selected = tabs.find(tab => tab.group.supplier === supplier);
  const total = tabs.reduce((sum, tab) => sum + tab.count, 0);
  const pending = supplier ? selected?.count ?? 0 : total;
  const rows = React.useMemo(() => supplierPriceRows(groups), [groups]);
  const matches = filterSupplierPrices(rows, supplier, status, query);
  const pages = Math.max(1, Math.ceil(matches.length / PAGE_SIZE));
  const current = Math.min(page, pages - 1);
  const visible = matches.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE);
  const choose = (id: string) => { setSupplier(id); setPage(0); };
  const blocked = notice === "refreshFailed" || notice === "gone";
  const feedback = notice && (
    <Alert status={notice === "saved" ? "success" : notice === "conflict" ? "warning" : "danger"} className="text-sm">
      {t(`settings.modelPrices.${notice}`)}
      {editing && notice === "conflict" && (
        <div className="mt-1 text-xs"><PriceSource item={editing.item} /> · {rateSummary(editing.item.ratesMicrosPer1m)}</div>
      )}
      {editing && blocked && <Button size="sm" className="ml-2 h-9" variant="outline"
        onClick={() => void load(undefined, editing)}>{t("common.retry")}</Button>}
    </Alert>
  );

  return (
    <section className="grid min-w-0 gap-3" aria-label={t("settings.modelPrices.bySupplier")}>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className="shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500">
          {t("settings.modelPrices.status.unpriced")}
          {pending > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{pending}</span>}
        </h3>
        <div className="flex min-w-0 flex-1 basis-full items-center gap-1 overflow-x-auto sm:basis-0"
          role="group" aria-label={t("settings.modelPrices.supplier")}>
          <PriceChoice selected={!supplier} onClick={() => choose("")}>
            {t("settings.modelPrices.status.all")} <span className="tabular-nums">{total}</span>
          </PriceChoice>
          {tabs.map(({ group, count }) => (
            <PriceChoice key={group.supplier} selected={supplier === group.supplier} onClick={() => choose(group.supplier)}>
              <SupplierName group={group} /> <span className="tabular-nums">{count}</span>
            </PriceChoice>
          ))}
        </div>
        <CompactSelect value={status} ariaLabel={t("settings.modelPrices.column.status")}
          className="shrink-0" triggerClassName="h-9 border-input"
          options={(["all", ...PRICE_STATUSES] as const).map(value => ({ value, label: t(`settings.modelPrices.status.${value}`) }))}
          onChange={value => { setStatus(value); setPage(0); }} />
        <PriceSearch value={query} label={t("settings.modelPrices.searchName")} className="w-44 flex-1 basis-24 sm:flex-none"
          onChange={value => { setQuery(value); setPage(0); }} />
        <Button size="sm" isIconOnly variant="outline" className="size-9" isDisabled={busy}
          aria-label={t("common.reload")} onClick={() => void load()}><RefreshCw className="size-4" /></Button>
      </div>
      {!editing && feedback}
      {selected && (selected.group.listFetchedAtMs == null ? (
        <Alert status="default" className="text-sm">{t("settings.modelPrices.incomplete")}</Alert>
      ) : selected.group.listStale && (
        <Alert status="warning" className="text-sm">
          {t("settings.modelPrices.stale", { time: formatDateTime(selected.group.listFetchedAtMs, locale) })}
        </Alert>
      ))}
      {loading && <div role="status" className="flex items-center justify-center gap-2 py-5 text-sm text-slate-600">
        <Loader2 className="size-4 animate-spin" />{t("common.loading")}
      </div>}
      {!loading && !visible.length && notice !== "loadFailed" && (
        <div className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          {t("settings.modelPrices.empty")}
        </div>
      )}
      {!!visible.length && (
        <div className="min-w-0 lg:rounded-xl lg:border lg:border-slate-300">
          <div className={`hidden items-center gap-3 rounded-t-xl bg-slate-50 px-3 py-2 text-xs font-medium text-slate-600 lg:grid ${columns}`}>
            <span>{t("settings.modelPrices.column.model")}</span>
            <span>{t("settings.modelPrices.rateSummary")}</span>
            <span>{t("settings.modelPrices.source")}</span>
            <span className="text-right">{t("settings.modelPrices.requests")}</span>
            <span className="text-right">{t("settings.modelPrices.column.actions")}</span>
          </div>
          <ul className="grid min-w-0 grid-cols-1 gap-3 lg:gap-0">
            {visible.map(row => {
              const { group, item } = row;
              const suggestion = item.status === "unpriced" && item.suggestion;
              return (
                <li key={JSON.stringify([group.supplier, item.model])}
                  className={`grid min-w-0 grid-cols-1 items-center gap-2 rounded-xl border border-slate-300 bg-white p-3 text-xs text-slate-700 lg:gap-3 lg:rounded-none lg:last:rounded-b-xl lg:border-0 lg:border-t lg:border-slate-200 ${columns}`}>
                  <div className="grid min-w-0 gap-1 wrap-anywhere">
                    <span className="text-sm font-medium text-slate-900">{item.displayName || item.model}</span>
                    {item.displayName && item.model !== item.displayName && <code className="text-xs text-slate-500">{item.model}</code>}
                    {!supplier && <SupplierName group={group} />}
                  </div>
                  <div className="wrap-anywhere tabular-nums">
                    <span className="block text-slate-500 lg:hidden">{t("settings.modelPrices.rateSummary")}</span>
                    {rateSummary(item.ratesMicrosPer1m)}
                  </div>
                  <div><span className="mr-2 text-slate-500 lg:hidden">{t("settings.modelPrices.source")}</span><PriceSource item={item} /></div>
                  <div className="tabular-nums lg:text-right">
                    <span className="mr-2 text-slate-500 lg:hidden">{t("settings.modelPrices.requests")}</span>
                    {formatNumber(item.requests7d, locale)}
                  </div>
                  <div className="order-last flex flex-wrap items-center gap-1 lg:order-none lg:justify-end">
                    {suggestion && <Button size="sm" variant="primary" className="h-9" isDisabled={busy}
                      onClick={() => void save(row, { kind: "anchor", priceKey: suggestion.priceKey })}>{t("settings.modelPrices.adopt")}</Button>}
                    <Button size="sm" variant="outline" className="h-9" isDisabled={busy}
                      onClick={() => { setNotice(undefined); setEditing(row); }}>
                      {suggestion ? t("settings.modelPrices.other") : t("common.edit")}
                    </Button>
                    {item.settingRevision != null && <Button size="sm" variant="ghost" className="h-9" isDisabled={busy}
                      onClick={() => setRestore(row)}>{t("settings.modelPrices.restoreAuto")}</Button>}
                  </div>
                  {suggestion && <p className="col-span-full wrap-anywhere text-slate-700">
                    {t("settings.modelPrices.suggestion", {
                      name: suggestion.displayName || suggestion.priceKey,
                      input: rate(suggestion.ratesMicrosPer1m.input), output: rate(suggestion.ratesMicrosPer1m.output),
                    })}
                    {suggestion.displayName && suggestion.displayName !== suggestion.priceKey &&
                      <code className="ml-1 text-slate-500">{suggestion.priceKey}</code>}
                  </p>}
                  {item.anchorMissing && <p className="col-span-full text-amber-700">{t("settings.modelPrices.anchorMissing")}</p>}
                  {item.quotaConflict && <p className="col-span-full text-amber-700">{t("settings.modelPrices.quotaConflict")}</p>}
                </li>
              );
            })}
          </ul>
        </div>
      )}
      {pages > 1 && <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-slate-600">
        <span>{t("settings.modelPrices.resultCount", { count: matches.length })}</span>
        <div className="flex items-center gap-2">
          <Button className="h-9" size="sm" variant="outline" isDisabled={!current}
            onClick={() => setPage(current - 1)}>{t("common.previous")}</Button>
          {current + 1} / {pages}
          <Button className="h-9" size="sm" variant="outline" isDisabled={current + 1 === pages}
            onClick={() => setPage(current + 1)}>{t("common.next")}</Button>
        </div>
      </div>}
      {editing && <SupplierPriceEditor row={editing} busy={busy} blocked={blocked} feedback={feedback}
        onSave={change => void save(editing, change)} onRestore={() => setRestore(editing)}
        onClose={() => { setEditing(null); setNotice(undefined); }} />}
      <ConfirmAlertDialog open={!!restore} title={t("settings.modelPrices.restoreAuto")}
        description={<span className="wrap-anywhere">{t("settings.modelPrices.restorePrompt", { model: restore?.item.model ?? "" })}</span>}
        confirmLabel={t("settings.modelPrices.restoreAuto")} cancelLabel={t("common.cancel")}
        onOpenChange={open => { if (!open) setRestore(null); }}
        onConfirm={() => { if (restore) void save(restore, { kind: "restore" }); setRestore(null); }} />
    </section>
  );
}
