"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { ShareConnectCredentials } from "@/components/dashboard/share-connect-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog } from "@/components/market/token/common";
import { getUserModelRouting, replaceUserModelRouting } from "@/lib/api";
import { AuthError, readAuthState } from "@/lib/auth";
import { useCachedResource } from "@/lib/cached-resource";
import { DASHBOARD_GATEWAY_PATH } from "@/lib/dashboard-nav";
import type { MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, MAX_MODEL_ROUTE_TARGETS, isWildcardModel } from "@/lib/model-routing";
import { loginContextKey } from "@/lib/password-auth";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import type { ModelRoutingApp, ReplaceUserModelRoutingRequest } from "@/lib/types";
import { useLoginContextKey } from "@/lib/use-login-context";
import { DailyBuyer, sub, useNow, useTask } from "./common";
import { appendToGateway, gatewayAlternative, gatewayGroups, orderedSubscriptions, otherKindInQueue, queueRows, saveGateway, suggestGateway } from "./gateway";
import { familyName, type Subscription } from "./model";

export function useDailyGateway(enabled = true) {
  const actor = useLoginContextKey();
  const routing = useCachedResource(enabled ? `daily-gateway:${actor}` : null, getUserModelRouting, { pollMs: 15_000 });
  const replace = (input: ReplaceUserModelRoutingRequest) => {
    // A conflict may have spanned a sign-in change in another tab.
    if (actor !== loginContextKey(readAuthState())) throw new AuthError("Login changed");
    return replaceUserModelRouting(input);
  };
  return { ...routing, replace };
}

type Routing = ReturnType<typeof useDailyGateway>;

/** The same queue before and after a single add or a batch confirmation. */
export function GatewayQueue({ routing, app, selected, close }: {
  routing: Routing; app: ModelRoutingApp; selected: Subscription[]; close?: () => void;
}) {
  const { t } = useLocaleText();
  const { items = [], policy } = React.useContext(DailyBuyer);
  const now = useNow();
  const task = useTask();
  const [issue, setIssue] = React.useState<MessageKey>();
  const profile = routing.data!;
  const ids = selected.map(s => s.shareId);
  const plan = appendToGateway(profile, app, ids);
  const rows = queueRows(profile, plan, [...items, ...selected], now, policy?.trialUsdMicros ?? 1_000_000);
  const connected = !plan.input && !plan.error;
  const expiring = plan.route?.strategy === "expiring";
  const batch = !!close;
  const first = selected[0];
  const exact = profile.routes.filter(r => r.appType === app && !isWildcardModel(r.requestedModel)).length;
  const agents = profile.agentLayers?.filter(layer => layer.routes.some(r => r.appType === app))
    .map(layer => AGENT_DISPLAY_NAMES[layer.agentKey] || layer.agentKey);
  const save = () => task.run(async () => {
    setIssue(undefined);
    const result = await saveGateway(profile, app, ids, { read: getUserModelRouting, replace: routing.replace });
    routing.mutate(current => current && current.revision > result.profile.revision ? current : result.profile);
    setIssue(result.error);
    if (result.error === "shareMarket.gateway.conflict") void routing.refresh();
  });
  // A batch holds one kind already.
  const mixed = !batch && otherKindInQueue(first, profile, plan.saved);
  const error = mixed ? undefined : plan.error ?? issue;
  const action = plan.input && !mixed && (
    <Button variant="primary" className={batch ? "min-h-11 px-6" : "h-9 w-fit"} isDisabled={task.busy} onPress={() => void save()}>
      {t(batch ? "common.save" : "shareMarket.gateway.add")}
    </Button>
  );
  const content = <>
    {!batch && <p>{t(mixed ? "shareMarket.gateway.otherKind" : "shareMarket.gateway.hint")}</p>}
    {connected ? (
      <p role="status" className="font-medium text-emerald-800">
        {batch ? t("shareMarket.gateway.saved") : t("shareMarket.gateway.connected", { position: rows.findIndex(row => row.id === first.shareId) + 1 })}
      </p>
    ) : batch && !expiring && <p className={sub}>{t("shareMarket.gateway.preview")}</p>}
    {(batch || connected) && rows.length > 0 && (
      <ol className="min-w-0 divide-y divide-slate-200 rounded-lg border border-slate-300 bg-slate-50 px-3 text-xs">
        {rows.map((row, index) => (
          <li key={row.id} className="flex min-w-0 flex-wrap items-center gap-2 py-2">
            <span className="font-semibold tabular-nums">{index + 1}</span>
            <span className="min-w-0 flex-1 basis-24 [overflow-wrap:anywhere]">{row.name}</span>
            {!plan.saved.includes(row.id) && <span className="text-sky-800">{t("shareMarket.gateway.new")}</span>}
            <span className={row.state === "ready" ? "text-emerald-800" : "text-amber-800"}>
              {t(row.state === "offline" ? "shareMarket.offline" : `shareMarket.gateway.${row.state}`)}
            </span>
          </li>
        ))}
      </ol>
    )}
    {expiring && <p className={sub}>{t("shareMarket.gateway.expiring")}</p>}
    {plan.route?.strategy === "balanced" && <p className={sub}>{t("shareMarket.gateway.balanced")}</p>}
    {exact > 0 && <p className={sub}>{t("shareMarket.gateway.exact", { count: exact })}</p>}
    {!!agents?.length && <p className={sub}>{t("shareMarket.gateway.agents", { agents: agents.join(", ") })}</p>}
    {!connected && (error || task.error) && <Alert status="warning">{error ? t(error, { max: MAX_MODEL_ROUTE_TARGETS }) : task.error}</Alert>}
    <div className="flex flex-wrap items-center gap-3">
      {!batch && action}
      <a href={DASHBOARD_GATEWAY_PATH} className="inline-flex min-h-9 items-center rounded text-xs font-medium text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        {t(expiring || (!connected && (mixed || error || task.error)) ? "shareMarket.gateway.adjust" : "shareMarket.gateway.reorder")}
      </a>
    </div>
    {connected && <ShareConnectCredentials shareId={first.shareId} baseUrl={profile.apiBaseUrl} apps={[app]} models={first.models} sampleModel={first.sampleModel} allowWebSearch={selected.every(s => !!s.webSearchPricePicos)} />}
  </>;
  return close ? (
    <Dialog title={t("shareMarket.gateway.batch")} close={() => { if (!task.busy) close(); }} footer={action}>
      {content}
    </Dialog>
  ) : content;
}

