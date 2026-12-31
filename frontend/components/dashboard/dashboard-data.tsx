"use client";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getDashboard } from "@/lib/api";
import { bearerTokenForRequest, readAuthState } from "@/lib/auth";
import { loginContextKey } from "@/lib/password-auth";
import { useLoginContextKey } from "@/lib/use-login-context";
import { addImageTest, type ImageTestResult } from "@/lib/share-image-test";
import type { DashboardResponse } from "@/lib/types";
import { bindVisibleInterval } from "@/lib/visible-interval";

type DashboardDataValue = {
  data: DashboardResponse | null;
  /** `data` is the snapshot kept from an earlier visit and has not been
   * re-read since polling resumed. Fine to show; not proof of existence. */
  stale: boolean;
  error: string;
  loading: boolean;
  refreshing: boolean;
  fresh: boolean;
  refresh: () => Promise<void>;
  imageTests: ImageTestResult[];
  rememberImageTest: (result: ImageTestResult) => void;
};

const DashboardDataContext = React.createContext<DashboardDataValue | null>(null);
const DASHBOARD_REFRESH_TIMEOUT_MS = 15_000;
const NO_IMAGE_TESTS: ImageTestResult[] = [];

type DashboardRefreshFlight = {
  contextKey: string;
  controller: AbortController;
  promise: Promise<void>;
};

export function DashboardDataProvider({ enabled, children }: { enabled: boolean; children: React.ReactNode }) {
  const [data, setData] = React.useState<DashboardResponse | null>(null);
  const [failed, setFailed] = React.useState(false);
  const { t } = useLocaleText();
  const [loading, setLoading] = React.useState(enabled);
  const [refreshing, setRefreshing] = React.useState(false);
  const [stale, setStale] = React.useState(false);
  const [clock, setClock] = React.useState(() => Date.now());
  const requestSeq = React.useRef(0);
  const inFlightRef = React.useRef<DashboardRefreshFlight | null>(null);
  const dataRef = React.useRef<DashboardResponse | null>(null);
  const dataContextRef = React.useRef("");
  const actor = useLoginContextKey();
  const { loading: checking, session, sessionWarning } = useAuth();
  // A usable Bearer already scopes the dashboard. Cookie-only logins must
  // still wait for /me before consuming a possible guest preload.
  const local = readAuthState();
  const authLoading = checking && !bearerTokenForRequest(local);
  const email = session?.user?.email || (local.accessToken && local.email);
  const refreshContextKey = `${session?.authenticated || local.accessToken ? "authenticated" : "anonymous"}:${email?.trim().toLowerCase() || "-"}:${actor}`;
  const [tests, setTests] = React.useState<{ context: string; entries: ImageTestResult[] }>();
  const rememberImageTest = React.useCallback((result: ImageTestResult) => {
    if (actor !== loginContextKey(readAuthState()) || refreshContextKey !== dataContextRef.current) return;
    const now = Date.now();
    setTests(previous => ({
      context: refreshContextKey,
      entries: addImageTest(previous?.context === refreshContextKey ? previous.entries : [], result, now),
    }));
  }, [actor, refreshContextKey]);
  React.useEffect(() => {
    if (!tests?.entries.length) return;
    const deadline = Math.min(...tests.entries.map(entry => entry.expiresAt));
    const timer = window.setTimeout(() => {
      const now = Date.now();
      setTests(previous => previous && { ...previous, entries: previous.entries.filter(entry => entry.expiresAt > now) });
    }, Math.max(0, deadline - Date.now()));
    return () => window.clearTimeout(timer);
  }, [tests]);

  const refresh = React.useCallback(() => {
    if (!enabled || authLoading || actor !== loginContextKey(readAuthState())) return Promise.resolve();
    const active = inFlightRef.current;
    if (active?.contextKey === refreshContextKey) return active.promise;
    active?.controller.abort();
    const controller = new AbortController();
    let timedOut = false;
    const operation = (async () => {
      const seq = ++requestSeq.current;
      const initialLoad = dataRef.current == null;
      if (initialLoad) setLoading(true);
      else setRefreshing(true);
      const timeout = window.setTimeout(() => {
        timedOut = true;
        controller.abort();
      }, DASHBOARD_REFRESH_TIMEOUT_MS);
      try {
        const next = await getDashboard(controller.signal);
        if (controller.signal.aborted || seq !== requestSeq.current || actor !== loginContextKey(readAuthState())) return;
        dataRef.current = next;
        setData(next);
        setStale(false);
        setFailed(false);
        setClock(Date.now());
      } catch {
        if (seq !== requestSeq.current) return;
        if (controller.signal.aborted && !timedOut) return;
        setFailed(true);
      } finally {
        window.clearTimeout(timeout);
        if (seq === requestSeq.current) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    })().finally(() => {
      if (inFlightRef.current?.controller === controller) inFlightRef.current = null;
    });
    inFlightRef.current = { contextKey: refreshContextKey, controller, promise: operation };
    return operation;
  }, [actor, authLoading, enabled, refreshContextKey]);

  React.useEffect(() => {
    requestSeq.current += 1;
    inFlightRef.current?.controller.abort();
    inFlightRef.current = null;
    // Leaving Clients only pauses polling. Coming back shows the last snapshot
    // at once and refreshes it; a different account never sees it.
    if (dataContextRef.current !== refreshContextKey) {
      dataContextRef.current = refreshContextKey;
      setTests(undefined);
      dataRef.current = null;
      setData(null);
    }
    setStale(dataRef.current != null);
    setFailed(false);
    setRefreshing(false);
    setLoading(enabled && !authLoading && dataRef.current == null);
    setClock(Date.now());
    if (!enabled || authLoading) return;
    const stopRefresh = bindVisibleInterval(() => void refresh(), 5000);
    const stopClock = bindVisibleInterval(() => setClock(Date.now()), 5000);
    return () => {
      stopRefresh();
      stopClock();
      const active = inFlightRef.current;
      if (active?.contextKey === refreshContextKey) {
        requestSeq.current += 1;
        active.controller.abort();
        inFlightRef.current = null;
      }
    };
  }, [authLoading, enabled, refresh, refreshContextKey]);

  // Gate during render as well as in the effect: the effect runs after paint,
  // and an old owner snapshot must not flash under a new login context.
  const current = !authLoading && actor === loginContextKey(readAuthState()) && dataContextRef.current === refreshContextKey;
  const visibleData = current ? data : null;
  const imageTests = current && tests?.context === refreshContextKey ? tests.entries : NO_IMAGE_TESTS;
  const generatedAt = visibleData ? Date.parse(visibleData.generatedAt) : 0;
  const error = failed && !sessionWarning ? t("home.dashboardUnavailable") : "";
  const fresh = Boolean(visibleData && !failed && Number.isFinite(generatedAt) && clock - generatedAt < 20_000);
  const value = React.useMemo(
    () => ({ data: visibleData, stale: current && stale, error: current ? error : "", loading: !current || loading, refreshing: current && refreshing, fresh, refresh, imageTests, rememberImageTest }),
    [current, visibleData, error, fresh, loading, refresh, refreshing, stale, imageTests, rememberImageTest],
  );
  return <DashboardDataContext.Provider value={value}>{children}</DashboardDataContext.Provider>;
}

export function useDashboardData() {
  const value = React.useContext(DashboardDataContext);
  if (!value) throw new Error("useDashboardData must be used inside DashboardDataProvider");
  return value;
}
