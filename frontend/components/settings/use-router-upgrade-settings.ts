"use client";

import * as React from "react";
import { ApiError, getRouterUpgradeSettings, saveRouterUpgradeSettings } from "@/lib/api";
import { readAuthState } from "@/lib/auth";
import { loginContextKey, sameLoginContext } from "@/lib/password-auth";
import { upgradeDownloadOptions, upgradeIdleMinutes, upgradeRateInput } from "@/lib/router-upgrade";
import type { RouterUpgradeSettings } from "@/lib/types";

type Settings = RouterUpgradeSettings;
type Form = { rate: string; source: Settings["proxy"]["mode"]; custom: string; idle: string };
type Controls = {
  edit: (change: Partial<Form>, immediately: boolean) => void;
  flush: () => Promise<boolean>;
};
const defaults: Settings = { rate: { value: null, unit: "B/s" }, proxy: { mode: "direct", customUrl: null }, idle: { minutes: null } };
function toForm({ rate, proxy, idle }: Settings): Form {
  return { rate: upgradeRateInput(rate), source: proxy.mode, custom: proxy.customUrl ?? "", idle: idle.minutes ? String(idle.minutes) : "" };
}
const pending = (patch: Partial<Settings>) => !!(patch.rate || patch.proxy || patch.idle);

function changes(saved: Settings, desired: Settings): Partial<Settings> {
  const patch: Partial<Settings> = {};
  if (saved.rate.value !== desired.rate.value || saved.rate.unit !== desired.rate.unit) patch.rate = desired.rate;
  if (saved.proxy.mode !== desired.proxy.mode || saved.proxy.customUrl !== desired.proxy.customUrl) patch.proxy = desired.proxy;
  if (saved.idle.minutes !== desired.idle.minutes) patch.idle = desired.idle;
  return patch;
}

