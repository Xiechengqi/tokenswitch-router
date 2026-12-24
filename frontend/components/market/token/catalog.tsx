"use client";

import { PublicItemList } from "@/components/market/public-item-list";
import { VerificationBadge } from "@/components/common/market-verification";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import {
  Calculator,
  Check,
  ChevronRight,
  CircleDot,
  CirclePlay,
  Copy,
  KeyRound,
  ReceiptText,
  Search,
  Square,
  Tag,
  Terminal,
  Wrench,
} from "lucide-react";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { authFetch, readAuthState } from "@/lib/auth";
import { formatTokenMillions } from "@/lib/token-units";
import {
  cards,
  CopyValue,
  date,
  Dialog,
  Empty,
  multiple,
  field,
  LowBalance,
  modelName,
  money,
  muted,
  Provider,
  providerName,
  rate,
  suppliersOf,
  Risk,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type Catalog,
  type Ledger,
  type Model,
  type Price,
  type Rates,
} from "./common";
import { apiNames, apiIds, offersByApi, samplePath, sampleRequest } from "./endpoints";
import type { Api } from "./common";
import { readPreview } from "./preview";
import { estimate100M, priceBadge } from "./pricing";

function offerStatus(m: Model, open: boolean) {
  if (!open) return "paused";
  if (!m.price || !m.quote) return "unpriced";
  if (m.available > 0) return "ready";
  return m.busy ? "busy" : "offline";
}

export function Models({
  data,
  selection,
  busy,
  refresh,
  low,
  user,
  openKeys,
}: {
  data?: Catalog;
  selection: { id: string; select: (id: string) => void };
  busy: boolean;
  refresh: () => void;
  low: boolean;
  /** Undefined for a visitor. */
  user?: string;
  openKeys: (offer: Model) => void;
}) {
  const w = useWords();
  const key = user ? "tm:pending:" + user : "";
  const [intent, setIntent] = React.useState("");
  React.useEffect(() => {
    if (!key) return;
    try {
      setIntent(sessionStorage.getItem(key) ?? "");
    } catch {}
  }, [key]);
  const remember = React.useCallback(
    (nonce: string, expected?: string) => {
      setIntent((old) => (!expected || old === expected ? nonce : old));
      if (!key) return;
      try {
        if (expected && sessionStorage.getItem(key) !== expected) return;
        if (nonce) sessionStorage.setItem(key, nonce);
        else sessionStorage.removeItem(key);
      } catch {}
    },
    [key],
  );
  const [protocol, setProtocol] = React.useState<Api | "">("");
  const [detailApi, pickApi] = React.useState<Api>();
  const [filter, setFilter] = React.useState("");
  const [supplier, setSupplier] = React.useState("");
  const [model, setModel] = React.useState("");
  const [readyOnly, setReadyOnly] = React.useState(false);
  const [trial, setTrial] = React.useState<Model>();
  const [lastReceipt, keepReceipt] = React.useState("");
  const previous = intent || lastReceipt;
  const finishRecovery = React.useCallback(() => {
    keepReceipt(intent);
    remember("", intent);
  }, [intent, remember]);
  const recovery =
    previous && !trial ? (
      <Recovery
        key={previous}
        nonce={previous}
        onSettled={intent ? finishRecovery : undefined}
        clear={() => {
          keepReceipt("");
          remember("", previous);
        }}
      />
    ) : null;
  if (!data) return recovery;
  const idOf = (m: Model) => m.supplier + "/" + m.model;
  const details = (m: Model) => {
    pickApi(m.api);
    selection.select(idOf(m));
  };
  const apis = apiIds.filter((id) => data.models.some((m) => (m.api ?? "responses") === id));
  const selectedApi = protocol && apis.includes(protocol) ? protocol : "";
  const visible = offersByApi(data.models, selectedApi);
  const suppliers = suppliersOf(visible).sort((a, b) => providerName(a, w).localeCompare(providerName(b, w)));
  // A choice that a refresh removed counts as "all".
  const from = suppliers.includes(supplier) ? supplier : "";
  const offered = visible.filter((m) => !from || m.supplier === from);
  const names = [...new Set(offered.map((m) => m.model))];
  const only = names.includes(model) ? model : "";
  const terms = filter.toLowerCase().split(/\s+/).filter(Boolean);
  const rows = offered
    .filter((m) => {
      if (only && m.model !== only) return false;
      if (readyOnly && offerStatus(m, data.open) !== "ready") return false;
      const text = [m.model, modelName(m.model), providerName(m.supplier, w), m.supplier].join(" ").toLowerCase();
      return terms.every((term) => text.includes(term));
    })
    // Suppliers of one model stand together, the cheapest first.
    .sort((a, b) => names.indexOf(a.model) - names.indexOf(b.model) || a.coefficientPpm - b.coefficientPpm);
  const group = offersByApi(data.models, "").find((m) => idOf(m) === selection.id);
  const selected = group && {
    ...(group.endpoints.find((m) => m.api === detailApi) ?? group),
    endpoints: group.endpoints,
  };
  const signedIn = (action: () => void) => () => {
    if (user) action();
    else window.dispatchEvent(new CustomEvent("router-open-login"));
  };
  return (
    <>
      {!user && <PublicItemList names={rows.map((row) => row.model)} />}
      {recovery}
      <h3 className="sr-only">{w("模型", "Models")}</h3>
      {apis.length > 1 && (
        <Tabs
          label={w("API 类型", "API type")}
          value={selectedApi}
          choose={(api) => setProtocol(api as Api | "")}
          className="w-full"
          items={apis.map((a) => [a, apiNames[a]])}
        />
      )}
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Tabs
          className="sm:flex-1 sm:basis-0"
          label={w("供应商", "Suppliers")}
          value={from}
          choose={(id) => {
            setSupplier(id);
            // Keep the model when the other supplier sells it too.
            if (!visible.some((m) => m.model === only && (!id || m.supplier === id))) setModel("");
          }}
          items={suppliers.map((id) => [id, <Provider key={id} id={id} />])}
        />
        <Tabs
          className="sm:order-last"
          label={w("模型", "Models")}
          value={only}
          choose={setModel}
          items={names.map((id) => [id, modelName(id)])}
        />
        <label className="flex h-9 min-w-0 flex-1 items-center gap-1.5 rounded-lg border border-input bg-white px-2.5 focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring sm:flex-none sm:w-48">
          <Search className="size-4 shrink-0 text-slate-500" />
          <input
            className="min-w-0 flex-1 bg-transparent text-xs outline-none"
            aria-label={w("搜索模型", "Search models")}
            placeholder={w("模型或供应商", "Model or supplier")}
            type="search"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
        <button
          type="button"
          className={tab(readyOnly)}
          aria-pressed={readyOnly}
          onClick={() => setReadyOnly(!readyOnly)}
        >
          <CircleDot aria-hidden className="size-3.5" />
          {w("只看可用", "Available only")}
        </button>
        <MarketRefreshButton busy={busy} onRefresh={refresh} />
      </div>
      {low ? <LowBalance /> : null}
      {!rows.length ? (
        <Empty>
          {data.models.length ? (
            <div className="grid justify-items-center gap-2">
              <span role="status">
                {readyOnly
                  ? w("当前筛选下暂无可用模型", "No available models match your filters")
                  : w("没有符合筛选的模型", "No matching models")}
              </span>
              <Button
                size="sm"
                className="h-9"
                variant="outline"
                onPress={() => {
                  setFilter("");
                  setModel("");
                  setProtocol("");
                  setSupplier("");
                  setReadyOnly(false);
                }}
              >
                {w("清空筛选", "Clear filters")}
              </Button>
            </div>
          ) : (
            w("暂未开放模型", "No models published yet")
          )}
        </Empty>
      ) : (
        <div className={cards}>
          {rows.map((m) => (
            <ModelCard key={idOf(m)} m={m} catalog={data} open={() => details(m)} />
          ))}
        </div>
      )}
      {selected ? (
        <ModelDialog
          key={idOf(selected)}
          m={selected}
          catalog={data}
          close={() => selection.select("")}
          low={low}
          pending={!!intent}
          compare={details}
          tryIt={signedIn(() => {
            selection.select("");
            keepReceipt("");
            setTrial(selected);
          })}
          openKeys={signedIn(() => {
            selection.select("");
            openKeys(selected);
          })}
        />
      ) : null}
      {trial ? (
        <TryDialog
          m={trial}
          intent={intent}
          remember={remember}
          connect={() => openKeys(trial)}
          close={() => {
            if (user) notifyMarketBalanceChanged(user);
            setTrial(undefined);
            refresh();
          }}
        />
      ) : null}
    </>
  );
}

