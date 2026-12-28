"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ShareConnectCredentials } from "@/components/dashboard/share-connect-dialog";
import { Dialog, muted } from "@/components/market/token/common";
import { ApiError, testShareConnection } from "@/lib/api";
import { primaryShareAccountApp } from "@/lib/share-app";
import { FixedModel, useDaily, useNow, useTask, useWords } from "./common";
import { callLine, failureCause, failureHint, ownTest, type Call, type TestWindow } from "./connection";
import { planName, type Subscription } from "./model";

export function ConnectDialog({ s, close, changed }: { s: Subscription; close: () => void; changed: () => void }) {
  const w = useWords();
  const app = primaryShareAccountApp([s.appType]);
  const [opened] = React.useState(Date.now);
  // Calls carry the Router's time. A browser clock that runs ahead would miss them all.
  const [skew, setSkew] = React.useState<number>();
  const now = useNow();
  const tests = React.useRef<TestWindow[]>([]);
  const task = useTask();
  const [result, setResult] = React.useState<number | ReturnType<typeof failureCause>>();
  const [call, setCall] = React.useState<Call>();
  const { data } = useDaily<{ call: Call | null; nowMs: number }>(
    call?.ok ? null : `me/subscriptions/${encodeURIComponent(s.id)}/calls` + (skew === undefined ? "" : `?sinceMs=${opened + skew}`), 0, 4000,
  );
  React.useEffect(() => {
    if (data && skew === undefined) setSkew(data.nowMs - Date.now());
    if (!data?.call || skew === undefined || call?.ok) return;
    const next = { ...data.call, atMs: data.call.atMs - skew };
    if (next.atMs === call?.atMs || ownTest(next, tests.current)) return;
    setCall(next);
    if (next.ok) changed();
  }, [data, call, changed, skew]);

  const test = () => task.run(async () => {
    if (!app) return;
    const attempt = { from: Date.now(), until: Infinity };
    tests.current.push(attempt);
    setResult(undefined);
    try {
      const { success, durationMs, failure, response, error } = await testShareConnection(s.shareId, { app });
      if (success) {
        setResult(durationMs);
        changed();
      } else {
        setResult(failureCause(response?.statusCode ?? 0, [failure?.code, error, response?.bodyText].join(" ")));
      }
    } catch (e) {
      setResult(e instanceof ApiError ? failureCause(e.status, [e.code, e.message].join(" ")) : "offline");
    } finally {
      attempt.until = Date.now();
    }
  });
  if (!s.shareName) return null;
  const seconds = typeof result === "number" ? (result / 1000).toFixed(1) : null;
  return (
    <Dialog title={w("接入工具", "Connect a tool")} subtitle={`${planName(s)} · ${s.shareName}`} close={close}>
      <ShareConnectCredentials shareId={s.shareId} subdomain={s.shareName} apps={[s.appType]} models={s.models} sampleModel={s.sampleModel}>
        <FixedModel model={s.fixedModel} />
        <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-xs leading-5 [overflow-wrap:anywhere]">
          <h3 className="font-semibold text-slate-900">{w("确认接通", "Check the connection")}</h3>
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" variant="outline" className="h-9" isDisabled={!app || task.busy} onPress={() => void test()}>
              {task.busy ? w("正在测试…", "Testing…") : w("测试连接", "Test connection")}
            </Button>
            <span className={muted}>{w("会用掉一点点额度", "Uses a small amount of quota")}</span>
          </div>
          {result !== undefined && (typeof result === "number" ? (
            <p role="status" className="text-emerald-800">{w(`Share 可以用，用时 ${seconds} 秒`, `Share is ready. Response time was ${seconds} s.`)}</p>
          ) : <p role="status" className="text-amber-800">{failureHint(result, w)}</p>)}
          <p aria-live="polite" className={call ? (call.ok ? "text-emerald-800" : "text-amber-800") : muted}>
            {callLine(call, opened, now, w)}
          </p>
        </section>
      </ShareConnectCredentials>
    </Dialog>
  );
}
