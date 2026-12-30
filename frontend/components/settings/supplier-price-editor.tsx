"use client";

import * as React from "react";
import { Alert, Button, Input, Modal } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { PRICE_RATE_FIELDS, priceDraftFromMicros, validatePriceDraft, type PriceRateField } from "@/lib/share-model-prices";
import { searchPriceEntries, type PriceEntry, type SupplierPriceChange, type SupplierPriceRow } from "@/lib/supplier-model-prices";
import { cn } from "@/lib/utils";
import { PriceChoice, PriceSearch, rate, rateSummary, SupplierName } from "./supplier-price-ui";

function EntryResults({ query, selected, onSelect }: {
  query: string; selected?: string; onSelect: (entry: PriceEntry) => void;
}) {
  const { t } = useLocaleText();
  const [entries, setEntries] = React.useState<PriceEntry[]>();
  const [failed, setFailed] = React.useState(false);
  const [retry, setRetry] = React.useState(0);

  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setEntries(undefined);
    setFailed(false);
    const timer = window.setTimeout(async () => {
      try {
        const result = await searchPriceEntries(query.trim(), signal);
        if (!signal.aborted) setEntries(result.entries);
      } catch {
        if (!signal.aborted) setFailed(true);
      }
    }, 250);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [query, retry]);

  if (failed) return <Alert status="danger">
    {t("settings.modelPrices.loadFailed")}
    <Button size="sm" variant="outline" className="ml-2 h-9" onClick={() => setRetry(n => n + 1)}>{t("common.retry")}</Button>
  </Alert>;
  if (!entries) return <p role="status" className="text-xs text-slate-500">{t("common.loading")}</p>;
  if (!entries.length) return <p className="text-xs text-slate-500">{t("settings.modelPrices.empty")}</p>;
  return (
    <div className="max-h-48 divide-y divide-slate-200 overflow-y-auto rounded-lg border border-slate-300">
      {entries.map(entry => (
        <button type="button" key={entry.priceKey} aria-pressed={entry.priceKey === selected}
          className={cn("grid w-full min-w-0 grid-cols-1 items-center gap-1 px-3 py-2 text-left text-xs wrap-anywhere focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring sm:grid-cols-2",
            entry.priceKey === selected ? "bg-sky-100 text-sky-800" : "bg-white hover:bg-slate-50")}
          onClick={() => onSelect(entry)}>
          <span className="font-medium">{entry.displayName || entry.priceKey}
            {entry.displayName && entry.displayName !== entry.priceKey && <code className="block font-normal">{entry.priceKey}</code>}
          </span>
          <span className="tabular-nums sm:text-right">{rateSummary(entry.ratesMicrosPer1m)}</span>
        </button>
      ))}
    </div>
  );
}

