"use client";
import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import { priceParts, type Burn } from "@/components/market/actual-price";
import { BurnNote, PriceParts, UsageTrend } from "@/components/market/usage-comparison";
import * as React from "react";
import { Button, Drawer } from "@heroui/react";
import { Calculator, Check, CirclePlay, Copy, KeyRound, ReceiptText, ShieldCheck, Wrench } from "lucide-react";
import { VerificationBadge } from "@/components/common/market-verification";
import { ShareButton } from "@/components/market/daily/share-button";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { SegmentedControl } from "@/components/common/segmented-control";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { drawerDialogClassName } from "@/components/dashboard/share-dashboard-utils";
import { formatTokenMillions } from "@/lib/token-units";
import { cn } from "@/lib/utils";
import {
  date,
  heading,
  modelName,
  muted,
  OfficialPriceLine,
  Provider,
  tab,
  Tariff,
  useStatusNames,
  useWords,
  type Api,
  type Catalog,
  type Model,
  type Price,
  type Spend,
  type Words,
} from "./common";
import { apiNames } from "./endpoints";
import { trialOffer } from "./first-call";
import { capabilityText, offerStatus, readyPercent, type ModelGroup, type OfferStatus } from "./model-groups";
import { priceBadge } from "./pricing";
import { firstToken, outputRate, seconds } from "./speed";
import { searchRate } from "./search";
import { marketSearchText } from "./setup";
import { SetupGuide } from "./setup-guide";
import { TrialPane } from "./trial";
import { idOf, offerHref, otherUses, ownSource, usageEstimate, usageName, type Use, type UsageView } from "./usage-view";

const DOTS: Record<OfferStatus, string> = {
  ready: "bg-emerald-500",
  busy: "bg-amber-500",
  offline: "bg-slate-400",
  unpriced: "bg-slate-400",
  paused: "bg-slate-400",
};

export function StatusDot({ status }: { status: OfferStatus }) {
  return <span aria-hidden className={"size-1.5 shrink-0 rounded-full " + DOTS[status]} />;
}

/** The discount as a buyer reads it, such as "1 折". */
export function Discount({ ppm, burn }: { ppm: number; burn?: Burn }) {
  const parts = priceParts(ppm, burn, useWords());
  return (
    <span className={"rounded-md bg-orange-100/70 px-1.5 py-0.5 text-xs font-semibold leading-4 tabular-nums text-orange-800 " +
      (parts.length === 1 ? "inline-flex shrink-0 items-center whitespace-nowrap" : "inline-block min-w-0 text-right")}>
      <PriceParts parts={parts} />
    </span>
  );
}

/** Estimated cost of 100M tokens now, and at list price when that is higher. */
export function estimates(m: Model, usage: UsageView) {
  if (!m.price?.rates["standard/base"]) return undefined;
  const now = usageEstimate(m, usage)?.total;
  return {
    now,
    list: now && m.coefficientPpm < 1_000_000 ? usageEstimate(m, usage, 1_000_000)?.total : undefined,
  };
}

/** Safe inside a button: the full explanation of a reviewed source sits in the drawer header. */
export function Supplier({ id }: { id: string }) {
  return (
    <>
      <Provider id={id} />
      {id === "router_verified" ? <ShieldCheck aria-hidden className="ml-1 size-3.5 shrink-0 text-sky-700" /> : null}
    </>
  );
}

/** The token count above which the long-context price applies, such as `>272K`. */
function longLabel(price: Price) {
  const n = price.longContextThreshold;
  if (n == null) return "";
  return (price.longContextInclusive ? "≥" : ">") + (n % 1000 ? n.toLocaleString() : n / 1000 + "K");
}