/** One row of the filter. It scrolls sideways and always starts with "all". */
function Tabs({
  label,
  value,
  choose,
  items,
  className,
}: {
  label: string;
  value: string;
  choose: (id: string) => void;
  items: [string, React.ReactNode][];
  className: string;
}) {
  const w = useWords();
  return (
    <div
      role="group"
      aria-label={label}
      className={"flex min-w-0 basis-full items-center gap-1 overflow-x-auto " + className}
    >
      {[["", w("全部", "All")] as const, ...items].map(([id, text]) => (
        <button key={id} className={tab(id === value)} aria-pressed={id === value} onClick={() => choose(id)}>
          {text}
        </button>
      ))}
    </div>
  );
}

function ModelStatus({ m, open }: { m: Model; open: boolean }) {
  const w = useWords();
  const chip = (tone: RentalTone, label: string) => (
    <StatusChip tone={tone} className="border-0 text-xs @max-[15rem]:gap-1 @max-[15rem]:px-1.5">
      {label}
    </StatusChip>
  );
  switch (offerStatus(m, open)) {
    case "paused":
      return chip("idle", w("市场暂停", "Paused"));
    case "unpriced":
      return chip("idle", w("暂无报价", "No quote"));
    case "ready":
      return chip("ok", w("可用", "Available"));
    case "busy":
      return chip("warn", w("繁忙", "Busy"));
    case "offline":
      return chip("idle", w("暂不可用", "Unavailable"));
  }
}

/** The token count above which the long-context price applies, such as `>272K`. */
function longLabel(price: Price) {
  const n = price.longContextThreshold;
  if (n == null) return "";
  return (price.longContextInclusive ? "≥" : ">") + (n % 1000 ? n.toLocaleString() : n / 1000 + "K");
}

type EstimateProps = { price: Price; ppm: number; mix: Model["estimateMix"] };

