"use client";

import { Alert, Button } from "@heroui/react";
import { Check, ChevronDown, ChevronLeft, ChevronRight, Copy, Loader2, RefreshCw, X } from "lucide-react";
import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { ApiError, getShareRecentErrors } from "@/lib/api";
import type { ShareRecentError, ShareRecentErrorsResponse } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { scrollInModalBody } from "@/lib/scroll-in-modal";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import { EmptyBlock } from "@/components/dashboard/drawer-panels";
import { ShareEditSection } from "./share-edit-section";

type PanelProps = { shareId: string; t: TFn };
type Navigation = { statusCode?: number; limit?: number; cursor?: string; previous: string[] };

const field = "h-9 min-w-0 rounded-lg border border-input bg-white px-2 text-xs text-slate-800 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const columns = "min-w-0 items-center gap-x-3 gap-y-1 sm:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)_minmax(0,1fr)]";

function captureReasonLabel(reason: string, t: TFn) {
  switch (reason) {
    case "buffered":
    case "sse_not_buffered":
    case "empty_body":
    case "read_failed":
    case "router_local":
      return t(`dashboard.shareRecentErrors.reason.${reason}`);
    default:
      return reason;
  }
}

function CopyAction({ text, label, t }: { text: string; label: string; t: TFn }) {
  const [feedback, setFeedback] = React.useState<"copied" | "failed" | null>(null);
  React.useEffect(() => {
    if (!feedback) return;
    const timer = window.setTimeout(() => setFeedback(null), 1800);
    return () => window.clearTimeout(timer);
  }, [feedback]);
  return (
    <span className="inline-flex max-w-full items-center gap-1" title={label}>
      <Button size="sm" variant="ghost" className="h-9" isIconOnly aria-label={label}
        onPress={async () => {
          try {
            await navigator.clipboard.writeText(text);
            setFeedback("copied");
          } catch {
            setFeedback("failed");
          }
        }}>
        {feedback === "copied" ? <Check className="size-4 text-emerald-700" /> : <Copy className="size-4" />}
      </Button>
      <span role="status" className={feedback === "failed" ? "text-rose-800" : "sr-only"}>
        {feedback && t(feedback === "failed" ? "common.copyFailed" : "common.copySuccess")}
      </span>
    </span>
  );
}

function ErrorDetails({ item, history, t }: { item: ShareRecentError; history: boolean; t: TFn }) {
  return (
    <div className="min-w-0 space-y-1 break-words px-3 pb-3 text-xs text-slate-600">
      {history && item.requestId && (
        <div className="flex min-w-0 items-center gap-2">
          <span className="break-all font-mono">{t("dashboard.shareRecentErrors.requestId")} · {item.requestId}</span>
          <CopyAction t={t} text={item.requestId} label={t("dashboard.shareRecentErrors.copyId")} />
        </div>
      )}
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        {history && (item.requestSource === "user" || item.requestSource === "dashboard_test") &&
          <span>{t(`dashboard.shareRecentErrors.source.${item.requestSource}`)}</span>}
        {history && item.contentType && <span className="break-all">{item.contentType}</span>}
        <span>{captureReasonLabel(item.bodyCaptureReason, t)}</span>
        {item.bodyTruncated && <span className="text-amber-800">{t("dashboard.shareRecentErrors.truncated")}</span>}
        {history && item.bodyText.trim() && <CopyAction t={t} text={item.bodyText} label={t("dashboard.shareRecentErrors.copyBody")} />}
      </div>
      {item.bodyText.trim() && (
        <pre className="max-h-44 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-slate-300 bg-slate-50 p-2.5 font-mono text-[11px] leading-5 text-slate-800">
          {item.bodyText}
        </pre>
      )}
    </div>
  );
}

