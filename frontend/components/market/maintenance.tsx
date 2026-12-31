"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { maintenance, type Machine, type Maintenance } from "@/lib/market-maintenance";
import { useLoginContextKey } from "@/lib/use-login-context";
import { useClock, useNow } from "./use-clock";

const minute = 60_000;
const focus = "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const [Editor, preloadEditor] = lazyModule(
  async () => (await import("./maintenance-editor")).Editor,
  { regions: ["market"] },
);

export function MaintenanceLine({ plan, shop = false }: { plan?: Maintenance | null; shop?: boolean }) {
  return plan ? <Status plan={plan} shop={shop} /> : null;
}

export function maintenanceText(
  plan: Maintenance | null | undefined, shop: boolean, now: number,
  clock: ReturnType<typeof useClock>, t: ReturnType<typeof useLocaleText>["t"],
) {
  if (!plan) return null;
  const { startMs, endMs, overdue } = plan;
  if (overdue) return t("maintenance.overdue", { minutes: Math.max(1, Math.floor((now - endMs) / minute)) });
  if (now >= endMs || (shop && startMs - now > 72 * 60 * minute)) return null;
  const end = clock.day(startMs) === clock.day(endMs) ? clock.time(endMs) : clock.at(endMs);
  return !shop && startMs <= now ? t("maintenance.active", { end }) : t("maintenance.window", { start: clock.at(startMs), end });
}

function Status({ plan, shop }: { plan: Maintenance; shop: boolean }) {
  const { t } = useLocaleText();
  const clock = useClock();
  const now = useNow();
  const text = maintenanceText(plan, shop, now, clock, t);
  if (text === null) return null;
  if (plan.overdue) return <span className="text-xs font-medium leading-5 text-amber-800">{text}</span>;
  const { startMs, switched } = plan;
  const active = !shop && startMs <= now;
  return (
    <span className="block min-w-0 break-words text-xs leading-5 text-amber-800">
      {text}
      {!shop && <> · {t(`maintenance.reason.${plan.reason}`)}</>}
      {active && switched != null && <> · {t(switched ? "maintenance.switched" : "maintenance.notSwitched")}</>}
    </span>
  );
}

type Action = "schedule" | "change" | "extend" | "cancel" | "finish";
export type Selection = { client: Machine; action: Action };

export function MaintenancePanel({ clientId }: { clientId?: string }) {
  const { t } = useLocaleText();
  const login = useLoginContextKey();
  const [items, setItems] = React.useState<Machine[]>([]);
  const [failed, setFailed] = React.useState(false);
  const [selection, select] = React.useState<Selection>();
  const [version, refresh] = React.useReducer(n => n + 1, 0);
  const now = useNow(20_000);
  React.useEffect(() => { setItems([]); select(undefined); }, [login]);
  React.useEffect(() => {
    const controller = new AbortController();
    maintenance<{ items: Machine[] }>("/clients", undefined, "GET", controller.signal)
      .then(data => { if (!controller.signal.aborted) { setItems(data.items); setFailed(false); } })
      .catch(() => { if (!controller.signal.aborted) setFailed(true); });
    return () => controller.abort();
  }, [login, version, now]);
  const clients = items.filter(c => !clientId || c.clientId === clientId);
  if (!clients.length && !failed) return null;
  const planned = clients.filter(c => c.plan);
  const idle = clients.filter(c => !c.plan);
  const row = (client: Machine) => {
    const plan = client.plan;
    const action = (name: Action) => (
      <Button size="sm" variant="outline" className={`h-9 ${focus}`} {...preloadOnIntent(preloadEditor)} onPress={() => select({ client, action: name })}>
        {t(`maintenance.${name}`)}
      </Button>
    );
    return (
      <div key={client.clientId} className="flex min-w-0 flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-white px-3 py-2">
        <span className="min-w-0 break-all text-sm font-medium text-slate-900">{client.label}</span>
        <MaintenanceLine plan={plan} />
        <div className="ml-auto flex flex-wrap gap-2">
          {!plan || plan.overdue || plan.endMs <= now ? action("schedule") : plan.startMs > now
            ? <>{action("change")}{action("cancel")}</>
            : <>{action("finish")}{!plan.extended && plan.endMs - plan.startMs < 480 * minute && action("extend")}</>}
        </div>
      </div>
    );
  };
  return (
    <section className="grid min-w-0 gap-2" aria-label={t("maintenance.title")}>
      {failed && <Alert status="warning">{t("maintenance.error")} <Button variant="outline" className="h-9" onPress={refresh}>{t("common.retry")}</Button></Alert>}
      {!!planned.length && <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("maintenance.title")}</h3>}
      {planned.map(row)}
      {!!idle.length && <details className="min-w-0">
        <summary className={`h-9 cursor-pointer rounded-lg py-2 text-xs font-medium leading-5 text-slate-700 ${focus}`}>{t("maintenance.idle", { count: idle.length })}</summary>
        <div className="mt-1 grid gap-2">{idle.map(row)}</div>
      </details>}
      {selection && <Editor {...selection} close={() => { select(undefined); refresh(); }} />}
    </section>
  );
}
