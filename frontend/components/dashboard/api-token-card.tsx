"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ChevronDown, KeyRound, Plus, RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { CopyValue, date, Dialog, Empty, field, muted, useAction } from "@/components/market/token/common";
import { StatusChip } from "./share-market/rental-ui";
import { convertShareKey, createShareKey, disableShareKey, editShareKey, getShareKeys, issueManagementKey, keyShares } from "@/lib/api";
import { formatQuotaPicos, microsToUsdInput, usdLimitToMicros } from "@/lib/share-value-quota";
import type { ShareKey } from "@/lib/types";
import { useLoginContextKey } from "@/lib/use-login-context";

type Shares = Map<string, string>;
const usd = (value: string) => formatQuotaPicos(value).replace("US$", "$");
function localDate(ms: number) {
  return new Date(ms - new Date(ms).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

function Issued({ secret, close }: { secret: string; close: () => void }) {
  const { t } = useLocaleText();
  return <Dialog title={t("account.apiKeys.saveNow")} close={close} dirty footer={
    <Button variant="primary" className="h-11" onPress={close}>{t("common.close")}</Button>
  }>
    <p>{t("account.apiKeys.once")}</p>
    <CopyValue label="API Key" value={secret} secret="visible" />
  </Dialog>;
}

export function ShareKeyEditor({ item, shares, fixed, close, changed }: {
  item?: ShareKey; shares: Shares; fixed?: string; close: () => void; changed?: () => void;
}) {
  const { t } = useLocaleText();
  const task = useAction();
  const [name, setName] = React.useState(item?.name ?? "");
  const [ids, select] = React.useState(item?.shareIds ?? (fixed ? [fixed] : []));
  const [limit, setLimit] = React.useState(item?.dailyLimitPicos ? microsToUsdInput(String(BigInt(item.dailyLimitPicos) / 1_000_000n)) : "");
  const [expiry, setExpiry] = React.useState(item?.expiresMs ? localDate(item.expiresMs) : "");
  const [secret, setSecret] = React.useState("");
  if (secret) return <Issued secret={secret} close={close} />;
  const micros = usdLimitToMicros(limit);
  const expiresMs = expiry ? new Date(expiry).getTime() : null;
  const problem = limit.trim() && !micros ? t("account.apiKeys.badLimit")
    : expiresMs !== null && !(expiresMs > Date.now()) ? t("account.apiKeys.badDate")
    : name.trim().toLowerCase() === "default" ? t("account.apiKeys.reserved") : "";
  const save = () => task.run(async () => {
    const rules = { name: name.trim(), shareIds: ids, dailyLimitPicos: micros ? String(BigInt(micros) * 1_000_000n) : null, expiresMs };
    if (item) { await editShareKey(item.id, rules); close(); }
    else setSecret((await createShareKey(rules)).apiToken);
    changed?.();
  });
  const options = Array.from(new Set([...shares.keys(), ...ids]));
  return <Dialog title={t(item ? "account.apiKeys.edit" : fixed ? "account.apiKeys.colleague" : "account.apiKeys.create")}
    close={() => !task.busy && close()} dirty footer={<>
      <Button variant="outline" className="h-11" isDisabled={task.busy} onPress={close}>{t("common.cancel")}</Button>
      <Button variant="primary" className="h-11" isDisabled={task.busy || !name.trim() || !!problem} onPress={() => void save()}>
        {t(item ? "common.save" : "account.apiKeys.confirmCreate")}
      </Button>
    </>}>
    <label className="grid min-w-0 gap-1">{t("account.apiKeys.name")}
      <input className={field} maxLength={64} value={name} onChange={e => setName(e.target.value)} autoComplete="off" />
    </label>
    <fieldset className="grid min-w-0 gap-1">
      <legend className="mb-1">{t("account.apiKeys.shares")}</legend>
      {fixed || item?.clientBound ? <p className={muted}>{ids.map(id => shares.get(id) || id).join(", ")}</p> : <>
        <p className={muted}>{t("account.apiKeys.range")}</p>
        <div className="max-h-44 min-w-0 overflow-y-auto">
          {options.map(id => <label key={id} className="flex min-h-9 min-w-0 items-center gap-2 rounded-md px-1 hover:bg-slate-50">
            <input type="checkbox" checked={ids.includes(id)} className="size-4 shrink-0 rounded border-input focus-visible:outline-offset-[-2px]"
              onChange={e => select(e.target.checked ? [...ids, id] : ids.filter(v => v !== id))} />
            <span className="min-w-0 [overflow-wrap:anywhere]">{shares.get(id) || id}</span>
          </label>)}
        </div>
        {!ids.length && <strong className="text-xs text-slate-800">{t("account.apiKeys.all")}</strong>}
      </>}
    </fieldset>
    <label className="grid min-w-0 gap-1">{t("account.apiKeys.limit")}
      <input className={field} inputMode="decimal" placeholder={t("account.apiKeys.unlimited")} value={limit} onChange={e => setLimit(e.target.value)} />
    </label>
    <p className={muted}>{t("account.apiKeys.meter")}</p>
    <label className="grid min-w-0 gap-1">{t("account.apiKeys.expiry")}
      <input className={field + " w-full"} type="datetime-local" value={expiry} onChange={e => setExpiry(e.target.value)} />
    </label>
    {!item && <p className={muted}>{t("account.apiKeys.once")}</p>}
    {(task.error || problem) && <Alert status="danger">{problem || task.error}</Alert>}
  </Dialog>;
}

type Action = { kind: "create" | "management" } | { kind: "edit" | "disable" | "reset" | "convert"; item: ShareKey };

export function ApiTokenCard() {
  return <KeyList key={useLoginContextKey()} />;
}

function KeyList() {
  const { t } = useLocaleText();
  const [keys, setKeys] = React.useState<ShareKey[]>();
  const [shares, setShares] = React.useState<Shares>(new Map());
  const [revision, refresh] = React.useReducer(n => n + 1, 0);
  const [error, setError] = React.useState("");
  const [action, show] = React.useState<Action>();
  const [secret, issue] = React.useState("");
  const task = useAction();
  const close = () => { show(undefined); task.clear(); };
  React.useEffect(() => {
    let current = true;
    setError("");
    void Promise.all([getShareKeys(), keyShares()]).then(([list, choices]) => {
      if (!current) return;
      setKeys(list);
      setShares(new Map(choices.shares.filter(s => s.canInvoke).map(s => [s.shareId, s.subdomain || s.shareId])));
    }).catch(e => { if (current) setError(e.message); });
    return () => { current = false; };
  }, [revision]);
  const name = (k: ShareKey) => k.management ? t("account.apiKeys.admin") : k.name;
  const label = (kind: Action["kind"]) => t(`account.apiKeys.${kind}`);
  const confirm = () => task.run(async () => {
    if (!action) return;
    if (action.kind === "disable") await disableShareKey(action.item.id);
    if (action.kind === "convert") await convertShareKey(action.item.id);
    if (action.kind === "reset" || action.kind === "management") issue((await issueManagementKey(action.kind === "reset")).apiToken);
    close();
    refresh();
  });
  const [expanded, setExpanded] = React.useState(false);
  const activeKeys = keys?.filter(k => k.status === "active") ?? [];
  const inactive = keys?.filter(k => k.status !== "active") ?? [];
  const renderKey = (k: ShareKey) => {
    const active = k.status === "active";
    const capped = active && !!k.dailyLimitPicos && BigInt(k.todayPicos) >= BigInt(k.dailyLimitPicos);
    return <article key={k.id} className="grid min-w-0 gap-2 rounded-lg border border-slate-300 p-3">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h4 className="min-w-0 text-sm font-semibold [overflow-wrap:anywhere]">{name(k)}</h4>
        <code className="text-xs text-slate-500">{k.prefix}…</code>
        <StatusChip tone={capped ? "warn" : active ? "ok" : "idle"}>{t(`account.apiKeys.${capped ? "capped" : k.status}`)}</StatusChip>
        {active && <div className="ml-auto flex flex-wrap gap-2">
          {(k.management ? ["convert","reset"] as const : ["edit","disable"] as const).map(kind =>
            <Button key={kind} size="sm" variant="outline" className="h-9" onPress={() => show({kind,item:k})}>{label(kind)}</Button>)}
        </div>}
      </div>
      {k.management && <Alert status="warning" className="text-xs">{t("account.apiKeys.warning")}</Alert>}
      <dl className="grid min-w-0 grid-cols-2 gap-2 text-xs leading-5 tabular-nums text-slate-900 [overflow-wrap:anywhere] xl:grid-cols-4">
        <div><dt className={muted}>{t("account.apiKeys.shares")}</dt><dd>{k.shareIds.map(id => shares.get(id) || id).join(", ") || t("account.apiKeys.all")}</dd></div>
        <div><dt className={muted}>{t("account.apiKeys.today")}</dt><dd>{usd(k.todayPicos)} / {k.dailyLimitPicos ? usd(k.dailyLimitPicos) : t("account.apiKeys.unlimited")} · {t(k.todayRequests === 1 ? "account.apiKeys.call" : "account.apiKeys.calls", { count: k.todayRequests })}</dd></div>
        <div><dt className={muted}>{t("account.apiKeys.week")}</dt><dd>{usd(k.weekPicos)} · {t(k.weekRequests === 1 ? "account.apiKeys.call" : "account.apiKeys.calls", { count: k.weekRequests })}</dd></div>
        <div><dt className={muted}>{t("account.apiKeys.lastUsed")}</dt><dd>{k.lastUsedAt ? date(Date.parse(k.lastUsedAt)) : "—"}</dd>
          {k.expiresMs && <dd>{t("account.apiKeys.until",{date:date(k.expiresMs)})}</dd>}</div>
      </dl>
    </article>;
  };
  return <section aria-labelledby="api-token-title" className="grid min-w-0 grid-cols-1 gap-3 rounded-xl border border-border bg-card p-4 sm:p-5">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <h3 id="api-token-title" className="mr-auto flex items-center gap-2 text-sm font-semibold text-foreground">
        <KeyRound className="size-4" />{t("account.apiKeys.title")}
      </h3>
      <Button variant="ghost" size="sm" className="size-9" isIconOnly aria-label={t("account.apiKeys.refresh")} onPress={refresh}><RefreshCw className="size-4" /></Button>
      <Button variant={activeKeys.length ? "outline" : "primary"} size="sm" className="h-9" onPress={() => show({kind:"create"})} isDisabled={!keys}>
        <Plus className="size-4" />{label("create")}
      </Button>
    </div>
    <p className={muted}>{t("account.apiKeys.hint")}</p>
    {error ? <Alert status="danger">{error}</Alert> : !keys ? <p className={muted}>{t("common.loading")}</p> : null}
    {keys && !activeKeys.length && <Empty>{t("account.apiKeys.empty")}</Empty>}
    {activeKeys.map(renderKey)}
    {keys && !keys.some(k => k.management) && <Button className="h-9 w-fit max-w-full" size="sm" variant="outline" onPress={() => show({kind:"management"})}>{label("management")}</Button>}
    {!!inactive.length && <section aria-labelledby="inactive-keys-title" className="grid gap-2 border-t border-slate-200 pt-5">
      <h4 id="inactive-keys-title">
        <Button size="sm" variant="ghost" className="h-9 max-w-full gap-0 px-1" aria-expanded={expanded} onPress={() => setExpanded(v => !v)}>
          <span className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("account.apiKeys.inactive")}</span>
          <span className="ml-1.5 tabular-nums text-slate-400">{inactive.length}</span>
          <ChevronDown aria-hidden className={expanded ? "ml-2 size-4 rotate-180" : "ml-2 size-4"} />
        </Button>
      </h4>
      {expanded && inactive.map(renderKey)}
    </section>}
    {secret && <Issued secret={secret} close={() => issue("")} />}
    {action && (action.kind === "create" || action.kind === "edit"
      ? <ShareKeyEditor item={action.kind === "edit" ? action.item : undefined} shares={shares} close={close} changed={refresh} />
      : <Dialog title={label(action.kind)} close={() => !task.busy && close()} footer={<>
          <Button variant="outline" className="h-11" isDisabled={task.busy} onPress={close}>{t("common.cancel")}</Button>
          <Button variant="primary" className="h-11" isDisabled={task.busy} onPress={() => void confirm()}>{label(action.kind)}</Button>
        </>}>
        {"item" in action && <strong className="[overflow-wrap:anywhere]">{name(action.item)} · {action.item.prefix}…</strong>}
        <p>{t(`account.apiKeys.${action.kind}Confirm`)}</p>
        {task.error && <Alert status="danger">{task.error}</Alert>}
      </Dialog>)}
  </section>;
}