export function SupplierPriceEditor({ row: { group, item }, busy, blocked, feedback, onSave, onRestore, onClose }: {
  row: SupplierPriceRow; busy: boolean; blocked: boolean; feedback: React.ReactNode;
  onSave: (change: SupplierPriceChange) => void; onRestore: () => void; onClose: () => void;
}) {
  const { t } = useLocaleText();
  const [manual, setManual] = React.useState(item.status === "manual");
  const [draft, setDraft] = React.useState(() => priceDraftFromMicros(item.ratesMicrosPer1m));
  const [query, setQuery] = React.useState(item.priceKey || item.suggestion?.displayName || item.model);
  const [entry, setEntry] = React.useState<PriceEntry | null>(() =>
    item.status === "anchored" && !item.anchorMissing && item.priceKey && item.ratesMicrosPer1m
      ? { priceKey: item.priceKey, displayName: item.priceKey, ratesMicrosPer1m: item.ratesMicrosPer1m } : null);
  const { errors, rates } = validatePriceDraft(draft, { allowFree: true });
  const label = (field: PriceRateField) => field === "cacheWrite5m" || field === "cacheWrite1h"
    ? t(`settings.modelPrices.${field}`) : t(`settings.modelPrices.column.${field}`);
  const change: SupplierPriceChange | null = manual
    ? (rates ? { kind: "manual", rates } : null)
    : entry && { kind: "anchor", priceKey: entry.priceKey };

  return (
    <Modal.Backdrop isOpen onOpenChange={open => { if (!open && !busy) onClose(); }} isDismissable={!busy}>
      <Modal.Container placement="center">
        <Modal.Dialog className="light w-[min(580px,calc(100vw-2rem))] !bg-white !text-slate-900">
          <Modal.CloseTrigger />
          <Modal.Header className="min-w-0 pr-12">
            <Modal.Heading>{t("settings.modelPrices.editorTitle")}</Modal.Heading>
            <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-slate-600">
              <SupplierName group={group} /><code className="wrap-anywhere">{item.model}</code>
            </div>
          </Modal.Header>
          <Modal.Body className="grid max-h-[65vh] min-w-0 grid-cols-1 gap-3 overflow-y-auto">
            <p className="text-xs text-slate-600">{t("settings.modelPrices.future")}</p>
            <fieldset disabled={busy} className="grid min-w-0 grid-cols-1 gap-3">
              <div role="group" aria-label={t("settings.modelPrices.source")} className="flex flex-wrap gap-1">
                <PriceChoice selected={!manual} onClick={() => setManual(false)}>{t("settings.modelPrices.anchor")}</PriceChoice>
                <PriceChoice selected={manual} onClick={() => setManual(true)}>{t("settings.modelPrices.manual")}</PriceChoice>
              </div>
              {manual ? (
                <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
                  <p className="col-span-full text-xs text-slate-600">{t("settings.modelPrices.units")}</p>
                  {PRICE_RATE_FIELDS.map(field => (
                    <label className="grid min-w-0 grid-cols-1 content-start gap-1 text-xs" key={field}>
                      <span>{label(field)}</span>
                      <Input className="h-9 w-full min-w-0" inputMode="decimal" value={draft[field]} placeholder="0"
                        required={field !== "cacheWrite1h"} aria-invalid={!!errors[field] && !!draft[field]}
                        onChange={event => setDraft({ ...draft, [field]: event.target.value })} />
                      {errors[field] && draft[field] &&
                        <span className="text-rose-700">{t(`dashboard.modelPrice.error.${errors[field]}`)}</span>}
                    </label>
                  ))}
                </div>
              ) : (
                <>
                  <PriceSearch value={query} label={t("settings.modelPrices.searchEntries")}
                    onChange={value => { setQuery(value); setEntry(null); }} />
                  <p className="text-xs text-slate-600">{t("settings.modelPrices.rateSummary")}</p>
                  <EntryResults query={query} selected={entry?.priceKey} onSelect={setEntry} />
                  {entry && (
                    <div className="grid gap-1.5 rounded-lg border border-slate-300 bg-slate-50 p-3 text-xs">
                      <p className="font-medium wrap-anywhere">{t("settings.modelPrices.preview", { name: entry.priceKey })}</p>
                      {PRICE_RATE_FIELDS.map(field => (
                        <div key={field} className="flex justify-between gap-2">
                          <span>{label(field)}</span>
                          <span className="tabular-nums">{rate(entry.ratesMicrosPer1m[field])}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </>
              )}
            </fieldset>
            {feedback}
          </Modal.Body>
          <Modal.Footer className="flex flex-wrap gap-2">
            {item.settingRevision != null && <Button variant="ghost" className="mr-auto min-h-11"
              isDisabled={busy || blocked} onClick={onRestore}>{t("settings.modelPrices.restoreAuto")}</Button>}
            <Button variant="outline" className="min-h-11" isDisabled={busy} onClick={onClose}>{t("common.cancel")}</Button>
            <Button variant="primary" className="min-h-11" isDisabled={busy || blocked || !change}
              onClick={() => { if (change) onSave(change); }}>
              {busy && <Loader2 className="size-4 animate-spin" />}{t("common.save")}
            </Button>
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
