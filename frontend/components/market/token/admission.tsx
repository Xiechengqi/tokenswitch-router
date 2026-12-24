"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ChevronDown, Search, ShieldCheck } from "lucide-react";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { VerificationBadge } from "@/components/common/market-verification";
import type { MarketVerification } from "@/lib/types";
import {
  api,
  date,
  Dialog,
  Empty,
  field,
  multiple,
  muted,
  parseMultiple,
  Provider,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type Product,
  type Words,
} from "./common";
import { previewOf, type Config, type SettingsDraft, type Preview } from "./settings-draft";
import { supplyState } from "./selling";

const VERIFIED = "router_verified";
type Entry = {
  shareId: string;
  subdomain: string;
  name: string;
  seller?: string;
  reason: string;
  authorizedMs: number;
  expiresMs?: number;
  profile?: string;
  evidence: string;
  evidenceMs?: number;
  matched: number;
  expand: number;
  verification?: MarketVerification;
  version: number;
  verificationState: string;
};
type Group = {
  model: string;
  supplier: string;
  state: string;
  count: number;
  pools: number;
  sellers: number;
  ready: number;
  shares: Entry[];
};
type Feed = {
  groups: Group[];
  groupCount: number;
  counts: Record<string, number>;
  total: number;
  selected: number;
  limited: boolean;
  revision: number;
};
type Detail = Entry & {
  identity?: string;
  driver?: string;
  passthrough: boolean;
  issue?: string;
  healthy: boolean;
  serverNowMs: number;
  models: { model: string; evidence: string; supplier: string; accepted: boolean; reason: string }[];
  history: {
    version: number;
    reason?: string;
    createdMs: number;
    expiresMs: number;
    models: string[];
    actor: string;
    explanation: string;
    notes?: { note?: string; evidence?: Record<string, string> };
  }[];
};
type Stage = (change: Partial<SettingsDraft>) => void;
type Props = {
  config: Config;
  draft?: SettingsDraft;
  stage: Stage;
  version: number;
  changed: (revision: number, id: string) => void;
};
const why = (w: Words, code: string) =>
  ({
    model_missing: w("模型尚未发布", "Unpublished model"),
    supplier_missing: w("此来源尚未开放", "Source not published"),
    price_missing: w("待补价", "Needs a price"),
    product_paused: w("商品已暂停", "Product paused"),
    catalog_unknown: w("缺少新鲜目录", "Fresh catalog needed"),
    binding_missing: w("检查 Codex 绑定和授权", "Check Codex binding and access"),
    grant_expired: w("授权到期", "Grant expired"),
    accepted: w("已接收", "Accepted"),
    unknown: w("目录未知", "Catalog unknown"),
    fixed: w("固定上游", "Fixed upstream"),
    denied: w("目录明确拒绝", "Rejected by catalog"),
    empty: w("目录为空", "Empty catalog"),
    catalog: w("签名目录", "Signed catalog"),
    configured: w("仅配置允许", "Configured only"),
    unconfirmed: w("透传待确认", "Unconfirmed passthrough"),
    verified: w("官验有效", "Verified"),
    superseded: w("已替换", "Superseded"),
    revoked: w("已撤销", "Revoked"),
    withdrawn: w("已下架", "Withdrawn"),
    expired: w("已过期", "Expired"),
    source_changed: w("绑定已变更", "Source changed"),
    deleted: w("已删除", "Deleted"),
  })[code] ?? supplyState(w, code).label;