export function useRouterUpgradeSettings() {
  const [form, setForm] = React.useState(() => toForm(defaults));
  const [load, setLoad] = React.useState<"loading" | "ready" | "legacy" | "error">("loading");
  const [saving, setSaving] = React.useState(false);
  const [idleSupported, setIdleSupported] = React.useState(false);
  const [error, setError] = React.useState("");
  const [attempt, retryLoad] = React.useReducer(n => n + 1, 0);
  const controls = React.useRef<Controls | null>(null);
  const auth = readAuthState();
  const scope = loginContextKey(auth);
  const legacyAccess = auth.loginEpoch ? null : auth.accessToken;
  const legacyRefresh = auth.loginEpoch ? null : auth.refreshToken;

  React.useEffect(() => {
    const context = readAuthState();
    const abort = new AbortController();
    const current = () => !abort.signal.aborted && sameLoginContext(context, readAuthState());
    let saved = defaults;
    let desired = saved;
    let draft = toForm(saved);
    let ready = false;
    let legacy = false;
    let leaving = false;
    let revision = 0;
    let sending: Settings | null = null;
    let writing: Promise<boolean> | null = null;
    let timer: ReturnType<typeof setTimeout>;

    async function drain() {
      let retriedConflict = false;
      try {
        while (!leaving && sameLoginContext(context, readAuthState())) {
          const target = desired;
          const patch = changes(saved, target);
          if (!pending(patch)) return true;
          sending = target;
          if (current()) setSaving(true);
          try {
            revision = (await saveRouterUpgradeSettings(patch, context, revision)).revision;
          } catch (error) {
            if (leaving) return false;
            if (error instanceof ApiError && error.code === "UPGRADE_SETTINGS_CHANGED"
                && typeof error.details?.revision === "number") {
              revision = error.details.revision;
              if (!retriedConflict) {
                retriedConflict = true;
                continue;
              }
            }
            throw error;
          }
          retriedConflict = false;
          // Only acknowledge what this dialog submitted. Another browser may
          // have independently updated the group this PATCH didn't contain.
          saved = target;
        }
        return false;
      } catch (error) {
        if (current()) setError(error instanceof Error ? error.message : String(error));
        return false;
      } finally {
        sending = null;
        if (current()) setSaving(false);
      }
    }

    function flush() {
      clearTimeout(timer);
      if (!ready || legacy) return Promise.resolve(legacy);
      if (!writing) {
        if (current()) setError("");
        writing = drain().finally(() => { writing = null; });
      }
      return writing;
    }

    function edit(change: Partial<Form>, immediately: boolean) {
      if (!ready || !current()) return;
      draft = { ...draft, ...change };
      setForm(draft);
      if (legacy) return;
      const baseline = sending ?? saved;
      if ("rate" in change) {
        const { options, invalidRate } = upgradeDownloadOptions(draft.rate, null);
        desired = { ...desired, rate: invalidRate ? baseline.rate : {
          value: options.maxDownloadBytesPerSecond ?? null, unit: "B/s",
        } };
      } else if ("idle" in change) {
        const { minutes, invalid } = upgradeIdleMinutes(draft.idle);
        desired = { ...desired, idle: invalid ? baseline.idle : { minutes } };
      } else {
        const url = upgradeDownloadOptions("", draft.custom).options.githubProxyBaseUrl;
        desired = { ...desired, proxy: draft.source === "custom" && !url ? baseline.proxy : {
          mode: draft.source, customUrl: draft.custom.trim() ? url ?? baseline.proxy.customUrl : null,
        } };
      }
      const patch = changes(saved, desired);
      setSaving(!!writing || pending(patch));
      setError("");
      clearTimeout(timer);
      if (immediately) void flush();
      else timer = setTimeout(flush, 350);
    }

    controls.current = { edit, flush };
    setLoad("loading");
    setSaving(false);
    setError("");
    void getRouterUpgradeSettings(AbortSignal.any([abort.signal, AbortSignal.timeout(10000)]), context)
      .then(settings => {
        if (!current()) return;
        legacy = settings === null;
        revision = settings?.revision ?? 0;
        setIdleSupported(!!settings?.idleSupported);
        saved = settings ? { rate: settings.rate, proxy: settings.proxy, idle: settings.idle } : defaults;
        desired = saved;
        draft = toForm(saved);
        setForm(draft);
        ready = true;
        setLoad(legacy ? "legacy" : "ready");
      }).catch(error => {
        if (!current()) return;
        setError(error instanceof Error ? error.message : String(error));
        setLoad("error");
      });
    function finishOnExit() {
      clearTimeout(timer);
      if (leaving || !ready || legacy || !sameLoginContext(context, readAuthState())) return;
      leaving = true;
      // JavaScript cannot drain a queue after a hard reload. Send the final
      // values now, including reversions of an in-flight edit. Its older
      // conditional PATCH cannot overwrite this write if it arrives later.
      const active = sending ?? saved;
      const patch = { ...changes(saved, active), ...changes(active, desired) };
      if (pending(patch)) void saveRouterUpgradeSettings(patch, context).catch(() => {});
    }
    const onHidden = () => { if (document.visibilityState === "hidden") void flush(); };
    const onPageShow = (event: PageTransitionEvent) => { if (event.persisted) retryLoad(); };
    window.addEventListener("pagehide", finishOnExit);
    window.addEventListener("pageshow", onPageShow);
    document.addEventListener("visibilitychange", onHidden);
    return () => {
      abort.abort();
      controls.current = null;
      window.removeEventListener("pagehide", finishOnExit);
      window.removeEventListener("pageshow", onPageShow);
      document.removeEventListener("visibilitychange", onHidden);
      // Navigation can unmount the panel before a text field blurs.
      finishOnExit();
    };
  }, [attempt, scope, legacyAccess, legacyRefresh]);

  const flush = () => controls.current?.flush() ?? Promise.resolve(false);
  return { form, load, saving, error, flush, idleSupported,
    edit: (change: Partial<Form>, immediately = false) => controls.current?.edit(change, immediately),
    retry: () => { if (load === "error") retryLoad(); else void flush(); },
  };
}
