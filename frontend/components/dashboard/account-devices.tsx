"use client";

import { Alert, Button, toast } from "@heroui/react";
import { CircleHelp, Monitor, MonitorSmartphone, RefreshCw, Smartphone } from "lucide-react";
import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog, muted } from "@/components/market/token/common";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import { ApiError, getLoginDevices, signOutDevice, signOutOtherDevices, type LoginDevice } from "@/lib/api";

/** Browsers still signed in to this account, newest use first after this one. */
export function AccountDevices({ passwordLabel, openPassword }: { passwordLabel?: string; openPassword: () => void }) {
  const { t } = useLocaleText();
  const [devices, setDevices] = React.useState<LoginDevice[]>();
  const [loadFailed, setLoadFailed] = React.useState(false);
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState("");
  const [confirming, setConfirming] = React.useState(false);
  const [revision, reload] = React.useReducer((n: number) => n + 1, 0);
  const section = React.useRef<HTMLElement>(null);
  const request = React.useRef<AbortController>(null);
  const loaded = !!devices;

  React.useEffect(() => {
    const controller = request.current = new AbortController();
    setLoadFailed(false);
    getLoginDevices(controller.signal).then(setDevices).catch(() => {
      if (!controller.signal.aborted) setLoadFailed(true);
    });
    return () => controller.abort();
  }, [revision]);
  // A notice opened on this page only changes the hash.
  React.useEffect(() => {
    const events = ["focus", "hashchange"];
    for (const event of events) window.addEventListener(event, reload);
    return () => { for (const event of events) window.removeEventListener(event, reload); };
  }, []);
  // A notice links here. The page had no room to scroll before the lists loaded.
  React.useEffect(() => {
    if (loaded && window.location.hash === "#devices") section.current?.scrollIntoView({ block: "start" });
  }, [loaded]);

  const run = async (id: string, task: () => Promise<LoginDevice[]>, done: string) => {
    if (busy) return;
    // A list requested earlier must not bring the device back.
    request.current?.abort();
    setBusy(id);
    setError("");
    try {
      setDevices(await task());
      setConfirming(false);
      toast.success(done);
    } catch (e) {
      // Already signed out somewhere else: show what is left.
      if (e instanceof ApiError && e.status === 404) reload();
      else setError(t("account.devices.signOutFailed", { reason: (e as Error).message }));
    } finally {
      setBusy("");
    }
  };
  const name = (d: LoginDevice) => d.label || t("account.devices.unknown");
  const others = devices?.filter(d => !d.current).length ?? 0;

  return (
    <section ref={section} id="devices" aria-labelledby="devices-title" className="grid min-w-0 scroll-mt-20 grid-cols-1 gap-3 rounded-xl border border-border bg-card p-4 sm:p-5">
      <div className="flex min-h-9 min-w-0 flex-wrap items-center gap-2">
        <h3 id="devices-title" className="mr-auto flex items-center gap-2 text-sm font-semibold text-foreground">
          <MonitorSmartphone className="size-4 text-muted-foreground" aria-hidden />{t("account.devices.title")}
        </h3>
        {others ? (
          <Button size="sm" variant="outline" className="h-9" isDisabled={!!busy} onPress={() => { setError(""); setConfirming(true); }}>
            {t("account.devices.signOutOthers")}
          </Button>
        ) : null}
      </div>
      {loadFailed ? (
        <Alert status="danger" className="flex-wrap items-center">
          <span className="min-w-0 flex-1">{t("account.devices.loadFailed")}</span>
          <Button size="sm" variant="outline" className="h-9" onPress={reload}>
            <RefreshCw className="size-4" aria-hidden />{t("common.retry")}
          </Button>
        </Alert>
      ) : null}
      {error && !confirming ? <Alert status="danger">{error}</Alert> : null}
      {devices ? (
        <ul className="min-w-0 divide-y divide-slate-200">
          {devices.map(device => (
            <DeviceRow key={device.id} device={device} busy={busy === device.id} disabled={!!busy}
              signOut={() => void run(device.id, () => signOutDevice(device.id), t("account.devices.signedOut", { device: name(device) }))} />
          ))}
        </ul>
      ) : !loadFailed ? <p role="status" className={muted}>{t("common.loading")}</p> : null}
      {devices && !others ? <p className={muted}>{t("account.devices.onlyCurrent")}</p> : null}
      <p className={muted}>
        {t("account.devices.hint")}{" "}
        {passwordLabel ? (
          <button type="button" onClick={openPassword} className="rounded font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {passwordLabel}
          </button>
        ) : null}
      </p>
      {confirming ? (
        <Dialog title={t("account.devices.signOutOthers")} close={() => { if (!busy) setConfirming(false); }} footer={<>
          <Button variant="outline" className="h-11" isDisabled={!!busy} onPress={() => setConfirming(false)}>{t("common.cancel")}</Button>
          <Button variant="primary" className="h-11" isDisabled={!!busy} onPress={() => void run("others", signOutOtherDevices, t("account.devices.othersSignedOut"))}>
            {t("account.devices.signOutOthers")}
          </Button>
        </>}>
          <p>{t("account.devices.confirm")}</p>
          {error ? <Alert status="danger">{error}</Alert> : null}
        </Dialog>
      ) : null}
    </section>
  );
}

export function DeviceRow({ device, busy, disabled, signOut }: {
  device: LoginDevice; busy: boolean; disabled: boolean; signOut: () => void;
}) {
  const { t, locale } = useLocaleText();
  const name = device.label || t("account.devices.unknown");
  const Icon = !device.label ? CircleHelp : /iPhone|iPad|Android/.test(device.label) ? Smartphone : Monitor;
  const used = new Date(device.lastUsedAt);
  const details = [
    /^[A-Z]{2}$/.test(device.country ?? "") && (new Intl.DisplayNames([locale], { type: "region" }).of(device.country!) ?? device.country),
    Number.isFinite(used.getTime()) && t("account.devices.lastUsed", { time: used.toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" }) }),
    device.method === "password" ? t("account.devices.method.password") : device.method === "email" && t("account.devices.method.email"),
    device.parked && t("account.devices.parked"),
  ].filter((part): part is string => !!part);
  return (
    <li className="flex min-w-0 items-center gap-3 py-3 first:pt-0 last:pb-0">
      <Icon className="size-4 shrink-0 text-slate-500" aria-hidden />
      <div className="grid min-w-0 flex-1 gap-1 text-sm [overflow-wrap:anywhere]">
        <p className="flex min-w-0 flex-wrap items-center gap-2 font-medium text-slate-900">
          {name}{device.current ? <StatusChip tone="ok">{t("account.devices.current")}</StatusChip> : null}
        </p>
        <p className="flex flex-wrap gap-x-3 text-xs leading-5 tabular-nums text-slate-600">
          {details.map(part => <span key={part}>{part}</span>)}
        </p>
      </div>
      {device.current ? null : (
        <Button size="sm" variant="outline" className="h-9 shrink-0" isDisabled={disabled} isPending={busy}
          aria-label={t("account.devices.signOutDevice", { device: name })} onPress={signOut}>
          {t("account.devices.signOut")}
        </Button>
      )}
    </li>
  );
}