export function CopyId({ id }: { id: string }) {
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

/** The last 24 hours, oldest first. */
export function HourBars({ m, className }: { m: Model; className: string }) {
  const w = useWords();
  return (
    <span
      role="img"
      aria-label={w("24 小时可用率", "24h availability") + " " + readyPercent(m)}
      className={"flex min-w-0 gap-0.5 " + className}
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
            className="min-w-0 flex-1 overflow-hidden rounded-[3px] bg-slate-200"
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
    </span>
  );
}

function Availability({ m }: { m: Model }) {
  const w = useWords();
  const percent = (count: number) => (m.sampleMinutes ? ((100 * count) / m.sampleMinutes).toFixed(1) + "%" : "—");
  return (
    <div className="grid gap-2">
      <p className="flex items-baseline justify-between gap-2 text-[13px] leading-5 text-slate-600">
        <span>{w("24 小时可用率", "24h availability")}</span>
        <span className="text-sm font-semibold tabular-nums text-slate-900">{readyPercent(m)}</span>
      </p>
      <HourBars m={m} className="h-6" />
      <ul className={"flex flex-wrap gap-x-4 gap-y-1 tabular-nums " + muted}>
        {[
          { color: "bg-emerald-500", label: w("可接单", "Ready"), value: readyPercent(m) },
          { color: "bg-amber-400", label: w("全忙", "Busy"), value: percent(m.busyMinutes) },
          { color: "bg-rose-400", label: w("无供给", "Offline"), value: percent(m.sampleMinutes - m.availableMinutes) },
          {
            color: "bg-slate-200",
            label: w("未采样", "Not sampled"),
            value: Math.max(0, 1440 - m.sampleMinutes).toLocaleString() + w(" 分钟", " min"),
          },
        ].map((part) => (
          <li key={part.label} className="inline-flex items-center gap-1.5">
            <span aria-hidden className={"size-2 shrink-0 rounded-[3px] " + part.color} />
            {part.label} <span className="text-slate-900">{part.value}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function Speed({ speed }: Pick<Model, "speed">) {
  const { t } = useLocaleText();
  const few = t("market.token.few");
  return (
    <div className={muted + " grid gap-1 tabular-nums"}>
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
        <dt>{t("market.token.firstTime")}</dt>
        <dd className="text-right font-medium text-slate-900">
          {speed ? t("market.token.percentiles", {
            p50: seconds(t, speed.firstMsP50),
            p90: seconds(t, speed.firstMsP90),
          }) : few}
        </dd>
        <dt>{t("market.token.output")}</dt>
        <dd className="text-right font-medium text-slate-900">
          {speed?.tokensPerSecP50 == null
            ? few
            : t("market.token.rateEstimate", { rate: outputRate(t, speed.tokensPerSecP50) })}
        </dd>
      </dl>
      {speed && <p className="text-right">{t("market.token.samples", { count: speed.samples })}</p>}
    </div>
  );
}

/** What the figures assume when there are not enough orders to go by. */
function assumption(use: Use, writes: boolean, w: Words) {
  if (use === "calls")
    return w("假设不走缓存，95% 是输入，5% 是输出。", " Assumes no caching, with 95% input and 5% output.");
  return writes
    ? w("假设约 93% 是缓存读取，6% 是缓存写入。", " Assumes about 93% cache reads and 6% cache writes.")
    : w("假设 98% 是缓存读取，没有缓存写入。", " Assumes 98% cache reads and no cache writes.");
}

function EstimateDetails({ m, price, usage }: { m: Model; price: Price; usage: UsageView }) {
  const w = useWords();
  const estimate = usageEstimate(m, usage);
  const name = usageName(usage.use, w);
  if (!estimate) {
    return (
      <p className={"px-3 py-3 " + muted}>
        {w(
          `计费单价不完整，暂无法按「${name}」估算每 1 亿 Token 的费用。`,
          `Some rates needed for the 100M token estimate (${name}) are unavailable.`,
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
  const own = usage.use === "mine" ? usage.mine : null;
  const source = own ? ownSource(w, own.orders)
    : asOfMs ? w("近 7 天真实用量", "Last 7 days of usage") : w("默认估算", "Default estimate");
  return (
    <DetailDisclosure
      icon={Calculator}
      title={w("每 1 亿 Token 估价", "100M token estimate") + " · " + name + " · " + estimate.total}
      hint={[
        source,
        w("输入缓存命中率 ", "Input cache hit rate ") + hitRate,
        w("输出占比 ", "Output share ") + outputShare,
      ].join(" · ")}
    >
      {asOfMs ? (
        <p className={muted}>
          {own ? null : w("长上下文 Token 占比 ", "Long-context token share ") + longShare + " · "}
          {w("统计至 ", "Through ") + date(asOfMs)}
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
              {asOfMs && !own ? (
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
        {own
          ? w(
              "你在所有模型上的用量分布，以当前供应商的常规档折后价重算。",
              "Your usage across all models is repriced at this supplier’s standard rates after discount.",
            )
          : asOfMs
            ? w(
                "这种用法在该模型所有供应商的用量分布，以当前供应商的折后价重算。",
                "This kind of usage across all suppliers of this model is repriced at this supplier’s current rates.",
              )
            : w(
                "暂无可用的历史样本，按常规档折后价估算。",
                "No usable history yet, so standard rates after discount apply.",
              ) + assumption(usage.use, items.some((item) => item.field.startsWith("cacheWrite")), w)}
        {items.some((item) => item.field === "cacheWriteUnknown")
          ? w(
              "写入时长未知时按所在档最高写入单价估算。",
              " Unknown cache lifetimes use the highest write rate in that tier.",
            )
          : null}
        {w("实际费用取决于每次请求的用量和档位。", " Actual charges depend on each request’s usage and tier.")}
      </p>
    </DetailDisclosure>
  );
}

/** On phones, availability and latency wrap under the supplier name. */
const COLUMNS = "grid-cols-[minmax(0,1fr)_3.75rem_5rem] sm:grid-cols-[minmax(0,1fr)_4.5rem_6rem_4.5rem_5rem]";

type Pane = "price" | "connect" | "try";

/** One model, with its suppliers side by side. The list stays behind it. */
export function ModelDrawer({
  group,
  usage,
  chooseUse,
  supplier,
  initialApi,
  alertSlot,
  choose,
  catalog,
  low,
  spend,
  user,
  intent,
  remember,
  recovery,
  onSettled,
  close,
  openKeys,
}: {
  group: ModelGroup;
  usage: UsageView;
  chooseUse: (use: Use) => void;
  supplier: string;
  initialApi?: Api;
  alertSlot?: React.ReactNode;
  choose: (offer: Model) => void;
  catalog: Catalog;
  low: boolean;
  spend?: Spend;
  user?: string;
  intent: string;
  remember: (id: string, expected?: string) => void;
  recovery: React.ReactNode;
  onSettled: () => void;
  close: () => void;
  openKeys: (offer: Model) => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const names = useStatusNames();
  const [pane, setPane] = React.useState<Pane>("price");
  const [tried, setTried] = React.useState(false);
  const [api, setApi] = React.useState(initialApi);
  const [prompt, setPrompt] = React.useState("");
  const [running, setRunning] = React.useState(false);
  const offer = group.offers.find((m) => m.supplier === supplier) ?? group.offers[0];
  const price = estimates(offer, usage)?.now;
  const sharePrice = price ? price + w(" / 1 亿 Token", " per 100M tokens") + " · " + usageName(usage.use, w) : offer.price ? priceBadge(offer.coefficientPpm, w) : names.unpriced;
  const endpoints = offer.endpoints ?? [offer];
  // Stay on the chosen API while its supply comes and goes.
  const m = { ...(endpoints.find((v) => v.api === api) ?? offer), endpoints };
  React.useEffect(() => {
    if (m.api && m.api !== api) setApi(m.api);
  }, [m.api, api]);
  const capabilities = capabilityText(m.capabilities, w);
  const others = otherUses(m, usage);
  const show = (next: Pane) => {
    if (next === "try") setTried(true);
    setPane(next);
  };
  const id = React.useId();
  const apis =
    endpoints.length > 1 ? (
      <div role="group" aria-label="API" className="flex flex-wrap gap-1">
        {endpoints.map((v) => (
          <button
            key={v.api}
            className={tab(v.api === m.api) + " disabled:cursor-not-allowed disabled:opacity-60"}
            aria-pressed={v.api === m.api}
            disabled={running}
            onClick={() => setApi(v.api)}
          >
            <StatusDot status={offerStatus(v, catalog.open)} />
            {apiNames[v.api ?? "responses"]}
          </button>
        ))}
      </div>
    ) : null;
  return (
    <Drawer.Backdrop
      isOpen
      isDismissable={!prompt}
      isKeyboardDismissDisabled={!!prompt}
      onOpenChange={(open) => !open && close()}
    >
      <Drawer.Content placement="right">
        <Drawer.Dialog
          className={cn(
            drawerDialogClassName,
            "!w-full !max-w-none gap-0 !p-0 sm:!w-[min(680px,calc(100vw-4rem))] sm:rounded-l-2xl",
          )}
        >
          <Drawer.CloseTrigger />
          <Drawer.Header className="gap-0 px-4 pb-3 pt-4 sm:px-6 sm:pt-5">
            <Drawer.Heading className="min-w-0 pr-12 text-xl font-semibold leading-7 tracking-tight [overflow-wrap:anywhere]">
              {modelName(group.model)}
            </Drawer.Heading>
            {capabilities && <p className={muted}>{capabilities}</p>}
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 pr-12 pt-1">
              <CopyId id={group.model} />
              <ShareButton href={offerHref(idOf(offer), usage.use)} text={modelName(group.model) + " · " + sharePrice} />
              {m.supplier === "router_verified" ? <VerificationBadge model={m.model} /> : null}
              {alertSlot}
            </div>
          </Drawer.Header>
          <Drawer.Body className="!m-0 grid min-w-0 auto-rows-max grid-cols-1 content-start gap-5 px-4 pb-6 pt-1 text-sm sm:px-6">
            <SellerRequestNotice />
            <section aria-label={w("供应商", "Suppliers")} className="grid min-w-0 gap-1.5">
              <div className={"grid items-end gap-x-2 px-3 " + COLUMNS}>
                <h4 className={heading}>
                  {w("供应商", "Suppliers")}
                  {group.offers.length > 1 ? (
                    <span className="ml-1.5 tabular-nums text-slate-400">{group.offers.length}</span>
                  ) : null}
                </h4>
                <span className="text-right text-xs text-slate-500">{w("折扣", "Discount")}</span>
                <span className="text-right text-xs text-slate-500">
                  <span className="block">{w("每 1 亿 Token", "Per 100M")}</span>
                  <span className="block">{usageName(usage.use, w)}</span>
                </span>
                <span className="hidden text-right text-xs text-slate-500 sm:block">{w("24h 可用", "24h up")}</span>
                <span className="hidden text-right text-xs text-slate-500 sm:block">{t("market.token.first")}</span>
              </div>
              <div role="group" aria-label={w("选择供应商", "Choose a supplier")} className="grid gap-1.5">
                {group.offers.map((row) => {
                  const v = row.endpoints?.find((e) => e.api === m.api) ?? row;
                  const first = v.api === m.api ? v.speed?.firstMsP50 : null;
                  const on = v.supplier === m.supplier;
                  const status = offerStatus(v, catalog.open);
                  const total = estimates(v, usage);
                  return (
                    <button
                      key={v.supplier}
                      aria-pressed={on}
                      disabled={running && !on}
                      onClick={() => choose(v)}
                      className={
                        "grid min-h-12 items-center gap-x-2 rounded-xl border px-3 py-2 text-left text-xs outline-none transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-60 " +
                        COLUMNS +
                        (on ? " border-sky-300 bg-sky-50" : " border-slate-300 bg-white hover:bg-slate-50")
                      }
                    >
                      <span className="grid min-w-0 gap-0.5">
                        <span className="flex min-w-0 items-center text-[13px] font-medium text-slate-900">
                          <Supplier id={v.supplier} />
                        </span>
                        <span className="flex flex-wrap items-center gap-x-1.5 text-[11px] leading-4 text-slate-600">
                          <StatusDot status={status} />
                          {names[status]}
                          {trialOffer([row], user, spend) ? (
                            <span className="font-medium text-emerald-800">{w("可试用", "Free trial")}</span>
                          ) : null}
                          <span>{v.searchPicos ? w("可联网搜索", "Web search") : w("不支持联网搜索", "No web search")}</span>
                          <span className="tabular-nums sm:hidden">· 24h {readyPercent(v)}</span>
                          {first != null && <span className="basis-full tabular-nums sm:hidden">{firstToken(t, first)}</span>}
                        </span>
                      </span>
                      <span className="text-right">{v.price ? <Discount ppm={v.coefficientPpm} /> : "—"}</span>
                      <span className="text-right text-sm font-semibold tabular-nums text-slate-900">
                        {total?.now ?? "—"}
                      </span>
                      <span className="hidden text-right tabular-nums text-slate-700 sm:block">{readyPercent(v)}</span>
                      <span className="hidden text-right tabular-nums text-slate-700 sm:block">
                        {first == null ? "—" : seconds(t, first)}
                      </span>
                      {v.burnMilli == null ? null : (
                        <span className="col-span-full mt-1">
                          <Discount ppm={v.coefficientPpm} burn={v.burnMilli} />
                        </span>
                      )}
                      <BurnNote item={v} token />
                      <UsageTrend value={v.usageComparison} pooled />
                    </button>
                  );
                })}
              </div>
              {others.length ? (
                <div className={"flex flex-wrap items-center gap-x-3 px-3 " + muted}>
                  {others.map(({ use, total }, i) => (
                    <button
                      // By position, so the focus stays here after a switch.
                      key={i}
                      type="button"
                      className="inline-flex min-h-9 items-center rounded text-left font-medium tabular-nums text-accent underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                      onClick={() => chooseUse(use)}
                    >
                      {w(`换成${usageName(use, w)}约 ${total}`, `Switch to ${usageName(use, w)}, about ${total}`)}
                    </button>
                  ))}
                </div>
              ) : null}
            </section>
            <SegmentedControl<Pane>
              value={pane}
              onChange={show}
              ariaLabel={w("模型详情", "Model details")}
              size="md"
              fullWidth
              items={[
                { id: "price", label: w("价格", "Pricing") },
                { id: "connect", label: w("接入", "Connect") },
                { id: "try", label: w("体验", "Try") },
              ]}
            />
            {pane === "price" ? (
              <div role="tabpanel" aria-label={w("价格", "Pricing")} className="grid min-w-0 gap-5">
                {apis}
                <Tariff price={m.price} ppm={m.coefficientPpm} compare />
                <OfficialPriceLine change={m.officialChange} />
                <div className="flex flex-wrap items-baseline gap-2 text-sm text-slate-800">
                  {m.searchPicos ? (
                    <>
                      <span>{w("联网搜索", "Web search")}</span>
                      <span className="ml-auto font-medium tabular-nums">
                        {searchRate(m.searchPicos, m.coefficientPpm)}{w("/次", " per search")}
                      </span>
                      {m.coefficientPpm !== 1_000_000 && (
                        <s className="text-xs tabular-nums text-slate-500">{searchRate(m.searchPicos, 1_000_000)}</s>
                      )}
                    </>
                  ) : w("不支持联网搜索", "Web search is unavailable")}
                </div>
                <div className="grid gap-1 border-t border-slate-200 pt-4">
                  <Availability m={m} />
                  <p className={"flex justify-between " + muted}>
                    <span>{w("24 小时成功率", "24h success")}</span>
                    <span className="font-medium tabular-nums text-slate-900">
                      {m.requests
                        ? ((100 * m.successes) / m.requests).toFixed(1) + "% · " + m.successes + "/" + m.requests
                        : w("暂无请求", "No requests")}
                    </span>
                  </p>
                  <Speed speed={m.speed} />
                </div>
                <DetailRows>
                  {m.price?.rates["standard/base"] ? (
                    <EstimateDetails m={m} price={m.price} usage={usage} />
                  ) : null}
                  <DetailDisclosure
                    icon={ReceiptText}
                    title={w("怎么计费", "How charges work")}
                    hint={w("失败免费，主动停止最多收 $0.10", "Failures are free. Stops cost at most $0.10.")}
                  >
                    <ul className={"grid list-disc gap-1 pl-4 " + muted}>
                      <li>
                        {w(
                          "先选最低价的可用供应商，繁忙时可能换到更贵的，按实际接单方的价格收费。可在 Key 中限价或限定供应商。",
                          "The cheapest available supplier serves first. If it is busy, a more expensive one may, at its own price. Set a cap or limit suppliers on your key.",
                        )}
                      </li>
                      <li>
                        {w(
                          "进行中的请求暂占钱包 $0.10，结束后按实际用量结算。",
                          "A running request holds $0.10 in your wallet, then settles at actual usage.",
                        )}
                      </li>
                      <li>
                        {w(
                          "主动停止按输入和已收到的输出收费，最多 $0.10。断网时，回答未完整生成则免费。",
                          "Stopping charges the input and the output you received, up to $0.10. A disconnect is free unless the answer was complete.",
                        )}
                      </li>
                      <li>
                        {w(
                          "重试时带上同一个 Idempotency-Key，避免重复扣款。",
                          "Reuse the Idempotency-Key on retries to avoid paying twice.",
                        )}
                      </li>
                    </ul>
                  </DetailDisclosure>
                </DetailRows>
              </div>
            ) : null}
            {pane === "connect" ? (
              <div role="tabpanel" aria-label={w("接入", "Connect")} className="grid min-w-0 gap-4">
                {catalog.baseUrl ? (
                  <SetupGuide
                    baseUrl={catalog.baseUrl}
                    model={m.model}
                    allowWebSearch={!!m.searchPicos}
                    apis={endpoints.map((v) => v.api ?? "responses")}
                    api={m.api ?? "responses"}
                    setApi={setApi}
                    market={{ models: catalog.models, open: catalog.open, choose, running }}
                    statusOf={(id) =>
                      offerStatus(endpoints.find((v) => (v.api ?? "responses") === id) ?? m, catalog.open)
                    }
                  />
                ) : null}
                <DetailRows>
                  <DetailDisclosure
                    icon={Wrench}
                    title={w("支持哪些请求", "What requests can do")}
                    hint={w("文本、图片、PDF 和你自己执行的工具", "Text, images, PDFs and tools you run")}
                  >
                    <ul className={"grid list-disc gap-1 pl-4 " + muted}>
                      <li>
                        {w(
                          "图片和 PDF 须随请求内联发送（base64）。不支持链接、文件 ID、音频和视频。",
                          "Send images and PDFs inline as base64. Links, file IDs, audio and video are not supported.",
                        )}
                      </li>
                      <li>
                        {w(
                          "Claude 的 Messages（订阅或 API Key）、OpenAI 的 Responses 和 Chat（仅 API Key）以及 Gemini API 可直接读取 PDF。其他来源会跳过 PDF，并告诉模型它没看到这个文件。",
                          "Claude Messages (subscription or API key), OpenAI Responses and Chat (API key only), and the Gemini API can read PDFs. Other sources skip the PDF and tell the model it hasn’t seen the file.",
                        )}
                      </li>
                      <li>{marketSearchText(w).details}</li>
                      <li>
                        {w(
                          "每次请发送完整上下文，不支持 previous_response_id。",
                          "Send the full context each time. previous_response_id is not supported.",
                        )}
                      </li>
                    </ul>
                  </DetailDisclosure>
                </DetailRows>
              </div>
            ) : null}
            {/* Kept once opened, so a look at the price does not drop a running request. */}
            {tried ? (
              <div
                role="tabpanel"
                aria-label={w("体验", "Try")}
                hidden={pane !== "try"}
                className={pane === "try" ? "grid min-w-0 gap-4" : undefined}
              >
                {apis}
                <TrialPane
                  key={idOf(m) + "/" + m.api}
                  m={m}
                  open={catalog.open}
                  user={user}
                  low={low}
                  spend={spend}
                  prompt={prompt}
                  setPrompt={setPrompt}
                  intent={intent}
                  remember={remember}
                  recovery={recovery}
                  onBusy={setRunning}
                  onSettled={onSettled}
                />
              </div>
            ) : null}
          </Drawer.Body>
          <Drawer.Footer className="!mt-0 gap-2 border-t border-slate-200 px-4 py-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] sm:px-6">
            {pane === "try" ? null : (
              <Button className="h-11 max-sm:flex-1" variant="outline" onPress={() => show("try")}>
                <CirclePlay className="size-4" />
                {w("体验", "Try")}
              </Button>
            )}
            <Button
              className="h-11 max-sm:flex-1"
              variant="primary"
              isDisabled={!m.quote || !m.price || !catalog.baseUrl || running}
              onPress={() => openKeys(m)}
            >
              <KeyRound className="size-4" />
              {w("获取 API Key", "Get an API key")}
            </Button>
          </Drawer.Footer>
        </Drawer.Dialog>
      </Drawer.Content>
    </Drawer.Backdrop>
  );
}
