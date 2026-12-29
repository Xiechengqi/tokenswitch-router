"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, getZenObservations } from "@/lib/api";
import { zenHistory, type ZenSnapshot } from "@/lib/zen-observations";

const names = { opencode: "OpenCode", codex: "Codex", "claude-code": "Claude Code" };
const prefix = "dashboard.connectDialog.zenHistory.";
type Props = {
  app: "claude" | "codex";
  model: string;
  providerId: string;
  shareId: string;
  isCurrentActor: () => boolean;
};

export function ZenObservations({ app, model, providerId, shareId, isCurrentActor }: Props) {
  const { t } = useLocaleText();
  const [snapshot, setSnapshot] = React.useState<ZenSnapshot>();
  const [status, setStatus] = React.useState<"loading" | "unavailable" | "changed" | "busy" | "ready">("loading");
  const [now, setNow] = React.useState(0);
  const active = React.useRef<AbortController | null>(null);
  const stop = React.useCallback(() => {
    active.current?.abort();
    active.current = null;
  }, []);
  React.useEffect(() => stop, [stop]);

  const load = async () => {
    if (!isCurrentActor()) return;
    stop();
    setStatus("loading");
    setSnapshot(undefined);
    const controller = new AbortController();
    active.current = controller;
    try {
      const value = await getZenObservations(shareId, app, providerId, model, controller.signal);
      if (controller.signal.aborted || !isCurrentActor()) return;
      setNow(Date.now());
      setSnapshot(value);
      setStatus("ready");
    } catch (error) {
      if (controller.signal.aborted || !isCurrentActor()) return;
      const code = error instanceof ApiError ? error.status : undefined;
      setStatus(code === 409 ? "changed" : code === 429 ? "busy" : "unavailable");
    } finally {
      if (active.current === controller) active.current = null;
    }
  };

  // Age out local rows, never poll the inference or diagnostic paths.
  React.useEffect(() => {
    if (!snapshot) return;
    const timer = window.setInterval(() => setNow(Date.now()), 5000);
    return () => window.clearInterval(timer);
  }, [snapshot]);

  const rows = snapshot && zenHistory(snapshot, app, model, now);
  const notice = status === "ready" ? "unavailable" : status;
  const clients = app === "codex" ? (["opencode", "codex", "other"] as const) : (["claude-code", "other"] as const);
  const groups = new Set([...clients, ...(rows ?? []).map(row => row.client)]);
  return (
    <details className="min-w-0 text-xs text-slate-700" onToggle={event => {
      if (event.currentTarget.open) void load();
      else { stop(); setSnapshot(undefined); setStatus("loading"); }
    }}>
      <summary className="cursor-pointer rounded-md py-2 font-semibold focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
        {t(`${prefix}title`)}
      </summary>
      <div className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 leading-5">
        <div className="flex min-w-0 items-center justify-between gap-2">
          <code className="min-w-0 break-all font-medium text-slate-900">{model}</code>
          <Button size="sm" className="h-9 shrink-0" variant="outline" isDisabled={status === "loading"} onPress={() => void load()}>
            <RefreshCw aria-hidden="true" className="size-3.5" />{t(`${prefix}refresh`)}
          </Button>
        </div>
        {status !== "ready" || !rows ? (
          <p role="status">{t(`${prefix}${notice}`)}</p>
        ) : (
          <>
            <p className="text-slate-600">{t(`${prefix}hint`)}</p>
            {[...groups].map(client => {
              const items = rows.filter(row => row.client === client);
              return <div key={client} className="grid gap-1 border-t border-slate-200 pt-2">
                <p className="font-medium text-slate-900">{client === "other" ? t(`${prefix}other`) : names[client]}</p>
                {!items.length && <p>{t(`${prefix}empty`)}</p>}
                {items.map((row, i) => (
                  <div key={i} className="grid min-w-0 gap-0.5 break-words tabular-nums">
                    <p className={row.outcome === "completed" ? "text-emerald-800" : "text-amber-900"}>
                      {new Date(row.atMs).toLocaleTimeString()} · {t(`${prefix}${row.modelCheck === "mismatch" ? "mismatch" : row.outcome}`)}
                      {row.operation !== "request" && <> · {t(`${prefix}${row.operation}`)}</>}
                      {row.cause && <> · {t(`${prefix}${row.cause}`)}</>}
                    </p>
                    <p className="text-slate-600">
                      {row.version && <>v{row.version} · </>}{row.surface} · {t(`${prefix}attempts`, { count: row.attempts })}
                      {row.upstreamStatus != null && <> · HTTP {row.upstreamStatus}</>}
                      {row.firstTokenMs != null && <> · {t(`${prefix}first`, { ms: row.firstTokenMs })}</>}
                    </p>
                    {row.diagnostics?.reason && <p className="text-amber-900">{t(`${prefix}${row.diagnostics.reason}`)}</p>}
                    {row.diagnostics && <p className="text-slate-600">
                      {[
                        row.diagnostics.wire && t(`${prefix}wire`, { wire: row.diagnostics.wire }),
                        ...(["runtimeMs", "queueMs", "headersMs", "firstOutputMs", "totalMs"] as const).map(key => {
                          const ms = row.diagnostics?.[key];
                          return ms != null ? t(`${prefix}${key}`, { ms }) : null;
                        }),
                      ].filter(Boolean).join(" · ")}
                    </p>}
                    {row.retryable === false && (row.outcome === "free_lane_gate" || row.cause === "free_lane_gate") &&
                      <p>{t("dashboard.connectDialog.zenHistory.noRetry")}</p>}
                    {row.waitUntilMs != null && row.waitUntilMs > now &&
                      <p>{t(row.retryable ? "dashboard.connectDialog.zenHistory.rateWait" : "dashboard.connectDialog.zenHistory.wait", { time: new Date(row.waitUntilMs).toLocaleString() })}</p>}
                  </div>
                ))}
              </div>;
            })}
            <p className="text-slate-600">{t(`${prefix}limits`)}</p>
          </>
        )}
      </div>
    </details>
  );
}
