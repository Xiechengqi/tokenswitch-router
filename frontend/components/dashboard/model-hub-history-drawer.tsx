"use client";

import * as React from "react";
import { Button, Drawer } from "@heroui/react";
import { History, Loader2 } from "lucide-react";
import { getModelRoutingHistory } from "@/lib/api";
import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import type { ModelRoutingLayer } from "@/lib/model-routing";
import { restoreRoutingVersion, routingHistoryRows, shareDisplayName, type RoutingDraft } from "@/lib/model-routing-view";
import type { ModelRoutingApp, ModelRoutingHistoryPage, UserModelRoutingShare } from "@/lib/types";
import { focusRing } from "./model-hub-request-row";
import { chip, gatewayHistoryDate } from "./model-hub-requests";
import { routingEditText } from "./model-hub-save-bar";
import { modelHubLayerName } from "./model-hub-tool-list";

export type HistorySnapshot = { page: ModelRoutingHistoryPage; loading: boolean; error: string | null };
type Props = {
  layer: ModelRoutingLayer; saved: RoutingDraft; shares: UserModelRoutingShare[];
  unsaved: boolean; busy: boolean; conflict: boolean;
  onClose: () => void; onRestore: (result: ReturnType<typeof restoreRoutingVersion>) => void;
  protocolLabel: (app: ModelRoutingApp) => string; locale: AppLocale; t: (key: MessageKey, values?: MessageValues) => string;
};
const action = `h-9 !outline-offset-[-2px] pointer-coarse:h-11 ${focusRing}`;

/** One instance per opening and signed-in actor. A failed append keeps both
 * the earlier page and its cursor so Retry makes the same request. */
export function modelRoutingHistory(fetchPage = getModelRoutingHistory) {
  let snapshot: HistorySnapshot = { page: { versions: [], next: null }, loading: true, error: null };
  let active: AbortController | undefined;
  const listeners = new Set<() => void>();
  const update = (value: HistorySnapshot) => { snapshot = value; listeners.forEach(notify => notify()); };
  const load = async () => {
    active?.abort();
    const request = new AbortController();
    active = request;
    const { page } = snapshot;
    update({ page, loading: true, error: null });
    try {
      const data = await fetchPage(page.next, request.signal);
      if (request.signal.aborted) return;
      // Older Routers may return the web app for an unknown URL.
      if (!Array.isArray(data?.versions) || data.versions.some(v =>
        !Array.isArray(v?.routes) || !Array.isArray(v.agentLayers) || !Number.isFinite(Date.parse(v.createdAt)))) {
        update({ page, loading: false, error: "" });
        return;
      }
      update({ page: { versions: [...page.versions, ...data.versions], next: data.next }, loading: false, error: null });
    } catch (error) {
      if (!request.signal.aborted) update({ page, loading: false, error: error instanceof Error ? error.message : String(error) });
    }
  };
  return {
    snapshot: () => snapshot, load, cancel: () => active?.abort(),
    subscribe(notify: () => void) {
      listeners.add(notify);
      return () => { listeners.delete(notify); };
    },
  };
}

export function ModelHubHistoryDrawer(props: Props) {
  const [history] = React.useState(() => modelRoutingHistory());
  const snapshot = React.useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot);
  React.useEffect(() => {
    void history.load();
    return history.cancel;
  }, [history]);
  return <ModelHubHistoryView {...props} snapshot={snapshot} load={history.load}
    onClose={() => { history.cancel(); props.onClose(); }} />;
}