export function Admissions(props: Props) {
  const w = useWords();
  const [filter, setFilter] = React.useState("pending");
  const [verified, setVerified] = React.useState(false);
  const [oldest, setOldest] = React.useState(false);
  const [search, setSearch] = React.useState("");
  const [query, setQuery] = React.useState("");
  const [page, setPage] = React.useState(0);
  const [version, refresh] = React.useReducer((n) => n + 1, 0);
  const [active, open] = React.useState<{ group: Group; entry?: Entry }>();
  React.useEffect(() => {
    const t = setTimeout(() => {
      setPage(0);
      setQuery(search.trim());
    }, 250);
    return () => clearTimeout(t);
  }, [search]);
  const path =
    "admin/admissions?" +
    new URLSearchParams({
      status: filter,
      verified: String(verified),
      sort: oldest ? "oldest" : "impact",
      q: query,
      offset: String(page * 20),
    });
  const { data, loading, error } = useData<Feed>(path, version + props.version, 30000);
  const labels: Record<string, string> = {
    pending: w("待接收", "Pending"),
    accepted: w("已接收", "Accepted"),
    expand: w("可扩展", "Expansion"),
    action: w("需处理", "Needs attention"),
    all: w("全部", "All"),
  };
  return (
    <section className="grid min-w-0 gap-3">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <div className="flex max-w-full items-center gap-1 overflow-x-auto">
          {Object.entries(labels).map(([id, label]) => (
            <button
              type="button"
              key={id}
              className={tab(id === filter)}
              aria-pressed={id === filter}
              onClick={() => {
                setFilter(id);
                setPage(0);
              }}
            >
              {label}
              <span className="tabular-nums">{data ? (id === "all" ? data.total : (data.counts[id] ?? 0)) : "…"}</span>
            </button>
          ))}
        </div>
        <div className="relative min-w-0 flex-1 basis-44 md:ml-auto md:max-w-64">
          <Search aria-hidden className="pointer-events-none absolute left-2.5 top-2.5 size-4 text-slate-500" />
          <input
            type="search"
            aria-label={w("搜索准入记录", "Search supply")}
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={w("来源、模型或 Share", "Source, model or Share")}
            className={field + " w-full pl-8"}
          />
        </div>
        <MarketRefreshButton onRefresh={refresh} busy={loading} />
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-xs text-slate-700">
        <label className="inline-flex min-h-9 items-center gap-1.5">
          <input
            type="checkbox"
            checked={verified}
            onChange={(e) => {
              setVerified(e.target.checked);
              setPage(0);
            }}
          />
          {w("仅看官验", "Verified channel only")}
        </label>
        <select
          className={field + " text-xs"}
          aria-label={w("排序", "Order")}
          value={oldest ? "oldest" : "impact"}
          onChange={(e) => {
            setOldest(e.target.value === "oldest");
            setPage(0);
          }}
        >
          <option value="impact">{w("独立池优先", "Most pools")}</option>
          <option value="oldest">{w("最早授权优先", "Oldest grant")}</option>
        </select>
        <span className="ml-auto">
          {data?.selected ?? "—"} Share · {data?.groupCount ?? "—"} {w("组", "groups")}
        </span>
      </div>
      {error && <Alert status="danger">{error}</Alert>}
      {data?.limited && (
        <Alert status="warning">
          {w(
            "部分透传目录只列出前 256 项，合计可能不完整。",
            "Some catalogs are limited to 256 models. Counts may be incomplete.",
          )}
        </Alert>
      )}
      {data?.groups.map((group) => {
        const custom = group.supplier === VERIFIED;
        const published = props.config.products.find((p) => p.model === group.model);
        const staged = group.state === "pending" && !custom && published?.sources[group.supplier] !== undefined;
        return (
          <article
            key={[group.state, group.supplier, group.model].join("/")}
            className="min-w-0 rounded-xl border border-slate-200 bg-white p-3.5 shadow-sm"
          >
            <div className="flex flex-wrap items-center gap-3">
              <div className="grid min-w-0 flex-1 basis-56 gap-1">
                <h3 className="break-all text-sm font-semibold text-slate-900">
                  {group.model || w("待确认模型", "Unknown model")}
                </h3>
                <div className={"flex flex-wrap items-center gap-2 " + muted}>
                  {group.supplier === "unknown" ? (
                    w("来源待核对", "Check source")
                  ) : custom && group.state !== "accepted" ? (
                    group.shares.every((s) => s.profile === "codex.custom_http") ? (
                      w("自定义 Responses", "Custom Responses")
                    ) : (
                      w("逐张审核", "Individual review")
                    )
                  ) : (
                    <Provider id={group.supplier} />
                  )}{" "}
                  · {why(w, group.shares[0].reason)}
                </div>
              </div>
              <dl className="flex min-w-0 flex-wrap gap-x-5 gap-y-1 text-xs">
                {[
                  [w("授权 Share", "Shares"), group.count],
                  [w("卖家", "Sellers"), group.sellers],
                  [w("独立池", "Pools"), group.pools],
                  [w("可接单池", "Ready pools"), group.state === "accepted" ? group.ready : "—"],
                ].map(([key, value]) => (
                  <div className="grid gap-0.5" key={key}>
                    <dt className="text-slate-600">{key}</dt>
                    <dd className="text-sm font-semibold tabular-nums">{value}</dd>
                  </div>
                ))}
              </dl>
              {!custom && group.state === "pending" && (
                <Button className="h-9" size="sm" variant="outline" onPress={() => open({ group })}>
                  {staged ? w("查看草稿", "Review draft") : w("开放此组合", "Open combination")}
                </Button>
              )}
            </div>
            <details className="group mt-2" open={group.count <= 3 || undefined}>
              <summary className="flex min-h-9 cursor-pointer list-none items-center gap-1 rounded-md text-xs font-semibold text-sky-800 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
                <ChevronDown className="size-4 -rotate-90 group-open:rotate-0" aria-hidden />
                {w("查看授权", "View grants")} · {group.count}
              </summary>
              <ul className="grid max-h-[55vh] min-w-0 overflow-y-auto">
                {group.shares.map((entry) => (
                  <li
                    key={entry.shareId}
                    className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1.5 border-t border-slate-200 py-3 sm:grid-cols-[minmax(0,1fr)_auto_auto]"
                  >
                    <div className="col-span-full min-w-0 sm:col-span-1">
                      <div className="flex items-center gap-2">
                        <a
                          className="truncate text-sm font-medium text-sky-800 hover:underline"
                          href={"/?focusKind=share&focusId=" + encodeURIComponent(entry.shareId)}
                          target="_blank"
                          rel="noreferrer"
                        >
                          {entry.subdomain === "-" ? entry.name : entry.subdomain}
                        </a>
                        <VerificationBadge value={entry.verification} />
                      </div>
                      <div className={muted + " flex flex-wrap items-center gap-x-2"}>
                        <span className="min-w-0 [overflow-wrap:anywhere]">
                          {entry.profile ?? w("来源待核对", "Unknown source")} · {why(w, entry.evidence)}
                        </span>
                        <span className="whitespace-nowrap">
                          {entry.evidenceMs ? w("同步", "Synced") : w("授权", "Granted")}{" "}
                          {date(entry.evidenceMs || entry.authorizedMs)}
                        </span>
                      </div>
                      {entry.expand > 0 && entry.matched > 0 ? (
                        <p className={muted}>
                          {w("已接收", "Accepted")} {entry.matched} · {w("可扩展", "Expansion")} {entry.expand}
                        </p>
                      ) : null}
                    </div>
                    <span className={muted}>{why(w, entry.reason)}</span>
                    <Button
                      size="sm"
                      className="h-9"
                      variant={custom && group.state === "pending" ? "primary" : "outline"}
                      onPress={() => open({ group, entry })}
                    >
                      {props.draft?.verifications?.some((v) => v.shareId === entry.shareId)
                        ? w("已暂存", "Staged")
                        : custom && group.state === "pending"
                          ? w("官验并接收", "Verify Share")
                          : w("详情", "Details")}
                    </Button>
                  </li>
                ))}
              </ul>
            </details>
          </article>
        );
      })}
      {data && !data.groups.length && !error ? (
        <Empty>
          {filter === "pending" && !query && !verified
            ? w(
                "暂无待接收的 Share。卖家授权市场邮箱后，未匹配的来源会出现在这里。",
                "No pending Shares. Unmatched grants appear here when sellers authorize the market.",
              )
            : w("没有符合条件的授权", "No matching grants")}
        </Empty>
      ) : null}
      {data && (data.groupCount > 20 || page > 0) ? (
        <div className="flex items-center justify-center gap-3">
          <Button size="sm" className="h-9" isDisabled={!page} onPress={() => setPage(page - 1)}>
            {w("上一页", "Previous")}
          </Button>
          {page + 1}
          <Button
            size="sm"
            className="h-9"
            isDisabled={(page + 1) * 20 >= data.groupCount}
            onPress={() => setPage(page + 1)}
          >
            {w("下一页", "Next")}
          </Button>
        </div>
      ) : null}
      <p className={muted}>
        {w(
          "按 Share 去重统计。一个账号池可以支持多个模型，各组数量不能相加。",
          "Counts use distinct Shares. A pool can serve several models and appear in multiple groups.",
        )}
      </p>
      {active && <Editor {...props} {...active} close={() => open(undefined)} />}
    </section>
  );
}