type Group = { key: string; app: ModelRoutingApp; items: Subscription[] };

function GatewaySuggestion({ group, saved, open }: { group: Group; saved: string[]; open: () => void }) {
  const { items } = group;
  const { session } = useAuth();
  const { t } = useLocaleText();
  const key = `daily-gateway:${session?.user?.id}:${group.key}`;
  const [dismissed, setDismissed] = React.useState<string[]>(() => {
    try {
      const ids = JSON.parse(localStorage.getItem(key) || "[]");
      return Array.isArray(ids) ? ids : [];
    } catch { return []; }
  });
  if (!suggestGateway(items, saved, dismissed)) return null;
  const dismiss = () => {
    const ids = items.map(s => s.id);
    setDismissed(ids);
    try { localStorage.setItem(key, JSON.stringify(ids)); } catch { /* Hidden for this visit. */ }
  };
  const name = familyName(items[0], SHARE_APP_LABELS[group.app]);
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2 rounded-lg border border-sky-300 bg-sky-50 px-3 py-2 text-sm text-sky-950">
      <span className="min-w-0 flex-1 basis-64 [overflow-wrap:anywhere]">{t("shareMarket.gateway.suggest", { count: items.length, app: name })}</span>
      <Button size="sm" variant="primary" className="h-9" onPress={open}>{t("shareMarket.gateway.batch")}</Button>
      <Button size="sm" variant="ghost" className="h-9" onPress={dismiss}>{t("shareMarket.gateway.dismiss")}</Button>
    </div>
  );
}

export function useGatewaySuggestions(items: Subscription[], now: number, trialUsdMicros = 1_000_000) {
  const { t } = useLocaleText();
  const [batch, setBatch] = React.useState<Group>();
  const active = orderedSubscriptions(items, now, trialUsdMicros);
  const routing = useDailyGateway(active.length >= 2 || !!batch);
  const profile = routing.data;
  const suggestions: React.ReactNode[] = [];
  const alternatives = new Map<string, React.ReactNode>();
  if (profile && !routing.error) {
    for (const group of gatewayGroups(active, profile)) {
      const { app } = group;
      const plan = appendToGateway(profile, app, group.items.map(s => s.shareId));
      const rows = queueRows(profile, plan, group.items, now, trialUsdMicros);
      const open = () => setBatch({ ...group, items: group.items.filter(s => !plan.saved.includes(s.shareId)) });
      suggestions.push(<GatewaySuggestion key={group.key} group={group} saved={plan.saved} open={open} />);
      for (const s of group.items) {
        const alt = gatewayAlternative(s, plan, rows, now);
        if (!alt) continue;
        alternatives.set(s.id, alt.automatic ? (
          <span className="mt-1 block [overflow-wrap:anywhere]">
            <strong>{t("shareMarket.gateway.automatic", { name: alt.name })}</strong> {t("shareMarket.gateway.directOnly")}
          </span>
        ) : (
          <Button size="sm" variant="primary" className="mt-2 flex h-9 max-w-full" onPress={open}>
            <span className="truncate">{t("shareMarket.gateway.switch", { name: alt.name })}</span>
          </Button>
        ));
      }
    }
  }
  return {
    suggestions, alternatives,
    dialog: batch && profile && <GatewayQueue routing={routing} app={batch.app} selected={batch.items} close={() => setBatch(undefined)} />,
  };
}