export function ModelHubHistoryView({ layer, saved, shares, unsaved, busy, conflict, onClose, onRestore, locale, t, protocolLabel, snapshot, load }:
  Props & { snapshot: HistorySnapshot; load: () => void }) {
  const { page, loading, error } = snapshot;
  const [all, setAll] = React.useState(false);
  const [expanded, setExpanded] = React.useState<number[]>([]);
  const scope = all ? "all" : layer;
  const tool = modelHubLayerName(layer, t);
  const date = React.useMemo(() => gatewayHistoryDate(locale), [locale]);
  const full = React.useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "full", timeStyle: "long" }), [locale]);
  const byId = React.useMemo(() => new Map(shares.map(share => [share.shareId, share])), [shares]);
  const name = (id: string) => shareDisplayName(byId.get(id), t("gateway.history.missing"));
  const changes = React.useMemo(() => routingHistoryRows(page, scope), [page, scope]);
  const rows = React.useMemo(() => changes.map(row => ({
    ...row, result: row.target && restoreRoutingVersion(saved, shares, row.target, scope),
  })), [changes, scope, saved, shares]);
  return <Drawer.Backdrop isOpen onOpenChange={open => { if (!open) onClose(); }}>
    <Drawer.Content placement="right"><Drawer.Dialog className="w-full max-w-xl bg-card text-foreground">
      <Drawer.CloseTrigger />
      <Drawer.Header><Drawer.Heading className="flex items-center gap-2.5 pr-12 text-base">
        <History className="size-5" aria-hidden />{t("gateway.history.title")}
      </Drawer.Heading></Drawer.Header>
      <Drawer.Body className="grid min-w-0 content-start gap-3 overflow-y-auto pb-6 text-sm" aria-busy={loading}>
        {saved.agentLayers?.length ? <>
          <div role="group" aria-label={t("gateway.requests.tools")} className="flex flex-wrap gap-1.5">
            {[false, true].map(value => <button key={String(value)} type="button" aria-pressed={all === value}
              onClick={() => setAll(value)} className={chip(all === value)}>{value ? t("gateway.requests.all") : tool}</button>)}
          </div>
          {!all && <p className="text-xs text-slate-600">{t(layer === "default" ? "gateway.history.defaults" : "gateway.history.only", { tool })}</p>}
        </> : null}
        {unsaved || conflict ? <p role="status" className="text-xs text-slate-600">
          {t(conflict ? "modelHub.remoteChanged" : "gateway.history.unsaved")}
        </p> : null}
        {rows.length ? <ol className="min-w-0 divide-y divide-slate-200">{rows.map(({ revision, createdAt, current, edits, result }) => {
          const time = new Date(createdAt);
          const reason = !result ? null : result.allUnavailable ? "gateway.history.unavailable"
            : !result.changed ? "gateway.history.same" : result.tooMany ? "modelHub.command.too_many_total_routes" : null;
          const more = edits.length > 4 && !expanded.includes(revision);
          return <li key={revision} className="grid min-w-0 justify-items-start gap-2 py-4">
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <time className="font-mono tabular-nums text-slate-600" dateTime={createdAt}
                title={full.format(time)}>{date.format(time)}</time>
              {current && <span className="rounded-md bg-slate-100 px-2 py-0.5 font-medium text-slate-700">{t("gateway.history.current")}</span>}
            </div>
            {!edits.length && <p className="text-xs text-slate-500">{t("gateway.history.expired")}</p>}
            {(more ? edits.slice(0, 4) : edits).map(edit => {
              const { place, text } = routingEditText(edit, protocolLabel(edit.app), name, t);
              return <p key={edit.key} className="grid min-w-0 text-[13px] text-slate-900 [overflow-wrap:anywhere]">
                <span className="text-xs text-slate-500">{place}</span>{text}
              </p>;
            })}
            {more && <Button size="sm" variant="ghost" className={action} onPress={() => setExpanded(ids => [...ids, revision])}>
              {t("gateway.history.more", { count: edits.length - 4 })}
            </Button>}
            {result && <div className="flex min-w-0 flex-wrap items-center gap-2">
              <Button size="sm" variant="outline" className={action} isDisabled={busy || conflict || unsaved || !!reason}
                onPress={() => onRestore(result)}>{t(current ? "gateway.history.undo" : "gateway.history.restore")}</Button>
              {reason && <span className="text-xs text-slate-500">{t(reason)}</span>}
            </div>}
          </li>;
        })}</ol> : !loading && error === null && !page.next ?
          <p className="py-10 text-center text-slate-500">{t("gateway.history.empty")}</p> : null}
        {loading ? <p role="status" className="flex items-center gap-2 py-4 text-slate-600">
          <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />{t("common.loading")}
        </p> : error !== null ? <div className="grid min-w-0 justify-items-start gap-2">
          <p role="alert" className="text-rose-700 [overflow-wrap:anywhere]">{t("gateway.history.failed")} {error || t("gateway.history.invalid")}</p>
          <Button size="sm" variant="outline" className={action} onPress={load}>{t("common.retry")}</Button>
        </div> : page.next ? <Button size="sm" variant="outline" className={action} onPress={load}>{t("gateway.history.older")}</Button> : null}
      </Drawer.Body>
    </Drawer.Dialog></Drawer.Content>
  </Drawer.Backdrop>;
}