function ErrorRow({ item, history, first, t }: { item: ShareRecentError; history: boolean; first: boolean; t: TFn }) {
  const summary = (
    <>
      <span className="flex min-w-0 items-center gap-2">
        {history && <ChevronDown className="size-4 shrink-0 text-slate-600 group-open:rotate-180" aria-hidden />}
        <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <span className="shrink-0 rounded-md bg-rose-50 px-1.5 py-0.5 font-semibold tabular-nums text-rose-800">
            {t("dashboard.shareRecentErrors.status", { code: item.statusCode })}
          </span>
          <span className="break-all font-mono text-[11px]">{[item.method, item.path].filter(Boolean).join(" ") || "—"}</span>
        </span>
      </span>
      <span className="break-all text-slate-700">{item.callerEmail || t("dashboard.shareRecentErrors.anonymous")}</span>
      <time className="text-slate-600 sm:text-right" dateTime={item.capturedAt}>{formatDateTime(item.capturedAt)}</time>
    </>
  );
  const detail = <ErrorDetails item={item} history={history} t={t} />;
  if (!history) return <div><div className={`${columns} grid p-3`}>{summary}</div>{detail}</div>;
  return (
    <details className="group" open={first}>
      <summary className={`${columns} grid cursor-pointer list-none p-3 hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden`}>
        {summary}
      </summary>
      {detail}
    </details>
  );
}

function StatusFilter({ codes, value, onChange, t }: {
  codes: number[]; value?: number; onChange: (value?: number) => void; t: TFn;
}) {
  const list = React.useId();
  const [input, setInput] = React.useState(value?.toString() ?? "");
  const valid = (raw: string) => !raw || /^[13-9]\d{2}$/.test(raw);
  function change(raw: string) {
    setInput(raw);
    if (valid(raw)) onChange(raw ? Number(raw) : undefined);
  }
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <label className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-slate-700">
        {t("dashboard.shareRecentErrors.code")}
        <input className={`${field} w-32`} list={list} inputMode="numeric" maxLength={3}
          value={input} placeholder={t("dashboard.shareRecentErrors.allCodes")}
          aria-invalid={!valid(input)} onFocus={(event) => event.target.select()}
          onBlur={() => { if (!valid(input)) setInput(value?.toString() ?? ""); }}
          onKeyDown={(event) => { if (event.key === "Enter") event.preventDefault(); }}
          onChange={(event) => change(event.target.value)} />
        <datalist id={list}>{codes.map(code => <option key={code} value={code} />)}</datalist>
      </label>
      {input && <Button variant="ghost" size="sm" isIconOnly className="h-9" aria-label={t("dashboard.shareRecentErrors.allCodes")} onPress={() => change("")}>
        <X className="size-4" />
      </Button>}
      {!valid(input) && <span className="basis-full text-xs text-rose-800" role="status">{t("dashboard.shareRecentErrors.invalidCode")}</span>}
    </div>
  );
}

export function ShareRecentErrorsPanel({ shareId, t }: PanelProps) {
  const { session } = useAuth();
  // Never retain a previous viewer's rows or cursors during a session change.
  const key = JSON.stringify([shareId, session?.user?.id, session?.isAdmin, session?.canManageFinance]);
  return <ErrorPanel key={key} shareId={shareId} t={t} />;
}

