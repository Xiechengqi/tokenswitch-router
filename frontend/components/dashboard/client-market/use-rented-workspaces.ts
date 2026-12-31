"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { closeRental, openRental } from "@/lib/rental-navigation";
import { useClientConsole } from "../client-console";
import { clientOperationalSummary } from "../operational-status";
import { canEnter, workspaceChanged, workspaceIntent, workspaceRequested, workspaceWindow } from "@/lib/client-workspace";
import { getCurrentOnlineLeases, getOnlineLease, type OnlineLease } from "@/lib/online-client-market";
import { ApiError } from "@/lib/api";
import { useLoginContextKey } from "@/lib/use-login-context";
import type { DashboardClient } from "@/lib/types";
import { CLIENT_MARKET_POLL_MS } from "./host-utils";

export function offline(lease: OnlineLease, clients: Map<string, DashboardClient>) {
  const client = clients.get(lease.installationId);
  return !!client && clientOperationalSummary(client).state === "offline";
}

// Keep the intent in the URL through a reload. Consume it before opening, so
// re-renders, later polls and history traversal cannot reopen the same window.
export function useRentedWorkspaces(enabled: boolean, mine: boolean, clients: Map<string, DashboardClient>, catalogRevision?: number) {
  const catalog = catalogRevision !== undefined;
  const login = useLoginContextKey();
  const { openConsole, windows, closeConsole } = useClientConsole();
  const manager = React.useRef({ windows, closeConsole });
  manager.current = { windows, closeConsole };
  const [intent, setIntent] = React.useState<{ id: string; login: string; since: number } | null>(null);
  const [snapshot, setSnapshot] = React.useState<{ login: string; rows: OnlineLease[]; failed?: boolean }>();
  const [target, setTarget] = React.useState<{ intent: typeof intent; lease?: OnlineLease; delayed?: boolean }>();
  const [revision, retry] = React.useReducer(n => n + 1, 0);
  const [highlight, setHighlight] = React.useState("");
  const focus = enabled && intent?.login === login ? intent : null;
  const current = focus && target?.intent === focus ? target : undefined;
  const cancel = React.useCallback(() => {
    const url = new URL(location.href);
    if (url.searchParams.get("focusKind") === "clientLease") {
      for (const key of ["focusKind", "focusId", "action"]) url.searchParams.delete(key);
      history.replaceState(history.state, "", url);
    }
    setIntent(null);
  }, []);

  React.useEffect(() => {
    if (!enabled || catalog) return;
    if (intent && intent.login !== login) cancel();
    const read = () => {
      const id = workspaceIntent(location.search);
      setIntent(id ? { id, login, since: Date.now() } : null);
    };
    read();
    window.addEventListener(workspaceRequested, read);
    window.addEventListener("popstate", read);
    return () => {
      window.removeEventListener(workspaceRequested, read);
      window.removeEventListener("popstate", read);
    };
  }, [enabled, login, cancel, catalog]);

  const activating = mine && snapshot?.login === login && snapshot.rows.some(row => row.state === "starting");
  const settingUp = mine && snapshot?.login === login && snapshot.rows.some(row => row.setup && !row.setup.called);
  React.useEffect(() => {
    if (!enabled) { setSnapshot(undefined); return; }
    const controller = new AbortController();
    const { signal } = controller;
    let busy = false;
    async function load() {
      if (busy || document.hidden) return;
      busy = true;
      const existing = manager.current.windows.filter(w => w.tenant);
      try {
        const { leases } = await getCurrentOnlineLeases(signal);
        if (signal.aborted) return;
        setSnapshot({ login, rows: leases.filter(l => l.releasedAt == null) });
        // A fully released lease disappears from the current list. Never close
        // windows opened during this request, or on a failed list read.
        for (const win of existing) {
          const match = leases.find(l => l.leaseId === win.clientId);
          if (!match || !canEnter(match)) manager.current.closeConsole(win.id);
        }
      } catch (error) {
        const revoked = error instanceof ApiError && [401, 403].includes(error.status);
        if (!signal.aborted) setSnapshot(old => ({
          login, rows: !revoked && old?.login === login ? old.rows : [], failed: true,
        }));
      } finally { busy = false; }
    }
    void load();
    const timer = window.setInterval(load, activating ? 4000 : settingUp ? 5000 : mine || catalog ? CLIENT_MARKET_POLL_MS : 60_000);
    window.addEventListener(workspaceChanged, retry);
    document.addEventListener("visibilitychange", load);
    return () => {
      controller.abort();
      clearInterval(timer);
      window.removeEventListener(workspaceChanged, retry);
      document.removeEventListener("visibilitychange", load);
    };
  }, [enabled, login, revision, mine, focus, activating, settingUp, catalog, catalogRevision]);

  React.useEffect(() => {
    if (!focus || !mine) return;
    const controller = new AbortController();
    const { signal } = controller;
    let timer = 0, failures = 0, busy = false, stopped = false;
    const read = async () => {
      if (stopped || signal.aborted || document.hidden || busy) return;
      clearTimeout(timer);
      busy = true;
      let lease: OnlineLease | undefined;
      try {
        lease = (await getOnlineLease(focus.id, signal)) ?? undefined;
        failures = lease ? 0 : failures + 1;
      } catch (error) {
        failures = error instanceof ApiError && [401, 403, 404].includes(error.status) ? 3 : failures + 1;
      }
      busy = false;
      if (signal.aborted) return;
      const delayed = Date.now() - focus.since > 600_000 || failures >= 3 ||
        (lease?.state === "starting" && !!lease.activationDeadline && Date.now() >= lease.activationDeadline * 1000);
      setTarget({ intent: focus, lease, delayed });
      stopped = delayed || (!!lease && !["starting", "active"].includes(lease.state));
      if (!stopped) {
        timer = window.setTimeout(read, 4000 * (1 + failures));
      }
    };
    void read();
    document.addEventListener("visibilitychange", read);
    return () => { controller.abort(); clearTimeout(timer); document.removeEventListener("visibilitychange", read); };
  }, [focus, mine, revision]);

  const lease = current?.lease;
  React.useEffect(() => {
    if (!mine || !focus || !lease || current?.delayed || document.hidden ||
        !canEnter(lease) || offline(lease, clients) || workspaceIntent(location.search) !== focus.id) return;
    cancel();
    setHighlight(lease.leaseId);
    setSnapshot(old => ({ login, rows: [lease, ...(old?.login === login ? old.rows.filter(l => l.leaseId !== lease.leaseId) : [])] }));
    openConsole(workspaceWindow(lease));
  }, [mine, focus, lease, current?.delayed, clients, cancel, login, openConsole]);

  React.useEffect(() => {
    if (!highlight) return;
    const timer = setTimeout(() => setHighlight(""), 5000);
    return () => clearTimeout(timer);
  }, [highlight]);

  const data = enabled && snapshot?.login === login ? snapshot : null;
  const rows = data?.rows ?? [];
  return {
    rows: lease && !current?.delayed ? [lease, ...rows.filter(l => l.leaseId !== lease.leaseId)]
      : rows.slice().sort((a, b) => Number(b.leaseId === highlight) - Number(a.leaseId === highlight)),
    pending: focus?.id, highlight, loading: !data, failed: data?.failed, delayed: current?.delayed,
    cancel, retry, restart: () => setIntent(prev => prev && { ...prev, since: Date.now() }),
  };
}

export function useRentalDrawer(market: boolean) {
  // Next links on this same page update the query without a popstate.
  const linkedRecord = useSearchParams().get("recordId");
  const [id, setId] = React.useState("");
  React.useEffect(() => {
    if (!market) return;
    const read = () => setId(new URLSearchParams(location.search).get("recordId") ?? "");
    read();
    window.addEventListener("popstate", read);
    return () => window.removeEventListener("popstate", read);
  }, [market, linkedRecord]);
  return {
    id,
    open(record: string) {
      if (market) openRental("recordId", record);
      setId(record);
    },
    close() {
      if (market) closeRental("recordId");
      setId("");
    },
  };
}