function CardPrices({ price, ppm, mix }: EstimateProps) {
  const w = useWords();
  const base = price.rates["standard/base"];
  const long = price.rates["standard/long"];
  const estimate = estimate100M(price, ppm, mix);
  const rows: [string, Rates][] = [[w("常规", "Standard"), base]];
  if (long) rows.push([w("上下文", "Context") + " " + longLabel(price), long]);
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-x-1 rounded-lg bg-blue-50 px-2.5 py-2 font-semibold text-slate-900">
        <span className="text-[13px] @max-[15rem]:text-xs">{w("每 1 亿 Token", "Per 100M tokens")}</span>
        <span className="ml-auto flex min-w-0 items-baseline gap-1 text-blue-700">
          {estimate?.total.startsWith("$") ? <span className="text-xs">{w("约", "≈")}</span> : null}
          <span className="break-all text-xl leading-6 tracking-tight tabular-nums @max-[15rem]:text-lg">
            {estimate?.total ?? "—"}
          </span>
        </span>
      </div>
      <table className="w-full table-fixed text-left text-[13px] leading-[18px] tabular-nums text-slate-600 @max-[15rem]:text-xs">
        <thead className="text-xs text-slate-500">
          <tr>
            <th scope="col" className="w-1/2 text-left font-normal">
              {w("每 100 万 Token", "Per 1M tokens")}
            </th>
            <th scope="col" className="text-right font-normal">
              {w("输入", "Input")}
            </th>
            <th scope="col" className="text-right font-normal">
              {w("输出", "Output")}
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map(([label, rates]) => (
            <tr key={label} className="first:font-semibold first:text-slate-900">
              <th scope="row" className="pt-1 text-left font-normal text-slate-600">
                {label}
              </th>
              {(["input", "output"] as const).map((key) => {
                const amount = rate(rates[key], ppm);
                return (
                  <td key={key} className={"break-all pl-1 pt-1 text-right" + (amount.length > 6 ? " text-xs" : "")}>
                    {amount}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}

function ModelCard({ m, catalog, open }: { m: Model; catalog: Catalog; open: () => void }) {
  const w = useWords();
  const price = m.price?.rates["standard/base"] ? m.price : null;
  return (
    <article className="@container relative isolate flex min-w-0 flex-col gap-2 rounded-xl border border-slate-200 bg-white p-3.5 shadow-sm transition-[border-color,box-shadow] duration-200 hover:border-slate-300 hover:shadow-md">
      <header className="grid min-w-0 gap-1.5">
        <div className="flex min-w-0 items-center justify-between gap-1 text-[13px] font-medium leading-5 text-slate-700 @max-[15rem]:text-xs">
          {m.supplier === "router_verified" ? <VerificationBadge model={m.model} /> : <Provider id={m.supplier} />}
          <span className="flex shrink-0 items-center gap-1">
            <ModelStatus m={m} open={catalog.open} />
            <ChevronRight className="size-3.5 text-slate-500" aria-hidden />
          </span>
        </div>
        <div className="flex min-w-0 flex-col items-start">
          <div className="flex min-w-0 max-w-full flex-wrap items-center gap-x-2 gap-y-1">
            <h4 className="min-w-0 text-lg font-semibold leading-6 tracking-tight text-slate-900 @max-[15rem]:text-base">
              {/* The whole card opens the details. The copy button sits above it. */}
              <button
                className="max-w-full cursor-pointer text-left [overflow-wrap:anywhere] outline-none after:absolute after:inset-0 after:rounded-xl focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                aria-haspopup="dialog"
                onClick={open}
              >
                {modelName(m.model)}
                <span className="sr-only"> {providerName(m.supplier, w)}</span>
              </button>
            </h4>
            {price ? (
              <span className="inline-flex items-center gap-1 whitespace-nowrap rounded-md bg-orange-100/70 px-1.5 py-0.5 text-xs font-semibold tabular-nums text-orange-700">
                <Tag aria-hidden="true" className="size-3" />
                {priceBadge(m.coefficientPpm, w)}
              </span>
            ) : null}
          </div>
          <CopyId id={m.model} />
          <div className="mt-1 flex flex-wrap gap-1">
            {(m.endpoints ?? [m]).map((r) => (
              <span
                key={r.api}
                className={
                  "rounded px-1.5 py-0.5 text-[11px] " +
                  (r.api === m.api ? "bg-sky-100 text-sky-900" : "bg-slate-100 text-slate-600")
                }
              >
                {apiNames[r.api ?? "responses"]} · {r.available}
              </span>
            ))}
          </div>
        </div>
      </header>
      {price ? (
        <CardPrices price={price} ppm={m.coefficientPpm} mix={m.estimateMix} />
      ) : (
        <p className={muted}>{w("标准价格暂缺", "Tariff unavailable")}</p>
      )}
      <Availability m={m} />
    </article>
  );
}

function CopyId({ id }: { id: string }) {
  const w = useWords();
  const [result, setResult] = React.useState<"copied" | "failed">();
  React.useEffect(() => {
    if (result !== "copied") return;
    const timer = window.setTimeout(() => setResult(undefined), 2000);
    return () => window.clearTimeout(timer);
  }, [result]);
  return (
    <>
      <button
        type="button"
        className="relative z-10 -mt-1 -mb-2 -ml-1 inline-flex h-9 max-w-full cursor-pointer items-center gap-1.5 rounded-md px-1 text-left text-slate-600 hover:text-blue-700 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        aria-label={w("复制模型 ID", "Copy model ID") + " " + id}
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(id);
            setResult("copied");
          } catch {
            setResult("failed");
          }
        }}
      >
        <code className="truncate text-xs">{id}</code>
        {result === "copied" ? (
          <Check className="size-3.5 shrink-0 text-emerald-700" />
        ) : (
          <Copy className="size-3.5 shrink-0" />
        )}
      </button>
      {result === "failed" ? (
        <p role="alert" className="mt-2 text-xs text-amber-800">
          {w("复制失败，请打开模型详情手动复制。", "Copy failed. Open model details to copy the ID manually.")}
        </p>
      ) : null}
    </>
  );
}

function Availability({ m, details = false }: { m: Model; details?: boolean }) {
  const w = useWords();
  const percent = (count: number) => (m.sampleMinutes ? ((100 * count) / m.sampleMinutes).toFixed(1) + "%" : "—");
  const total = percent(m.readyMinutes ?? m.availableMinutes - m.busyMinutes);
  const label = w("24 小时可用率", "24h availability");
  return (
    <div className={details ? "grid gap-2" : "mt-auto grid gap-1 border-t border-slate-200 pt-2"}>
      <div
        role="img"
        aria-label={label + " " + total}
        className={"flex gap-0.5 @min-[15rem]:gap-0.75 " + (details ? "h-4" : "h-3.5")}
      >
        {Array.from({ length: 24 }, (_, i) => {
          const h = m.windows?.[i];
          const windowLabel = w("距今 ", "") + (24 - i) + w(" 至 ", "–") + (23 - i) + w(" 小时", "h ago");
          return (
            <span
              key={i}
              title={
                windowLabel +
                " · " +
                (h
                  ? w("可接单 ", "Ready ") +
                    h.ready +
                    w(" 分钟 · 全忙 ", " min · Busy ") +
                    h.busy +
                    w(" 分钟 · 无供给 ", " min · Offline ") +
                    (h.samples - h.ready - h.busy) +
                    w(" 分钟 · 采样 ", " min · Sampled ") +
                    h.samples +
                    "/60"
                  : w("未采样", "No samples"))
              }
              className="min-w-0 flex-1 overflow-hidden rounded-full bg-slate-200"
            >
              {h ? (
                <>
                  <span className="block bg-emerald-500" style={{ height: (100 * h.ready) / 60 + "%" }} />
                  <span className="block bg-amber-400" style={{ height: (100 * h.busy) / 60 + "%" }} />
                  <span
                    className="block bg-rose-400"
                    style={{ height: (100 * (h.samples - h.ready - h.busy)) / 60 + "%" }}
                  />
                </>
              ) : null}
            </span>
          );
        })}
      </div>
      <p
        className={
          "flex items-center justify-between gap-2 text-slate-600 " + (details ? "text-[13px] leading-5" : "text-xs")
        }
      >
        <span>{label}</span>
        <span className={"font-semibold tabular-nums text-slate-900" + (details ? " text-sm" : "")}>{total}</span>
      </p>
      {details ? (
        <div className={"flex flex-wrap gap-x-3 gap-y-1 tabular-nums " + muted}>
          <span>
            {w("供给在线", "Online")} {percent(m.availableMinutes)}
          </span>
          <span>
            {w("全忙", "Fully busy")} {percent(m.busyMinutes)}
          </span>
          <span>
            {w("采样分钟", "Minutes sampled")} {m.sampleMinutes}/1440
          </span>
          <span className="basis-full">
            {w(
              "可用率为采样时间内可接单的比例。绿色可接单，黄色全忙，红色无供给，灰色未采样。",
              "Availability is the share of sampled minutes ready to serve. Green means ready, amber busy, red offline and gray unsampled.",
            )}
          </span>
        </div>
      ) : null}
    </div>
  );
}

function EstimateDetails({ price, ppm, mix }: EstimateProps) {
  const w = useWords();
  const estimate = estimate100M(price, ppm, mix);
  if (!estimate) {
    return (
      <p className={muted}>
        {w(
          "计费单价不完整，暂无法估算每 1 亿 Token 的费用。",
          "Some rates needed for the 100M token estimate are unavailable.",
        )}
      </p>
    );
  }
  const { asOfMs, hitRate, outputShare, longShare, items } = estimate;
  const labels = {
    freshInput: w("普通输入", "Uncached input"),
    cacheRead: w("缓存读取", "Cache read"),
    cacheWrite5m: w("短期缓存写入", "Short cache write"),
    cacheWrite1h: w("长期缓存写入", "Long cache write"),
    cacheWriteUnknown: w("缓存写入（时长未知）", "Cache write (unknown TTL)"),
    output: w("输出", "Output"),
  };
  const source = asOfMs ? w("近 7 天真实用量", "Last 7 days of usage") : w("默认估算", "Default estimate");
  return (
    <DetailRows>
      <DetailDisclosure
        icon={Calculator}
        title={w("每 1 亿 Token 估价", "100M token estimate") + " · " + estimate.total}
        hint={[
          source,
          w("输入缓存命中率 ", "Input cache hit rate ") + hitRate,
          w("输出占比 ", "Output share ") + outputShare,
        ].join(" · ")}
      >
        {asOfMs ? (
          <p className={muted}>
            {w("长上下文 Token 占比 ", "Long-context token share ") + longShare}
            {" · " + w("统计至 ", "Through ") + date(asOfMs)}
          </p>
        ) : null}
        <table className="w-full table-fixed text-left text-xs leading-6 tabular-nums text-slate-700 max-[360px]:text-[11px]">
          <thead className="text-slate-500">
            <tr>
              <th className="w-[34%] font-normal">{w("计费项", "Item")}</th>
              <th className="w-[38%] text-right font-normal">Tokens</th>
              <th className="text-right font-normal">{w("费用", "Cost")}</th>
            </tr>
          </thead>
          {(["base", "long"] as const).map((tier) => {
            const rows = items.filter((item) => item.tier === tier);
            return rows.length ? (
              <tbody key={tier}>
                {asOfMs ? (
                  <tr>
                    <th scope="rowgroup" colSpan={3} className="border-t border-slate-200 font-medium text-slate-900">
                      {tier === "base" ? w("常规", "Standard") : w("长上下文 ", "Long context ") + longLabel(price)}
                    </th>
                  </tr>
                ) : null}
                {rows.map(({ field, tokens, amount, exact }) => (
                  <tr key={field}>
                    <th scope="row" className="font-normal">
                      {labels[field]}
                    </th>
                    <td className="break-all text-right">{formatTokenMillions(tokens, w("zh-CN", "en-US"))}</td>
                    <td title={exact} className="break-all pl-1 text-right font-medium text-slate-900">
                      {amount}
                    </td>
                  </tr>
                ))}
              </tbody>
            ) : null;
          })}
        </table>
        <p className={"mt-1 " + muted}>
          {asOfMs
            ? w(
                "按该模型所有供应商的用量分布，以当前供应商的折后价重算。",
                "Usage across all suppliers of this model is repriced at this supplier’s current rates.",
              )
            : w(
                "暂无可用的历史样本，按常规档折后价估算，假设无缓存写入。",
                "No usable history yet. Assumes standard rates after discount and no cache writes.",
              )}
          {items.some((item) => item.field === "cacheWriteUnknown")
            ? w(
                "写入时长未知时按所在档最高写入单价估算。",
                " Unknown cache lifetimes use the highest write rate in that tier.",
              )
            : null}
          {w("实际费用取决于每次请求的用量和档位。", " Actual charges depend on each request’s usage and tier.")}
        </p>
      </DetailDisclosure>
    </DetailRows>
  );
}

function ModelDialog({
  m,
  catalog,
  close,
  low,
  pending,
  compare,
  tryIt,
  openKeys,
}: {
  m: Model;
  catalog: Catalog;
  close: () => void;
  low: boolean;
  pending: boolean;
  compare: (offer: Model) => void;
  tryIt: () => void;
  openKeys: () => void;
}) {
  const w = useWords();
  const status = offerStatus(m, catalog.open);
  const alternative =
    status !== "ready" && catalog.open
      ? catalog.models
          .filter(
            (other) => other.model === m.model && other.api === m.api && offerStatus(other, catalog.open) === "ready",
          )
          .sort((a, b) => a.coefficientPpm - b.coefficientPpm)[0]
      : undefined;
  const reason = {
    paused: w("市场已暂停，恢复后可调用。", "The market is paused. Try again when it reopens."),
    unpriced: w("当前供应商暂无报价，请稍后刷新。", "No quote from this supplier. Refresh later."),
    busy: w("当前供应商繁忙，请稍后重试。", "This supplier is busy. Try again later."),
    offline: w("当前供应商暂无在线供给。", "This supplier has no online capacity."),
    ready: pending ? w("请先返回广场查看上次付费体验。", "Return to Models to check your previous paid trial.") : "",
  }[status];
  return (
    <Dialog
      title={modelName(m.model)}
      subtitle={
        <span className="flex min-w-0 flex-wrap items-center gap-x-1.5">
          {m.supplier === "router_verified" ? <VerificationBadge model={m.model} /> : <Provider id={m.supplier} />}
          <span>
            · {w("官方价", "list")} × {multiple(m.coefficientPpm)}
          </span>
        </span>
      }
      close={close}
      footer={
        <div className="grid w-full min-w-0 gap-2">
          {reason ? (
            <p role="status" className="text-xs leading-5 text-amber-800">
              {reason}
            </p>
          ) : low ? (
            <LowBalance />
          ) : null}
          {alternative && (
            <Button
              variant="outline"
              className="h-auto min-h-11 w-full min-w-0 justify-between px-2.5 text-xs"
              onPress={() => compare(alternative)}
            >
              <span className="min-w-0 whitespace-normal text-left [overflow-wrap:anywhere]">
                {w("查看 ", "View ")}
                {providerName(alternative.supplier, w)}
              </span>
              <span className="ml-auto shrink-0 tabular-nums">
                {w("官方价 × ", "List × ")}
                {multiple(alternative.coefficientPpm)}
              </span>
              <ChevronRight className="size-4 shrink-0" />
            </Button>
          )}
          <div className="flex flex-wrap justify-end gap-2">
            <Button className="h-11" variant="outline" isDisabled={!!reason || low} onPress={tryIt}>
              <CirclePlay className="size-4" />
              {w("体验", "Try")}
            </Button>
            <Button
              className="h-11"
              variant="primary"
              isDisabled={!m.quote || !m.price || !catalog.baseUrl}
              onPress={openKeys}
            >
              <KeyRound className="size-4" />
              {w("获取 API Key", "Get an API key")}
            </Button>
          </div>
        </div>
      }
    >
      <div role="group" aria-label="API" className="flex flex-wrap gap-1">
        {(m.endpoints ?? [m]).map((v) => (
          <button
            key={v.api}
            className={tab(v.api === m.api)}
            aria-pressed={v.api === m.api}
            onClick={() => compare(v)}
          >
            {apiNames[v.api ?? "responses"]} · {v.available}
          </button>
        ))}
      </div>
      <CopyValue label={w("模型 ID", "Model ID")} value={m.model} />
      <Tariff price={m.price} ppm={m.coefficientPpm} />
      {m.price?.rates["standard/base"] ? (
        <EstimateDetails price={m.price} ppm={m.coefficientPpm} mix={m.estimateMix} />
      ) : null}
      <div className="grid gap-1 border-t border-slate-200 pt-3">
        <Availability m={m} details />
        <p className={"flex justify-between " + muted}>
          <span>{w("24 小时成功率", "24h success")}</span>
          <span className="font-medium tabular-nums text-slate-900">
            {m.requests
              ? ((100 * m.successes) / m.requests).toFixed(1) + "% · " + m.successes + "/" + m.requests
              : w("暂无请求", "No requests")}
          </span>
        </p>
      </div>
      <DetailRows>
        <DetailDisclosure
          icon={Terminal}
          title={w("调用示例", "Example")}
          hint={w("Key 保存为环境变量 TOKEN_MARKET_KEY", "Keep the key in TOKEN_MARKET_KEY")}
        >
          <Examples baseUrl={catalog.baseUrl} model={m.model} protocol={m.api} />
        </DetailDisclosure>
        <DetailDisclosure
          icon={Wrench}
          title={w("支持哪些请求", "What requests can do")}
          hint={w("文本和你自己执行的工具，可用于 Codex", "Text and tools you run, including Codex")}
        >
          <ul className={"grid list-disc gap-1 pl-4 " + muted}>
            <li>
              {w(
                "支持上方所选 API 的流式及非流式请求。",
                "Use the selected API with streaming or non-streaming requests.",
              )}
            </li>
            <li>
              {w(
                "不支持联网搜索、生成图片或代码解释器等托管工具。",
                "Hosted tools, including web search, image generation and code interpreter, are unavailable.",
              )}
            </li>
            <li>
              {w(
                "不支持图片、文件和 previous_response_id，请发送完整上下文。",
                "Images, files and previous_response_id are not supported. Send the full context.",
              )}
            </li>
          </ul>
        </DetailDisclosure>
        <DetailDisclosure
          icon={ReceiptText}
          title={w("怎么计费", "How charges work")}
          hint={w("失败免费，主动停止最多收 $0.10", "Failures are free. Stops cost at most $0.10.")}
        >
          <ul className={"grid list-disc gap-1 pl-4 " + muted}>
            <li>
              {w(
                "优先选择可用的最低价供应商，同价时优先复用当前会话。低价供给忙或不可用时，可能切换到更贵的供应商并按其价格收费。可在 API Key 中限定供应商和最高价格倍率。",
                "The lowest available price wins. Ties favor your current session. If cheaper suppliers are busy or unavailable, you may pay a higher rate. Set a price cap or limit suppliers in your API key settings.",
              )}
            </li>
            <li>
              {w(
                "每个进行中的请求暂占钱包 $0.10，结束后按实际用量结算。设置了 Key 额度时，额度按 $0.10 和预计输入费用中的较高值预留。",
                "Each running request holds $0.10 in your wallet. Key limits reserve the higher of $0.10 and estimated input cost. You pay for actual usage.",
              )}
            </li>
            <li>
              {w(
                "主动停止最多收 $0.10，优先按实测用量。缺少实测时取近 7 天同 Key、同模型、同供应商、同价同档的最近正常实付与本次估算的较低值。没有可靠依据免费。",
                "Stops cost at most $0.10. We use measured usage or the lower of the estimate and the latest comparable payment on this key in seven days. No reliable basis means no charge.",
              )}
            </li>
            <li>
              {w(
                "网络断开时，回答已完整生成的照常收费，其余免费。频繁断开可能触发限速。",
                "After a disconnect you pay only if the answer was complete. Repeated disconnects may trigger rate limits.",
              )}
            </li>
            <li>
              {w(
                "重试时带上同一个 Idempotency-Key，避免重复扣款。",
                "Reuse the Idempotency-Key on retries to avoid paying twice.",
              )}
            </li>
            <li>
              {w("停止请求：", "To stop a request, POST ")}
              <code>/v1/orders/&#123;id&#125;/cancel</code>
              {w("，订单号在响应头 X-TokenSwitch-Order-Id。", ". The ID is in X-TokenSwitch-Order-Id.")}
            </li>
          </ul>
        </DetailDisclosure>
      </DetailRows>
    </Dialog>
  );
}

export function Examples({
  baseUrl,
  model,
  protocol = "responses",
}: {
  baseUrl: string;
  model: string;
  protocol?: Api;
}) {
  const w = useWords();
  const body = JSON.stringify(sampleRequest(protocol, model, "Hello")).replaceAll("'", "'\\''");
  const curl =
    "curl -N '" +
    baseUrl +
    samplePath(protocol, model) +
    "' -H \"Authorization: Bearer $TOKEN_MARKET_KEY\" -H 'Content-Type: application/json' -d '" +
    body +
    "'";
  const codex = [
    `model = ${JSON.stringify(model)}`,
    'model_provider = "tokenswitch"',
    "",
    "[model_providers.tokenswitch]",
    'name = "TokenSwitch"',
    `base_url = ${JSON.stringify(baseUrl + "/v1")}`,
    'env_key = "TOKEN_MARKET_KEY"',
    'wire_api = "responses"',
  ].join("\n");
  return (
    <div className="grid gap-3">
      {protocol === "responses" && (
        <CopyValue label={w("Codex 配置 ~/.codex/config.toml", "Codex ~/.codex/config.toml")} value={codex} />
      )}
      <CopyValue label={"curl · " + apiNames[protocol]} value={curl} />
    </div>
  );
}

export function ThirdPartyRisk() {
  const w = useWords();
  return (
    <Risk
      more={w(
        "请求由其他用户的设备转发，对方技术上可以看到并保留内容。平台不向卖家提供你的账号和 IP，卖家只能看到国家或地区。",
        "Requests pass through devices run by other users, who could read and keep the content. They see your country or region, but not your account or IP address.",
      )}
    >
      {w(
        "请求由第三方卖家处理，请勿发送敏感信息。",
        "Third-party sellers process requests. Do not send sensitive data.",
      )}
    </Risk>
  );
}

type PurchaseState = { status: string; orderId?: string; accepted?: boolean };
async function queryIntent(nonce: string, action: "lookup" | "cancel") {
  const r = await authFetch(
    "/v1/token-market/me/intents/" + action,
    { method: "POST", headers: { "Idempotency-Key": nonce }, cache: "no-store" },
    readAuthState(),
  );
  if (!r.ok) throw Error("HTTP " + r.status);
  return (await r.json()) as PurchaseState;
}
function Recovery({ nonce, clear, onSettled }: { nonce: string; clear: () => void; onSettled?: () => void }) {
  const w = useWords();
  const [state, setState] = React.useState<PurchaseState>();
  const check = useAction();
  React.useEffect(() => {
    if (state?.status === "stopped" && !state.orderId) onSettled?.();
  }, [state, onSettled]);
  React.useEffect(() => {
    if (!onSettled) return;
    let current = true;
    const poll = () =>
      queryIntent(nonce, "lookup")
        .then((s) => {
          if (current)
            setState((old) => (old && !["unknown", "active", "awaiting_usage"].includes(old.status) ? old : s));
        })
        .catch(() => {});
    void poll();
    const timer = window.setInterval(() => {
      if (!document.hidden) void poll();
    }, 5000);
    return () => {
      current = false;
      window.clearInterval(timer);
    };
  }, [nonce, onSettled]);
  const active = !!onSettled && (!state || ["unknown", "active"].includes(state.status));
  return (
    <div className="grid gap-2 rounded-xl border border-slate-300 bg-white p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="mr-auto">
          {state?.status === "stopped" ? w("上次请求已停止", "Request stopped") : w("上次付费体验", "Last paid trial")}
        </span>
        {active ? (
          <Button
            variant="outline"
            className="h-9"
            isDisabled={check.busy}
            onPress={() => check.run(async () => setState(await queryIntent(nonce, "lookup")))}
          >
            {w("查询状态", "Check status")}
          </Button>
        ) : null}
        {active ? (
          <Button
            variant="outline"
            className="h-9"
            isDisabled={check.busy}
            onPress={() => check.run(async () => setState(await queryIntent(nonce, "cancel")))}
          >
            {w("停止请求", "Stop request")}
          </Button>
        ) : (
          <Button variant="outline" className="h-9" onPress={clear}>
            {w("关闭记录", "Dismiss")}
          </Button>
        )}
      </div>
      {state?.orderId ? <Receipt order={state.orderId} onSettled={onSettled} /> : null}
      {check.error ? <Alert status="warning">{check.error}</Alert> : null}
    </div>
  );
}
function TryDialog({
  m,
  close,
  connect,
  intent,
  remember,
}: {
  m: Model;
  close: () => void;
  connect: () => void;
  intent: string;
  remember: (id: string, expected?: string) => void;
}) {
  const w = useWords();
  const [prompt, setPrompt] = React.useState("");
  const [output, show] = React.useState("");
  const [order, setOrder] = React.useState("");
  const [stopping, setStopping] = React.useState(false);
  const [notice, notify] = React.useState("");
  const { run, busy, error } = useAction();
  const stop = useAction();
  const settled = React.useCallback(() => {
    if (intent) remember("", intent);
  }, [intent, remember]);
  const generate = () =>
    run(async () => {
      const nonce = crypto.randomUUID();
      remember(nonce);
      show("");
      setOrder("");
      setStopping(false);
      notify("");
      stop.clear();
      const r = await authFetch(
        "/v1/token-market/me/try?" +
          new URLSearchParams({ supplier: m.supplier, api: m.api ?? "responses", model: m.model, stream: "true" }),
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Token-Market-Consent": "paid",
            "Idempotency-Key": nonce,
            "X-Token-Market-Quote": m.quote ?? "",
          },
          body: JSON.stringify(sampleRequest(m.api ?? "responses", m.model, prompt)),
        },
        readAuthState(),
      );
      const id = r.headers.get("x-tokenswitch-order-id") || "";
      setOrder(id);
      if (!id && r.status >= 400 && r.status < 500) remember("", nonce);
      if (r.status === 409 && !id)
        throw Error(w("报价或请求状态已变化，请关闭并重新确认。", "The quote or request changed. Reopen to confirm."));
      if (!r.ok || !r.body)
        throw new Error(
          r.status === 402
            ? w("余额不足，至少需要 $0.10", "At least $0.10 is required")
            : r.status === 503
              ? w("暂时没有可用供给，请稍后重试", "No supply is currently available. Try again later.")
              : (await r.json().catch(() => ({}))).message || w("请求失败", "Request failed"),
        );
      if (r.status === 202) {
        const state = await queryIntent(nonce, "lookup");
        setOrder(state.orderId ?? id);
        return;
      }
      const done = await readPreview(r.body, show, m.api);
      if (done === "truncated")
        notify(w("输出达到长度上限，按实际用量收费。", "The output limit was reached. Actual usage is charged."));
      if (!done)
        notify(w("回答未完整返回，费用以下方订单为准。", "The answer is incomplete. See the order for the charge."));
    });
  return (
    <Dialog title={modelName(m.model)} subtitle={<Provider id={m.supplier} />} close={close}>
      <ThirdPartyRisk />
      <Tariff price={m.price} ppm={m.coefficientPpm} />
      <textarea
        className={field + " min-h-28 py-2"}
        value={prompt}
        disabled={busy || !!order || !!intent}
        aria-label={w("测试内容", "Test message")}
        placeholder={w("输入测试内容", "Enter a test message")}
        onChange={(e) => setPrompt(e.target.value)}
      />
      {!busy && (order || stopping || intent) ? (
        <Button variant="outline" className="h-11" onPress={close}>
          {w("返回广场", "Back to models")}
        </Button>
      ) : busy ? (
        <Button
          className="h-11"
          variant="outline"
          isDisabled={!intent || stopping || stop.busy}
          onPress={() =>
            stop.run(async () => {
              const result = await queryIntent(intent, "cancel");
              if (result.orderId) setOrder(result.orderId);
              setStopping(!!result.accepted);
              notify(
                result.accepted
                  ? w("已受理停止请求。", "Stop accepted.")
                  : w("请求已结束或正在核验，请查看订单。", "Already finished or verifying. Check the receipt."),
              );
            })
          }
        >
          <Square className="size-4" />
          {stopping ? w("正在停止…", "Stopping…") : w("停止请求", "Stop request")}
        </Button>
      ) : (
        <Button className="h-11" variant="primary" isDisabled={!prompt.trim()} onPress={generate}>
          {w("同意并付费体验", "Accept and send paid request")}
        </Button>
      )}
      {busy && !stopping ? (
        <p role="status" className="text-sm text-slate-700">
          {output ? w("正在生成回复…", "Generating a response…") : w("正在等待模型回复…", "Waiting for the model…")}
        </p>
      ) : !busy && intent && !order ? (
        <p role="status" className={muted}>
          {w(
            "返回广场可查询这次请求或申请停止。请勿重复发送。",
            "Return to Models to check or stop this request. Do not resend it.",
          )}
        </p>
      ) : !order ? (
        <p className={muted}>
          {w(
            "按实际用量收费。主动停止最多 $0.10，无可靠计费依据免费。关闭窗口后仍可查询或停止。",
            "Actual usage is billed. Stops cost at most $0.10 and are free without reliable evidence. You can check or stop after closing.",
          )}
        </p>
      ) : null}
      {output ? (
        <pre className="max-h-72 overflow-y-auto whitespace-pre-wrap break-words rounded-lg border border-slate-300 bg-slate-50 p-3 font-sans text-sm">
          {output}
        </pre>
      ) : null}
      {notice ? <Alert status="warning">{notice}</Alert> : null}
      {order && !busy ? (
        <Receipt
          key={order}
          order={order}
          onSettled={settled}
          connect={() => {
            close();
            connect();
          }}
        />
      ) : null}
      {error || stop.error ? <Alert status="danger">{error || stop.error}</Alert> : null}
    </Dialog>
  );
}

function Receipt({ order, onSettled, connect }: { order: string; onSettled?: () => void; connect?: () => void }) {
  const w = useWords();
  const [revision, reload] = React.useReducer((n) => n + 1, 0);
  const result = useData<Ledger>("me/orders?id=" + encodeURIComponent(order), revision);
  const item = result.data?.items.find((o) => o.id === order);
  React.useEffect(() => {
    if (item?.settledMs) onSettled?.();
  }, [item?.settledMs, onSettled]);
  // A late usage report may take up to five minutes. Never call /try
  // again to obtain a missing receipt.
  React.useEffect(() => {
    if (result.loading || item?.settledMs || revision >= 62) return;
    const timer = window.setTimeout(reload, 5000);
    return () => window.clearTimeout(timer);
  }, [revision, result.loading, item?.settledMs]);
  return (
    <div
      className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-slate-300 bg-white px-3 py-2.5"
      role="status"
    >
      {item?.settledMs ? (
        <span className="text-sm text-slate-600">
          {w("本次实付", "Paid")}{" "}
          <b className="text-base font-semibold tabular-nums text-slate-900">{money(item.paidUnits)}</b>
        </span>
      ) : (
        <span className="text-sm text-slate-600">
          {result.error || revision >= 62
            ? w("请在订单中核对结算结果", "Check the order for settlement")
            : w("正在核对用量与费用…", "Checking the final charge…")}
        </span>
      )}
      <a
        className="text-xs text-sky-800 underline"
        href={"/token-market/?view=usage&order=" + encodeURIComponent(order)}
      >
        {w("查看订单", "View order")}
      </a>
      {connect && item?.settledMs && item.status === "success" ? (
        <Button variant="primary" size="sm" className="h-9" onPress={connect}>
          <KeyRound className="size-4" />
          {w("获取 API Key", "Get an API key")}
        </Button>
      ) : null}
    </div>
  );
}