function Editor(props: Props & { entry?: Entry; group: Group; close: () => void }) {
  const { entry, group, close } = props;
  const w = useWords();
  const [reload, refresh] = React.useReducer((n) => n + 1, 0);
  const { data, error } = useData<Detail>(
    entry ? "admin/admissions/" + encodeURIComponent(entry.shareId) : null,
    reload,
  );
  if (entry && !data)
    return (
      <Dialog title={entry.subdomain} close={close}>
        {error ? <Alert status="danger">{error}</Alert> : w("正在核对授权…", "Checking grant…")}
      </Dialog>
    );
  return <ScopeEditor {...props} refresh={refresh} detail={data} key={entry?.shareId || group.model} />;
}

function ScopeEditor({
  config,
  draft,
  stage,
  detail: d,
  group,
  close,
  changed,
  refresh,
}: Props & { refresh: () => void; detail?: Detail; group: Group; close: () => void }) {
  const w = useWords();
  const { run, busy, error } = useAction();
  const [op] = React.useState(() => crypto.randomUUID());
  const id = d ? VERIFIED : group.supplier;
  const prior = draft?.verifications?.find((v) => v.shareId === d?.shareId);
  const outdated = !!prior && (prior.identity !== d?.identity || prior.expectedVersion !== d?.version);
  const saved = outdated ? undefined : prior;
  const [text, explain] = React.useState(saved?.explanation ?? d?.verification?.explanation ?? "");
  const [note, annotate] = React.useState(
    saved?.privateNote ?? (d?.verification ? d.history[0]?.notes?.note : undefined) ?? "",
  );
  const [manual, evidence] = React.useState<Record<string, string>>(
    saved?.manualEvidence ?? (d?.verification ? d.history[0]?.notes?.evidence : undefined) ?? {},
  );
  const [days, setDays] = React.useState("90");
  const [renew, setRenew] = React.useState(false);
  const until =
    (!renew && (saved?.expiresMs ?? d?.verification?.expiresMs)) || (d?.serverNowMs ?? 0) + Number(days) * 86400000;
  const [revoke, setRevoke] = React.useState(false);
  const candidates =
    d?.models.filter((m) => m.model && m.evidence !== "denied" && (!m.accepted || m.supplier === VERIFIED)) ?? [];
  const [extra, setExtra] = React.useState("");
  const [selected, select] = React.useState<string[]>(
    () =>
      saved?.models ??
      (d
        ? [
            ...new Set([
              ...(d.verification?.models ?? []),
              ...(group.model && candidates.some((m) => m.model === group.model) ? [group.model] : []),
            ]),
          ]
        : [group.model]),
  );
  const choices = [...new Set([...candidates.map((x) => x.model), ...selected])];
  const [rates, setRates] = React.useState<Record<string, string>>({});
  const [prices, setPrices] = React.useState<Record<string, string>>({});
  const editPrice = (m: string) => config.products.find((p) => p.model === m);
  const priceKey = (m: string) => prices[m] ?? editPrice(m)?.priceKey ?? (config.priceKeys.includes(m) ? m : "");
  const base = config.suppliers[id] ?? 100000;
  const coefficient = (m: string) => rates[m] ?? multiple(editPrice(m)?.sources[id] ?? base);
  const missing = (m: string) =>
    !!d?.passthrough && !["fixed", "catalog"].includes(candidates.find((x) => x.model === m)?.evidence ?? "");
  const canVerify =
    !d || !!(d.identity && !d.issue && (d.verification || choices.length || (d.passthrough && !d.evidenceMs)));
  const valid =
    canVerify &&
    selected.length > 0 &&
    selected.every(
      (m) =>
        config.priceKeys.includes(priceKey(m)) &&
        !!parseMultiple(coefficient(m)) &&
        (!missing(m) || !!manual[m]?.trim()),
    ) &&
    (!d || (text.trim() && Number.isInteger(+days) && +days > 0 && +days <= 90));
  const suppliers = { ...config.suppliers, [id]: base };
  const products = [...config.products];
  for (const m of selected) {
    const old = editPrice(m);
    const ppm = parseMultiple(coefficient(m)) ?? base;
    const product: Product = {
      model: m,
      enabled: old?.enabled ?? true,
      priceKey: priceKey(m),
      sources: {
        ...old?.sources,
        [id]: rates[m] !== undefined ? (ppm === base ? null : ppm) : (old?.sources[id] ?? null),
      },
    };
    if (old) products[products.indexOf(old)] = product;
    else products.push(product);
  }
  const decisions = [...(draft?.verifications ?? []).filter((v) => v.shareId !== d?.shareId)];
  if (d && d.identity)
    decisions.push({
      shareId: d.shareId,
      expectedVersion: d.version,
      identity: d.identity,
      models: selected,
      explanation: text.trim(),
      privateNote: note,
      expiresMs: until,
      manualEvidence: Object.fromEntries(selected.filter(missing).map((m) => [m, manual[m] ?? ""])),
    });
  const subject = valid ? JSON.stringify([suppliers, products, decisions]) : "";
  const [result, setResult] = React.useState<{ key: string; items?: Preview[]; error?: string }>();
  React.useEffect(() => {
    if (!subject) return;
    const abort = new AbortController();
    const timer = setTimeout(() => {
      const [suppliers, products, decisions] = JSON.parse(subject);
      previewOf({ ...config, suppliers }, products, abort.signal, decisions).then(
        (items) => setResult({ key: subject, items }),
        (e) => {
          if (!abort.signal.aborted) setResult({ key: subject, error: e.message });
        },
      );
    }, 300);
    return () => {
      clearTimeout(timer);
      abort.abort();
    };
  }, [subject, config]);
  const preview = result?.key === subject ? result : undefined;
  const row = (m: string) => preview?.items?.find((x) => !x.removed && x.model === m && x.supplier === id);
  const submit = () => {
    stage({ suppliers, products, verifications: decisions });
    close();
  };
  const remove = () =>
    d &&
    run(async () => {
      const r = await api<{ revision: number }>("admin/verifications/revoke", "POST", {
        operationId: op,
        shareId: d.shareId,
        expectedVersion: d.version,
      });
      changed(r.revision, d.shareId);
      close();
    });
  const canSubmit = valid && selected.every((m) => !!row(m)?.price);
  return (
    <Dialog
      title={d ? d.subdomain : group.model}
      subtitle={d ? d.profile : w("开放标准组合", "Publish a standard combination")}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <div className="flex w-full flex-wrap items-center justify-end gap-2">
          {d?.verification && (
            <Button
              className="mr-auto h-10"
              variant="danger-soft"
              isDisabled={busy}
              onPress={() => (revoke ? remove() : setRevoke(true))}
            >
              {revoke ? w("确认撤销", "Confirm revocation") : w("撤销官验", "Revoke")}
            </Button>
          )}
          {revoke ? (
            <Button variant="outline" className="h-10" onPress={() => setRevoke(false)}>
              {w("取消", "Cancel")}
            </Button>
          ) : (
            canVerify && (
              <Button variant="primary" className="h-10" isDisabled={!canSubmit} onPress={submit}>
                {w("加入草稿", "Stage changes")}
              </Button>
            )
          )}
        </div>
      }
    >
      {error && <Alert status="danger">{error}</Alert>}
      {outdated && (
        <Alert status="warning">
          {w(
            "来源或核验版本已变更，请重新核对。已暂存的旧说明不会用于新的绑定。",
            "Source or review changed. Verify again. The old draft will not be applied to this binding.",
          )}
        </Alert>
      )}
      {revoke ? (
        <Alert status="warning">
          {w(
            "撤销立即停止依赖本次官验的新单，保留卖家授权和历史结算。",
            "Revocation stops new orders using this review immediately. Grants and settled orders stay intact.",
          )}
        </Alert>
      ) : (
        <>
          {d ? (
            <div className={"grid min-w-0 gap-1 rounded-lg bg-slate-50 p-3 break-all " + muted}>
              <div className="flex flex-wrap gap-x-2">
                <span>{w("卖家", "Seller")}</span>
                <span className="select-all font-mono text-[11px]">{d.seller ?? "—"}</span>
              </div>
              <span>{d.driver}</span>
              <div className="flex flex-wrap gap-x-3">
                <span className="whitespace-nowrap">
                  {w("授权", "Authorized")} {date(d.authorizedMs)}
                </span>
                <span className="whitespace-nowrap">
                  {w("到期", "Expires")} {date(d.expiresMs)}
                </span>
              </div>
              <span>
                {d.healthy ? w("健康检查通过", "Healthy") : w("健康待恢复", "Not healthy")} ·{" "}
                {d.passthrough
                  ? w("透传目录", "Passthrough catalog") + " " + date(d.evidenceMs)
                  : w("固定上游", "Fixed upstream")}
              </span>
              <div className="max-h-32 overflow-y-auto">
                {d.models.map((m) => (
                  <div key={m.model}>
                    {m.model && <>{m.model} · </>}
                    {why(w, m.reason)}
                  </div>
                ))}
              </div>
              {d.passthrough && d.identity && (
                <Button
                  className="h-9 w-fit"
                  variant="outline"
                  size="sm"
                  isDisabled={busy}
                  onPress={() =>
                    run(async () => {
                      await api("admin/admissions/" + encodeURIComponent(d.shareId) + "/refresh", "POST", {});
                      refresh();
                    })
                  }
                >
                  {w("刷新模型目录", "Refresh model catalog")}
                </Button>
              )}
              {d.issue && <strong>{why(w, d.issue)}</strong>}
              {d.history.length > 0 && (
                <details>
                  <summary className="cursor-pointer font-medium text-slate-900">
                    {w("历史核验", "Review history")} · {d.history.length}
                  </summary>
                  {d.history.map((v) => (
                    <div key={v.version} className="my-2 grid gap-0.5 border-t border-slate-200 pt-1">
                      <strong>
                        #{v.version} · {why(w, v.reason ?? d.verificationState)} · {date(v.createdMs)}
                      </strong>
                      <span>
                        {v.models.join(", ")} · {v.explanation}
                      </span>
                      <span>
                        {v.actor} · {v.notes?.note}
                      </span>
                      {Object.entries(v.notes?.evidence ?? {}).map(([m, e]) => (
                        <span key={m}>
                          {m} · {e}
                        </span>
                      ))}
                    </div>
                  ))}
                </details>
              )}
            </div>
          ) : (
            <>
              <Provider id={id} />
              <p className={muted}>
                {w(
                  "匹配此来源和精确模型的现有及未来授权将自动接收，卖家无需再次授权。",
                  "All current and future grants matching this source and exact model will be accepted automatically.",
                )}
              </p>
            </>
          )}
          {d && canVerify && (
            <>
              <strong className="flex items-center gap-2">
                <ShieldCheck className="size-4" aria-hidden />
                {w("只核验此 Share 的指定模型", "Verify selected models on this Share only")}
              </strong>
              {choices.length ? (
                <div className="grid max-h-44 gap-1 overflow-auto">
                  {choices.map((m) => (
                    <label key={m} className="flex min-h-9 items-center gap-2 break-all">
                      <input
                        type="checkbox"
                        checked={selected.includes(m)}
                        onChange={(e) => select(e.target.checked ? [...selected, m] : selected.filter((v) => v !== m))}
                      />
                      {m}
                    </label>
                  ))}
                </div>
              ) : (
                <p className={muted}>
                  {w("已接收的标准模型无需重复核验。", "Published standard models need no extra review.")}
                </p>
              )}
              {d.passthrough && !d.evidenceMs && (
                <div className="flex min-w-0 gap-2">
                  <input
                    className={field + " flex-1"}
                    value={extra}
                    placeholder={w("已人工核对的精确模型 ID", "Exact model ID reviewed manually")}
                    onChange={(e) => setExtra(e.target.value)}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-9"
                    isDisabled={!extra.trim() || selected.includes(extra.trim())}
                    onPress={() => {
                      select([...selected, extra.trim()]);
                      setExtra("");
                    }}
                  >
                    {w("添加", "Add")}
                  </Button>
                </div>
              )}
            </>
          )}
          {canVerify &&
            selected.map((m) => {
              const p = editPrice(m),
                r = row(m);
              return (
                <div key={m} className="grid min-w-0 gap-2 rounded-lg border border-slate-300 p-3">
                  <strong className="break-all">{m}</strong>
                  {p && !p.enabled && (
                    <Alert status="warning">{w("此商品将保持暂停。", "This product stays paused.")}</Alert>
                  )}
                  {missing(m) && (
                    <label className="grid gap-1">
                      {w("人工核验依据（仅 Owner 可见）", "Evidence for this model (Owner only)")}
                      <input
                        className={field}
                        maxLength={500}
                        value={manual[m] ?? ""}
                        onChange={(e) => evidence({ ...manual, [m]: e.target.value })}
                      />
                    </label>
                  )}
                  <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_6rem] gap-2">
                    <label className="grid min-w-0 gap-1 text-xs">
                      {w("官方定价键", "List price key")}
                      <input
                        list="market-official-prices"
                        className={field + " w-full"}
                        disabled={!!p && config.priceKeys.includes(p.priceKey)}
                        value={priceKey(m)}
                        onChange={(e) => setPrices({ ...prices, [m]: e.target.value })}
                      />
                    </label>
                    <label className="grid min-w-0 gap-1 text-xs">
                      {w("售价倍率", "Multiplier")}
                      <input
                        className={field + " w-full"}
                        inputMode="decimal"
                        value={coefficient(m)}
                        onChange={(e) => setRates({ ...rates, [m]: e.target.value })}
                      />
                    </label>
                  </div>
                  {r && (
                    <>
                      <Tariff price={r.price} ppm={parseMultiple(coefficient(m)) ?? base} />
                      <div
                        className={muted + " flex flex-wrap gap-x-3 gap-y-1 tabular-nums [&>span]:whitespace-nowrap"}
                      >
                        <span>
                          {w("新增", "Added")} {r.impact?.added} Share
                        </span>
                        <span>
                          {r.impact?.sellers} {w("位卖家", "sellers")}
                        </span>
                        <span>
                          {r.impact?.pools} {w("个新独立池", "new pools")}
                        </span>
                        <span>
                          {w("时段外", "Outside hours")} {r.outsideSchedule ?? 0}
                        </span>
                      </div>
                      <div className={muted + " flex flex-wrap gap-x-3 tabular-nums [&>span]:whitespace-nowrap"}>
                        <span>
                          {w("可接单池", "Ready pools")} {r.impact?.beforeReady} → {r.actualReady ?? r.ready}
                        </span>
                        {r.actualReady !== r.ready && (
                          <span>
                            {w("开市模拟", "Projected when open")} {r.ready}
                          </span>
                        )}
                      </div>
                    </>
                  )}
                </div>
              );
            })}
          <datalist id="market-official-prices">
            {config.priceKeys.map((k) => (
              <option value={k} key={k} />
            ))}
          </datalist>
          {canVerify && d && selected.length > 0 && (
            <>
              {d.verification?.models.some((m) => !selected.includes(m)) && (
                <Alert status="warning">
                  {w(
                    "未勾选的原有模型将失去本次官验资格。",
                    "Previously verified models left unchecked will lose this approval.",
                  )}
                </Alert>
              )}
              <label className="grid gap-1">
                {w("公开说明", "Public explanation")}
                <textarea
                  rows={3}
                  className={field + " h-auto py-2"}
                  maxLength={200}
                  value={text}
                  placeholder={w(
                    "请说明核对了什么，勿填写邮箱、链接或密钥。",
                    "Describe what you verified. Omit contact details, links and secrets.",
                  )}
                  onChange={(e) => explain(e.target.value)}
                />
              </label>
              <label className="grid gap-1">
                {w("内部备注（仅 Owner 可见）", "Internal note (Owner only)")}
                <textarea
                  rows={2}
                  className={field + " h-auto py-2"}
                  value={note}
                  maxLength={1000}
                  onChange={(e) => annotate(e.target.value)}
                />
              </label>
              {(saved || d.verification) && (
                <label className="flex items-center gap-2">
                  <input type="checkbox" checked={renew} onChange={(e) => setRenew(e.target.checked)} />
                  {w("重新设置有效期", "Reset validity")} · {date(until)}
                </label>
              )}
              <div className="flex flex-wrap items-center gap-3">
                {(renew || !(saved || d.verification)) && (
                  <label className="flex items-center gap-2">
                    {w("有效天数", "Days valid")}
                    <input
                      className={field + " w-20"}
                      type="number"
                      min={1}
                      max={90}
                      value={days}
                      onChange={(e) => setDays(e.target.value)}
                    />
                  </label>
                )}
                {valid && <VerificationBadge value={{ models: selected, explanation: text, expiresMs: until }} />}
              </div>
              <p className={muted}>
                {w(
                  "有效期最多 90 天。卖家授权、接单时段、额度和风控仍然生效。",
                  "Valid for up to 90 days. Seller consent, hours, limits and risk controls still apply.",
                )}
              </p>
            </>
          )}
          {preview?.error && <Alert status="danger">{preview.error}</Alert>}
        </>
      )}
    </Dialog>
  );
}
