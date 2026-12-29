"use client";

import { Alert, Button, Card } from "@heroui/react";
import { CircleDot, Download, Loader2, Search } from "lucide-react";
import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, downloadRouterLog, getRouterLogs } from "@/lib/api";
import { readAuthState } from "@/lib/auth";
import {
  LIVE_LIMIT, addLiveLog, logIssueText, logResultsText, routerLogParams,
  type LogIssue, type RouterLogEntry, type RouterLogPage, type RouterLogScope,
} from "@/lib/router-log";
import { cn } from "@/lib/utils";
import { RouterLogRow } from "./router-log-row";

function filterButton(selected: boolean) {
  return cn(
    "inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
    selected ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
  );
}

export function LogsPanel() {
  const { t } = useLocaleText();
  const [scope, setScope] = React.useState<RouterLogScope>("problems");
  const [search, setSearch] = React.useState("");
  const [query, setQuery] = React.useState("");
  const [live, setLive] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [downloadFailed, setDownloadFailed] = React.useState(false);

  React.useEffect(() => {
    const timer = window.setTimeout(() => setQuery(search.trim()), 250);
    return () => window.clearTimeout(timer);
  }, [search]);

  async function download() {
    setBusy(true);
    setDownloadFailed(false);
    try {
      await downloadRouterLog(scope);
    } catch {
      setDownloadFailed(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card className="min-w-0 rounded-lg">
      <Card.Content className="grid min-w-0 grid-cols-1 gap-3">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3 className="shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500">{t("logs.title")}</h3>
          <div role="group" aria-label={t("logs.title")} className="flex min-w-0 flex-1 basis-full items-center gap-1 overflow-x-auto sm:basis-auto">
            {(["problems", "all"] as const).map((value) => (
              <button key={value} type="button" aria-pressed={value === scope} className={filterButton(value === scope)}
                onClick={() => setScope(value)}>
                {t(`logs.${value}`)}
              </button>
            ))}
          </div>
          <label className="flex h-9 min-w-0 grow basis-44 items-center gap-1.5 rounded-md border border-input bg-white px-2.5 focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring sm:grow-0">
            <Search className="size-3.5 shrink-0 text-slate-500" aria-hidden />
            <input type="search" maxLength={200} value={search} aria-label={t("logs.search")} placeholder={t("logs.search")}
              onChange={(event) => setSearch(event.target.value)} className="min-w-0 flex-1 bg-transparent text-xs outline-none" />
          </label>
          <button type="button" aria-pressed={live} className={filterButton(live)} onClick={() => setLive((value) => !value)}>
            <CircleDot className="size-3.5" aria-hidden />{t("logs.live")}
          </button>
          <Button size="sm" variant="outline" className="h-9 shrink-0" onPress={download} isDisabled={busy}>
            {busy ? <Loader2 className="size-4 animate-spin" /> : <Download className="size-4" />}
            {t("logs.download")}
          </Button>
        </div>
        <p className="text-xs leading-5 text-slate-600">{t("logs.description")}</p>
        {downloadFailed && <Alert status="danger">{logIssueText(t, "downloadFailed")}</Alert>}
        <LogResults key={JSON.stringify([scope, query, live])} scope={scope} query={query} live={live} />
      </Card.Content>
    </Card>
  );
}

function LogResults({ scope, query, live }: { scope: RouterLogScope; query: string; live: boolean }) {
  const { t, locale } = useLocaleText();
  const [page, setPage] = React.useState<RouterLogPage | null>(null);
  const [request, setRequest] = React.useState<{ before?: string }>({});
  const [loading, setLoading] = React.useState(true);
  const [failure, setFailure] = React.useState<LogIssue | null>(null);
  const [streamIssue, setStreamIssue] = React.useState<LogIssue | null>(null);

  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setLoading(true);
    setFailure(null);
    getRouterLogs(scope, query, request.before, signal).then((result) => {
      if (signal.aborted) return;
      setPage((current) => {
        if (!current || !request.before) return result;
        const lines = [...current.lines, ...result.lines];
        return { ...result, lines: live ? lines.slice(0, LIVE_LIMIT) : lines };
      });
    }).catch((error) => {
      if (!signal.aborted) setFailure(error instanceof ApiError && error.status === 409 ? "expired" : "readFailed");
    }).finally(() => {
      if (!signal.aborted) setLoading(false);
    });
    return () => controller.abort();
  }, [scope, query, request, live]);

  const streaming = live && page !== null;
  React.useEffect(() => {
    if (!streaming) return;
    let source: EventSource;
    let timer: number;
    function connect() {
      const params = routerLogParams(scope);
      const token = readAuthState().accessToken;
      if (token) params.set("accessToken", token);
      source = new EventSource(`/v1/admin/logs/router/tail?${params}`);
      function reconnect(issue: LogIssue) {
        source.close();
        setStreamIssue(issue);
        timer = window.setTimeout(connect, 3000);
      }
      source.addEventListener("ready", () => setStreamIssue(null));
      source.addEventListener("reset", () => setRequest({}));
      source.addEventListener("missing", () => reconnect("streamFailed"));
      source.onerror = (event) => reconnect(event instanceof MessageEvent ? "streamFailed" : "disconnected");
      source.addEventListener("line", (event) => {
        const entry: RouterLogEntry = JSON.parse((event as MessageEvent).data);
        setPage((current) => {
          if (!current) return current;
          const lines = addLiveLog(current.lines, entry, query);
          return lines === current.lines ? current : { ...current, lines };
        });
      });
    }
    connect();
    return () => {
      window.clearTimeout(timer);
      source.close();
    };
  }, [streaming, query, scope]);

  const hasLines = !!page?.lines.length;
  const full = live && (page?.lines.length ?? 0) >= LIVE_LIMIT;
  const notice = page && !loading && !failure && !streamIssue ? logResultsText(t, scope, query, page) : "";
  return (
    <>
      {streamIssue && <Alert status="warning">{logIssueText(t, streamIssue)}</Alert>}
      {hasLines && (
        <ol className="min-w-0 divide-y divide-slate-200 rounded-lg border border-slate-300">
          {page.lines.map(({ id, line }) => <RouterLogRow key={id} line={line} locale={locale} />)}
        </ol>
      )}
      {notice && <p role="status" className={hasLines ? "text-xs text-slate-600" : "rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500"}>{notice}</p>}
      {failure ? (
        <div className="grid gap-2">
          <Alert status="danger">{logIssueText(t, failure)}</Alert>
          <Button size="sm" variant="outline" className="h-9 justify-self-center" onPress={() => setRequest(failure === "expired" ? {} : { ...request })}>
            {t(failure === "expired" ? "logs.searchAgain" : "common.retry")}
          </Button>
        </div>
      ) : loading ? (
        <p role="status" className="py-3 text-center text-sm text-slate-600">{t("common.loading")}</p>
      ) : full ? (
        <p className="text-center text-xs text-slate-600">{t("logs.liveLimit")}</p>
      ) : page?.nextBefore ? (
        <Button size="sm" variant="outline" className="h-9 justify-self-center" onPress={() => setRequest({ before: page.nextBefore! })}>
          {t("logs.earlier")}
        </Button>
      ) : null}
    </>
  );
}
