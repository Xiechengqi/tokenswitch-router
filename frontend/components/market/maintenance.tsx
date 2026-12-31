"use client";

import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { durations, maintenance, reasons, type Machine, type Maintenance, type Preview, type Reason } from "@/lib/market-maintenance";
import { toDateTimeLocal } from "@/lib/share-settings";
import { useLoginContextKey } from "@/lib/use-login-context";
import { useClock, useNow } from "./daily/common";

const minute = 60_000;
const focus = "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const local = (ms: number) => toDateTimeLocal(new Date(ms).toISOString());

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
type Selection = { client: Machine; action: Action };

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
      <Button size="sm" variant="outline" className={`h-9 ${focus}`} onPress={() => select({ client, action: name })}>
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

function Editor({ client, action, close }: Selection & { close: () => void }) {
  const { t } = useLocaleText();
  const clock = useClock();
  const { clientId, plan } = client;
  const creating = action === "schedule";
  const editing = creating || action === "change";
  const extending = action === "extend";
  const [preview, setPreview] = React.useState<Preview>();
  const [start, setStart] = React.useState(() => local(!creating && plan ? plan.startMs : Date.now() + 60 * minute));
  const [duration, setDuration] = React.useState(action === "change" && plan ? (plan.endMs - plan.startMs) / minute : extending ? 15 : 60);
  const [reason, setReason] = React.useState<Reason>(!creating && plan ? plan.reason : "upgrade");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<"changed" | "error" | "invalid">();
  const [requestKey] = React.useState(() => crypto.randomUUID());
  const now = useNow();
  React.useEffect(() => {
    const controller = new AbortController();
    const query = new URLSearchParams({ clientId, offsetMinutes: String(-new Date().getTimezoneOffset()) });
    maintenance<Preview>("?" + query, undefined, "GET", controller.signal).then(data => {
      if (controller.signal.aborted) return;
      if (creating ? data.plan && !data.plan.overdue : data.plan?.id !== plan?.id || data.plan?.revision !== plan?.revision) setError("changed");
      else setPreview(data);
    }).catch(() => { if (!controller.signal.aborted) setError("error"); });
    return () => controller.abort();
  }, [clientId, creating, plan]);
  const startMs = Date.parse(start);
  const endMs = (extending ? plan!.endMs : startMs) + duration * minute;
  const valid = !editing || (Number.isFinite(startMs) && start >= local(now) && startMs <= now + 14 * 86400000);
  const impact = preview?.impact;
  const quiet = preview?.suggestions?.[duration];
  const suggested = new Date();
  suggested.setHours(0, quiet ?? 0, 0, 0);
  if (+suggested <= now) suggested.setDate(suggested.getDate() + 1);
  const submit = async () => {
    if (busy || !preview || !valid) return;
    setBusy(true);
    try {
      const times = { startMs: start === local(Date.now()) ? Date.now() + 2000 : startMs, durationMinutes: duration };
      if (creating) {
        await maintenance("", { clientId, requestKey, ...times, reason });
      } else if (plan) {
        const path = "/" + encodeURIComponent(plan.id);
        const revision = plan.revision;
        if (editing || extending) await maintenance(path, { revision, ...(extending ? { extendMinutes: duration } : times) }, "PATCH");
        else await maintenance(path + "/" + action, { revision });
      }
      close();
    } catch (e) {
      setError(e instanceof ApiError && e.status === 409 ? "changed" : e instanceof ApiError && e.status === 400 ? "invalid" : "error");
      setBusy(false);
    }
  };
  return (
    <Modal.Backdrop isOpen isDismissable={!busy} onOpenChange={open => !open && !busy && close()}>
      <Modal.Container placement="center" className="p-3 sm:p-4">
        <Modal.Dialog className="light flex max-h-[calc(100dvh-2rem)] w-full max-w-md flex-col overflow-hidden bg-card text-card-foreground">
          <Modal.CloseTrigger isDisabled={busy} />
          <Modal.Header>
            <Modal.Heading className="break-all pr-9">{t(`maintenance.${action}`)} · {client.label}</Modal.Heading>
          </Modal.Header>
          <Modal.Body className="grid min-h-0 min-w-0 gap-3 overflow-y-auto text-sm">
            {!creating && <MaintenanceLine plan={plan} />}
            {editing && (
              <label className="grid min-w-0 gap-1.5">
                {t("maintenance.start")}
                <input type="datetime-local" required value={start} min={local(now)} max={local(now + 14 * 86400000)}
                  className={`h-9 w-full min-w-0 rounded-lg border border-input bg-white px-2 text-sm ${focus}`}
                  onChange={event => { setStart(event.target.value); setError(undefined); }} />
                {valid && <span className="text-xs text-slate-600">{new Date(startMs).toISOString().slice(0, 16).replace("T", " ")} UTC</span>}
              </label>
            )}
            {(editing || extending) && <div className="grid min-w-0 gap-1.5">
              {t(extending ? "maintenance.addTime" : "maintenance.duration")}
              <CompactSelect ariaLabel={t("maintenance.duration")} value={String(duration)} triggerClassName="h-9 border-input"
                options={durations.filter(d => !extending || plan!.endMs - plan!.startMs + d * minute <= 480 * minute)
                  .map(d => ({ value: String(d), label: t(d < 60 ? "maintenance.minutes" : "maintenance.hours", { count: d < 60 ? d : d / 60 }) }))}
                onChange={value => setDuration(Number(value))} />
              {valid && <span className="text-xs text-slate-600">{t("maintenance.end", { end: clock.zoned(endMs) })}</span>}
            </div>}
            {creating && <div className="grid min-w-0 gap-1.5">
              {t("maintenance.reason")}
              <CompactSelect ariaLabel={t("maintenance.reason")} value={reason} triggerClassName="h-9 border-input"
                options={reasons.map(value => ({ value, label: t(`maintenance.reason.${value}`) }))}
                onChange={value => setReason(value as Reason)} />
            </div>}
            {editing && quiet != null && <Button size="sm" variant="outline" className={`h-9 max-w-full justify-self-start ${focus}`}
              onPress={() => setStart(local(+suggested))}>
              {t("maintenance.quiet", { start: clock.time(+suggested), end: clock.time(+suggested + duration * minute) })}
            </Button>}
            {impact ? (
              <div className="grid gap-1 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm">
                <p>{[impact.buyers && t("maintenance.impact", impact), impact.tenants && t("maintenance.tenants", { count: impact.tenants })].filter(Boolean).join(" · ") || t("maintenance.none")}</p>
                {!!impact.tokens && <p>{t("maintenance.tokens", { count: impact.tokens })}</p>}
              </div>
            ) : !error && <span role="status">{t("common.loading")}</span>}
            <p className="text-xs leading-5 text-slate-700">{t("maintenance.rules")}</p>
            {(error || !valid) && <Alert status="danger">{t(`maintenance.${error ?? "invalid"}`)}</Alert>}
          </Modal.Body>
          <Modal.Footer className="flex-wrap gap-2">
            <Button variant="outline" className="min-h-11" isDisabled={busy} onPress={close}>{t("common.close")}</Button>
            <Button variant="primary" className="min-h-11" isDisabled={!valid || !preview || busy || error === "changed"} onPress={() => void submit()}>
              {t(`maintenance.${action}`)}
            </Button>
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
