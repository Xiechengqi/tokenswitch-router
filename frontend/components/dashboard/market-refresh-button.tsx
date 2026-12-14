"use client";

import { Button } from "@heroui/react";
import { RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useDashboardData } from "./dashboard-data";

type RefreshProps = { busy: boolean; onRefresh: () => void; label?: string };

export function MarketRefreshButton({ busy, onRefresh, label }: RefreshProps) {
  const { t } = useLocaleText();
  return (
    <Button isIconOnly size="sm" variant="ghost" className="h-9 w-9 shrink-0"
      aria-label={label ?? t("common.reload")} isDisabled={busy} onPress={onRefresh}>
      <RefreshCw className={busy ? "size-4 animate-spin motion-reduce:animate-none" : "size-4"} aria-hidden />
    </Button>
  );
}

// The rental cards also read live dashboard state. Refresh it alongside the catalog.
export function CatalogRefreshButton({ busy, onRefresh }: RefreshProps) {
  const { refresh } = useDashboardData();
  return <MarketRefreshButton busy={busy} onRefresh={() => {
    onRefresh();
    void refresh();
  }} />;
}
