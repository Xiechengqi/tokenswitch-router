"use client";

import type { ReactNode } from "react";
import { Search, X } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Provider } from "@/components/market/token/common";
import type { PriceSupplier, SupplierModelPrice, SupplierRates } from "@/lib/supplier-model-prices";
import { cn } from "@/lib/utils";

export function PriceChoice({ selected, onClick, children }: {
  selected: boolean; onClick: () => void; children: ReactNode;
}) {
  return (
    <button type="button" aria-pressed={selected} onClick={onClick} className={cn(
      "inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
      selected ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
    )}>{children}</button>
  );
}

export function PriceSearch({ value, onChange, label, className }: {
  value: string; onChange: (value: string) => void; label: string; className?: string;
}) {
  const { t } = useLocaleText();
  return (
    <label className={cn("flex h-9 min-w-0 items-center gap-1.5 rounded-md border border-input bg-white px-2.5 text-sm focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring", className)}>
      <Search className="size-3.5 shrink-0 text-slate-500" aria-hidden />
      <input aria-label={label} value={value} onChange={event => onChange(event.target.value)}
        className="min-w-0 flex-1 bg-transparent text-xs outline-none" placeholder={label} />
      {value && <button type="button" aria-label={t("common.reset")} onClick={() => onChange("")}
        className="rounded focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        <X className="size-3.5 text-slate-500" aria-hidden />
      </button>}
    </label>
  );
}

export function SupplierName({ group }: { group: PriceSupplier }) {
  const { t } = useLocaleText();
  const id = group.supplier.split("@")[0];
  return (
    <span className="inline-flex min-w-0 max-w-full items-center gap-1.5">
      <Provider id={id === "custom_http" ? "router_verified" : group.providerType || id} />
      {group.site && <span className="shrink-0">{t(`settings.modelPrices.site.${group.site}`)}</span>}
    </span>
  );
}

const usd = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 6,
});

export function rate(value: number | null) {
  return value == null ? "—" : usd.format(value / 1_000_000);
}

export function rateSummary(rates: SupplierRates | null) {
  return rates ? [rates.input, rates.output, rates.cacheRead].map(rate).join(" / ") : "—";
}

export function PriceSource({ item }: { item: SupplierModelPrice }) {
  const { t } = useLocaleText();
  return (
    <span title={item.status === "auto" ? item.priceKey ?? undefined : undefined}
      className={cn("wrap-anywhere", item.status === "unpriced" && "font-medium text-amber-700")}>
      {item.status === "auto" ? t("settings.modelPrices.matched") : t(`settings.modelPrices.status.${item.status}`)}
      {item.status === "anchored" && item.priceKey && ` → ${item.priceKey}`}
    </span>
  );
}