function ErrorPanel({ shareId, t }: PanelProps) {
  const [nav, setNav] = React.useState<Navigation>({ previous: [] });
  const [page, setPage] = React.useState<ShareRecentErrorsResponse>();
  const [error, setError] = React.useState("");
  const [loading, setLoading] = React.useState(true);
  const list = React.useRef<HTMLDivElement>(null);
  const history = page?.mode === "history" && !!page.canViewErrorHistory;
  const limit = nav.limit ?? 10;
  const items = page?.errors ?? [];

  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setLoading(true);
    setError("");
    getShareRecentErrors(shareId, nav, signal).then(result => {
      if (signal.aborted) return;
      setPage(current => result.mode === "history" ? {
        ...result,
        availableStatusCodes: result.availableStatusCodes ?? current?.availableStatusCodes,
      } : result);
      setLoading(false);
    }).catch(reason => {
      if (signal.aborted) return;
      setPage(undefined);
      // Role changes and ownership transfers invalidate open pages. Resolve
      // privileges afresh without passing any private history parameters.
      if (reason instanceof ApiError && nav.limit &&
          (reason.status === 401 || reason.status === 403 || (nav.cursor && reason.status === 400))) {
        setNav({ previous: [] });
        return;
      }
      setError(reason instanceof Error ? reason.message : String(reason));
      setLoading(false);
    });
    return () => controller.abort();
  }, [shareId, nav]);

  function firstPage(statusCode?: number, size = limit) {
    setNav(history ? { previous: [], statusCode, limit: size } : { previous: [] });
  }
  function navigate(cursor: string, previous: string[]) {
    if (list.current) scrollInModalBody(list.current);
    setNav({ ...nav, limit, cursor, previous });
  }

  return (
    <ShareEditSection
      title={t(history ? "dashboard.shareRecentErrors.history" : "dashboard.shareRecentErrors.title")}
      hint={t(history ? "dashboard.shareRecentErrors.historyHint" : "dashboard.shareRecentErrors.description")}
      actions={
        <Button size="sm" variant="ghost" isIconOnly className="h-9"
          aria-label={t(history ? "dashboard.shareRecentErrors.refreshHistory" : "dashboard.shareRecentErrors.refresh")}
          onPress={() => firstPage(nav.statusCode)} isDisabled={loading}>
          <RefreshCw className={`size-4 ${loading ? "animate-spin" : ""}`} />
        </Button>
      }
    >
      {history && (
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <StatusFilter codes={page.availableStatusCodes ?? []} value={nav.statusCode} t={t}
            onChange={code => firstPage(code)} />
          <span className="text-xs text-slate-600">{t("dashboard.shareRecentErrors.retention", { days: page.retentionDays ?? 3 })}</span>
        </div>
      )}
      <div ref={list} aria-busy={loading} className="min-w-0">
        {error ? <Alert status="danger">{error}</Alert> : loading ? (
          <EmptyBlock>
            <span className="inline-flex items-center gap-2" role="status">
              <Loader2 className="size-4 animate-spin" />{t("dashboard.shareRecentErrors.loading")}
            </span>
          </EmptyBlock>
        ) : !items.length ? (
          <EmptyBlock>{nav.statusCode ? t("dashboard.shareRecentErrors.filteredEmpty", { code: nav.statusCode }) : t("dashboard.shareRecentErrors.empty")}</EmptyBlock>
        ) : (
          <div className="divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-300 text-xs text-slate-800">
            <div className={`${columns} hidden bg-slate-50 px-3 py-2 font-medium text-slate-600 sm:grid`}>
              <span>{t("dashboard.shareRecentErrors.request")}</span>
              <span>{t("dashboard.shareRecentErrors.caller")}</span>
              <span className="text-right">{t("dashboard.shareRecentErrors.time")}</span>
            </div>
            {items.map((item, i) => <ErrorRow key={item.id} item={item} history={history} first={i === 0} t={t} />)}
          </div>
        )}
      </div>
      {history && (
        <nav aria-label={t("dashboard.shareRecentErrors.pagination")} className="flex flex-wrap items-center justify-between gap-2">
          <label className="flex items-center gap-2 text-xs text-slate-600">
            {t("dashboard.shareRecentErrors.pageSize")}
            <select className={field} value={limit} onChange={e => firstPage(nav.statusCode, Number(e.target.value))}>
              {[10, 20, 50].map(size => <option key={size}>{size}</option>)}
            </select>
          </label>
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <Button variant="outline" size="sm" className="h-9 min-w-9 px-2" aria-label={t("common.previous")} isDisabled={loading || !nav.previous.length}
              onPress={() => navigate(nav.previous[nav.previous.length - 1], nav.previous.slice(0, -1))}>
              <ChevronLeft className="size-4" /><span className="hidden sm:inline">{t("common.previous")}</span>
            </Button>
            <span className="text-xs tabular-nums text-slate-600" aria-live="polite">
              {t("dashboard.shareRecentErrors.page", { page: nav.previous.length + 1 })}
            </span>
            <Button variant="outline" size="sm" className="h-9 min-w-9 px-2" aria-label={t("common.next")} isDisabled={loading || !page.nextCursor || !page.pageCursor}
              onPress={() => {
                if (page.nextCursor && page.pageCursor) navigate(page.nextCursor, [...nav.previous, page.pageCursor]);
              }}>
              <span className="hidden sm:inline">{t("common.next")}</span><ChevronRight className="size-4" />
            </Button>
          </div>
        </nav>
      )}
    </ShareEditSection>
  );
}
