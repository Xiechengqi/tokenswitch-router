"use client";

import * as React from "react";
import Link from "next/link";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Button } from "@heroui/react";
import { ArrowRight, ChevronDown, Minus, Plus } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { choice, chosen, other, Tag, useDaily } from "@/components/market/daily/common";
import { moneyCents } from "@/components/market/daily/model";
import { useWords, type Words } from "@/components/market/token/common";
import { priceBadge } from "@/components/market/token/pricing";
import { idleAccounts, type SpareSum } from "@/components/market/daily/spare";
import { useLoginContextKey } from "@/lib/use-login-context";
import { cn } from "@/lib/utils";
import { availableGuideDailies, compareMarkets, GUIDE_DAILY_AMOUNTS, nearestGuideDaily, type GuideDailyAmount, type MarketGuideFamily, type MarketGuideResponse } from "./compare";

const STORAGE_KEY = "tokenswitch.market-guide.collapsed";
const PRODUCT_ORDER = ["openai", "anthropic", "google", "xai"] as const;
const PRODUCT_NAME: Record<string, string> = {
  openai: "ChatGPT",
  anthropic: "Claude",
  google: "Gemini",
  xai: "Grok",
};

const cardFocus = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const linkFocus = "rounded focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";
const useIsomorphicLayoutEffect = typeof window === "undefined" ? React.useEffect : React.useLayoutEffect;

function readCollapsed() {
  try {
    return window.localStorage.getItem(STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function writeCollapsed(collapsed: boolean) {
  try {
    window.localStorage.setItem(STORAGE_KEY, collapsed ? "1" : "0");
  } catch {
    // The choice is only a convenience.
  }
}

function useMarketGuide() {
  const [state, setState] = React.useState<{ data?: MarketGuideResponse; settled: boolean }>({ settled: false });
  React.useEffect(() => {
    let active = true;
    let running = false;
    let controller: AbortController | undefined;
    const load = async () => {
      if (running) return;
      running = true;
      controller = new AbortController();
      try {
        const response = await fetch("/v1/market-guide", { cache: "no-store", signal: controller.signal });
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const data = (await response.json()) as MarketGuideResponse;
        if (active) setState({ data, settled: true });
      } catch {
        if (active) setState((old) => ({ ...old, settled: true }));
        // The guide keeps its last good numbers; a first failure simply shows no numbers.
      } finally {
        running = false;
      }
    };
    const refresh = () => {
      if (!document.hidden) void load();
    };
    void load();
    const timer = window.setInterval(refresh, 30_000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      controller?.abort();
    };
  }, []);
  return state;
}

function tokenStat(guide: MarketGuideResponse | undefined, w: Words) {
  const token = guide?.token;
  if (!token || !token.open) return "";
  if (token.models <= 0) return w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  const parts: string[] = [];
  if (token.lowestPpm != null) {
    const price = priceBadge(token.lowestPpm, w);
    parts.push(w(price + "起", (token.lowestPpm < 1_000_000 ? "up to " : "from ") + price));
  }
  parts.push(w(`${token.models} 个模型可用`, token.models === 1 ? "1 model available" : `${token.models} models available`));
  return parts.join(" · ");
}

function shareStat(guide: MarketGuideResponse | undefined, w: Words) {
  const share = guide?.share;
  if (!share || !share.open) return "";
  if (share.offers <= 0) return w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  if (share.from30 == null) return "";
  return w(
    `每天 $30 额度，30 天 ${moneyCents(share.from30)} 起 · ${share.offers} 个可买`,
    `$30 a day, 30 days from ${moneyCents(share.from30)} · ${share.offers === 1 ? "1 available" : `${share.offers} available`}`,
  );
}

function clientStat(guide: MarketGuideResponse | undefined, w: Words) {
  const client = guide?.client;
  if (!client) return "";
  if (client.available <= 0) return w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  if (client.fromCents == null) return "";
  const approval = client.approval ? w(" · 需卖家批准", " · seller approval needed") : "";
  const free = client.fromCents === 0;
  return w(
    `${free ? "有免费的" : `${moneyCents(client.fromCents)}/月起`} · ${client.available} 台可租${approval}`,
    `${free ? "Some are free" : `from ${moneyCents(client.fromCents)}/month`} · ${client.available === 1 ? "1 machine rentable" : `${client.available} machines rentable`}${approval}`,
  );
}

function DaysStepper({ value, onChange, w }: { value: number; onChange: (days: number) => void; w: Words }) {
  const [text, setText] = React.useState(String(value));
  React.useEffect(() => setText(String(value)), [value]);
  const clamp = (next: number) => Math.min(30, Math.max(1, next));
  const commit = () => {
    const next = clamp(Number.parseInt(text, 10) || 1);
    setText(String(next));
    if (next !== value) onChange(next);
  };
  const step = (by: 1 | -1) => onChange(clamp(value + by));
  const button =
    "grid h-full w-8 shrink-0 place-items-center rounded-md text-slate-700 transition-colors hover:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:text-slate-300 disabled:hover:bg-transparent";
  return (
    <div
      role="group"
      aria-label={w("每月使用天数", "Days of use each month")}
      className="inline-flex h-9 max-w-full items-center rounded-lg border border-input bg-white p-0.5 hover:border-slate-400 has-[input:focus-visible]:ring-2 has-[input:focus-visible]:ring-inset has-[input:focus-visible]:ring-ring"
    >
      <button type="button" className={button} aria-label={w("减少天数", "Fewer days")} disabled={value <= 1} onClick={() => step(-1)}>
        <Minus aria-hidden className="size-4" />
      </button>
      <label className="flex min-w-0 items-baseline justify-center px-1 font-semibold tabular-nums text-slate-900">
        <span className="sr-only">{w("每月使用天数", "Days of use each month")}</span>
        <input
          inputMode="numeric"
          autoComplete="off"
          className="w-8 bg-transparent text-center text-sm font-semibold tabular-nums !outline-none"
          value={text}
          onChange={(event) => setText(event.target.value.replace(/\D/g, "").slice(0, 2))}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              commit();
            } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
              event.preventDefault();
              step(event.key === "ArrowUp" ? 1 : -1);
            }
          }}
        />
        <span className="ml-1 text-xs font-normal text-slate-600">{w("天/月", "days/mo")}</span>
      </label>
      <button type="button" className={button} aria-label={w("增加天数", "More days")} disabled={value >= 30} onClick={() => step(1)}>
        <Plus aria-hidden className="size-4" />
      </button>
    </div>
  );
}

/** An owner with unused accounts sees how much; everyone else the general line.
 * `ready` is false until it is known that the guide is not collapsed. */
function SellLinks({ cards, ready }: { cards: { key: string; href: string; sell: string }[]; ready: boolean }) {
  const w = useWords();
  const { session } = useAuth();
  const idle = idleAccounts(useDaily<SpareSum>(ready && session?.authenticated ? "me/spare" : null, 0, 300_000).data, w);
  return (
    <p className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 px-1 text-sm text-slate-600">
      <span className="min-w-0 tabular-nums">{idle?.text ?? w("有闲置账号或机器？挂出来卖", "Have a spare account or machine? List it for sale.")}</span>
      {cards.map((card) => (
        <Link key={card.key} href={(card.key === "share" && idle?.href) || card.href + "?view=selling"}
          className={cn("inline-flex h-9 items-center rounded font-medium text-accent hover:underline", cardFocus)}>
          {card.sell}
        </Link>
      ))}
    </p>
  );
}

export function MarketGuide() {
  const { t } = useLocaleText();
  const w = useWords();
  const actor = useLoginContextKey();
  const { data: guide, settled } = useMarketGuide();
  const [collapsed, setCollapsed] = React.useState(false);
  const [hydrated, setHydrated] = React.useState(false);
  const [daily, setDaily] = React.useState<GuideDailyAmount>(30);
  const [days, setDays] = React.useState(22);
  const [picked, setPicked] = React.useState("");
  const hideRef = React.useRef<HTMLButtonElement | null>(null);
  const showRef = React.useRef<HTMLButtonElement | null>(null);
  const focusPending = React.useRef(false);

  useIsomorphicLayoutEffect(() => {
    setCollapsed(readCollapsed());
    setHydrated(true);
  }, []);
  React.useEffect(() => {
    if (!hydrated || !focusPending.current) return;
    focusPending.current = false;
    (collapsed ? showRef : hideRef).current?.focus();
  }, [collapsed, hydrated]);

  const toggle = (next: boolean) => {
    focusPending.current = true;
    setCollapsed(next);
    writeCollapsed(next);
  };

  const title = w("你要怎么用？", "How do you want to use AI?");
  const regionId = "market-guide-region";

  if (collapsed) {
    return (
      <section aria-labelledby="market-guide-title" className="flex min-h-11 min-w-0 items-center gap-3 rounded-xl border border-border bg-white py-1 pl-4 pr-1 shadow-sm">
        <h2 id="market-guide-title" className="min-w-0 flex-1 truncate text-xs font-semibold uppercase tracking-wide text-slate-500">
          {title}
        </h2>
        <Button
          ref={showRef}
          variant="ghost"
          size="sm"
          className="h-9 shrink-0 gap-1.5 px-2.5 text-xs text-slate-600 hover:text-slate-900"
          aria-expanded={false}
          aria-controls={regionId}
          onClick={() => toggle(false)}
        >
          {w("展开", "Show")}
          <ChevronDown aria-hidden className="h-3.5 w-3.5 text-slate-400" />
        </Button>
      </section>
    );
  }

  const cards = [
    {
      key: "token",
      href: "/token-market/",
      // Opens with the prices that apply to a program's calls.
      buy: "?use=calls",
      sell: w("按量卖 Token", "Sell tokens by usage"),
      usage: w("偶尔用，或给程序调用", "Occasional use, or calls from a program"),
      description: w("按用量付费，用多少付多少。", "Pay per use, only for what you use."),
      market: w("Token 市场", "Token Market"),
      stat: tokenStat(guide, w),
    },
    {
      key: "share",
      href: "/share-market/",
      sell: w("按天卖额度", "Sell daily quota"),
      usage: w("每天都用 AI 写代码", "You code with AI every day"),
      description: t("shareMarket.term.guide"),
      market: w("Share 市场", "Share Market"),
      stat: shareStat(guide, w),
    },
    {
      key: "client",
      href: "/client-market/",
      sell: w("出租 Client", "Rent out a Client"),
      usage: w("已有订阅，想要一台固定的机器", "Already subscribed and want a dedicated machine"),
      description: w("把自己的订阅放上去独占使用。", "Put your own subscription on it for exclusive use."),
      market: w("Client 市场", "Client Market"),
      stat: clientStat(guide, w),
    },
  ];

  const families = PRODUCT_ORDER.map((key) => guide?.families.find((family) => family.key === key)).filter(
    (family): family is MarketGuideFamily => !!family && availableGuideDailies(family).length > 0,
  );
  const compareOpen = !!guide?.token?.open && !!guide?.share?.open && families.length > 0;
  const selected = families.find((family) => family.key === picked) ?? families[0];
  const selectedDailies = selected ? availableGuideDailies(selected) : [];
  const activeDaily = (selectedDailies.includes(daily) ? daily : nearestGuideDaily(selectedDailies, daily)) ?? daily;
  const tierKey = String(activeDaily) as `${GuideDailyAmount}`;
  const shareCents = selected?.share[tierKey] ?? null;
  const shareSteady = selected?.steady?.[tierKey];
  const comparison = selected && shareCents != null ? compareMarkets({ dailyUsd: activeDaily, days, tokenPpm: selected.tokenPpm, shareCents }) : null;
  const productName = selected ? (PRODUCT_NAME[selected.key] ?? selected.key) : "";
  const compareTitle =
    families.length === 1 && selected ? w(`${productName}：哪个更划算`, `${productName}: which is cheaper`) : w("哪个更划算", "Which is cheaper");
  const priceClass = (side: "token" | "share") =>
    comparison && comparison.cheaper !== "tie" && comparison.cheaper === side ? "font-semibold text-slate-900" : "font-normal text-slate-600";
  const usual = [w("轻度", "Light"), w("日常", "Daily"), w("重度", "Heavy"), w("团队", "Team")];
  const savingsBadge = comparison ? (
    comparison.cheaper === "tie" ? (
      <span className="rounded bg-slate-100 px-1.5 text-[11px] font-semibold leading-5 text-slate-700">{w("价格相同", "Same price")}</span>
    ) : (
      <span className="rounded bg-emerald-50 px-1.5 text-[11px] font-semibold leading-5 text-emerald-800">
        {w(`更省 ${moneyCents(comparison.savingsCents)}`, `saves ${moneyCents(comparison.savingsCents)}`)}
      </span>
    )
  ) : null;

  return (
    <section aria-labelledby="market-guide-title" className="grid min-w-0 gap-3">
      <div className="flex min-w-0 items-center justify-between gap-2 px-1">
        <h2 id="market-guide-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">
          {title}
        </h2>
        <Button
          ref={hideRef}
          variant="ghost"
          size="sm"
          className="h-9 shrink-0 gap-1.5 px-2.5 text-xs text-slate-600 hover:text-slate-900"
          aria-expanded={true}
          aria-controls={regionId}
          onClick={() => toggle(true)}
        >
          {w("收起", "Hide")}
          <ChevronDown aria-hidden className="h-3.5 w-3.5 rotate-180 text-slate-400" />
        </Button>
      </div>
      <div id={regionId} className="grid min-w-0 gap-3">
        <div className="grid min-w-0 gap-3 md:grid-cols-3">
          {cards.map((card) => (
            <Link
              key={card.key}
              href={card.href + (card.buy ?? "")}
              className={cn(
                "group flex min-h-36 min-w-0 flex-col gap-1.5 rounded-xl border border-border bg-card p-4 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50",
                cardFocus,
              )}
            >
              <span className="text-sm font-semibold leading-5 text-slate-900">{card.usage}</span>
              <span className="text-xs leading-5 text-slate-600">{card.description}</span>
              <span className="mt-1 block min-h-10 text-xs font-medium leading-5 text-slate-700 sm:min-h-5">
                {card.stat}
              </span>
              <span className="mt-auto flex items-center justify-between gap-2 pt-1 text-xs font-semibold text-slate-500">
                {card.market}
                <ArrowRight aria-hidden className="size-3.5 shrink-0 text-slate-400 transition-transform group-hover:translate-x-0.5 group-hover:text-accent motion-reduce:transition-none" />
              </span>
            </Link>
          ))}
        </div>

        <SellLinks key={actor} cards={cards} ready={hydrated} />

        {compareOpen && selected && comparison ? (
          <section aria-label={compareTitle} className="grid min-w-0 gap-3 rounded-xl border border-border bg-white p-4 shadow-sm">
            <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2">
              <h3 className="shrink-0 whitespace-nowrap text-xs font-semibold tracking-wide text-slate-500">{compareTitle}</h3>
              {families.length > 1 ? (
                <div role="group" aria-label={w("选择产品", "Choose a product")} className="flex min-w-0 flex-wrap items-center gap-1">
                  {families.map((family) => (
                    <button
                      key={family.key}
                      type="button"
                      aria-pressed={selected.key === family.key}
                      className={cn(choice, selected.key === family.key ? chosen : other)}
                      onClick={() => setPicked(family.key)}
                    >
                      {PRODUCT_NAME[family.key] ?? family.key}
                    </button>
                  ))}
                </div>
              ) : null}
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <span className="text-xs text-slate-500">{w("每天用", "Usage a day")}</span>
                <div role="group" aria-label={w("每天用量", "Usage per day")} className="flex min-w-0 flex-wrap items-center gap-1">
                  {GUIDE_DAILY_AMOUNTS.map((amount, index) => {
                    const available = selectedDailies.includes(amount);
                    const unavailable = w("这个额度暂时没有", "Not available at this usage");
                    return (
                      <span key={amount} className="inline-flex shrink-0" title={available ? undefined : unavailable}>
                        <button
                          type="button"
                          aria-pressed={activeDaily === amount}
                          aria-label={available ? undefined : `$${amount} ${unavailable}`}
                          disabled={!available}
                          className={cn(
                            choice,
                            activeDaily === amount ? chosen : other,
                            "disabled:cursor-not-allowed disabled:bg-slate-50 disabled:text-slate-500 disabled:hover:bg-slate-50 disabled:hover:text-slate-500",
                          )}
                          onClick={() => setDaily(amount)}
                        >
                          ${amount}
                          {usual[index] ? <span className="font-normal">{usual[index]}</span> : null}
                        </button>
                      </span>
                    );
                  })}
                </div>
              </div>
              <div className="flex items-center gap-2">
                <span className="text-xs text-slate-500">{w("每月用", "Days used")}</span>
                <DaysStepper value={days} onChange={setDays} w={w} />
              </div>
            </div>

            <div aria-live="polite" className="grid min-w-0 gap-1.5">
              <p className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1 text-sm leading-6 text-slate-700">
                <Link
                  href="/token-market/"
                  className={cn(linkFocus, "hover:underline", priceClass("token"))}
                >
                  {w("Token 约 ", "Token est. ")}
                  {moneyCents(comparison.tokenCents)}
                  {w("/月", "/month")}
                </Link>
                {comparison.cheaper === "token" ? savingsBadge : null}
                <span aria-hidden className="text-slate-400">
                  ·
                </span>
                <Link
                  href={`/share-market/?view=shop&dailyUsd=${activeDaily}&family=${encodeURIComponent(selected.key)}`}
                  className={cn(linkFocus, "hover:underline", priceClass("share"))}
                >
                  Share {moneyCents(comparison.shareCents)}
                  {w("/30 天", "/30 days")}
                </Link>
                {shareSteady === false ? <Tag tone="warn">{w("常中断", "Often down")}</Tag> : null}
                {comparison.cheaper !== "token" ? savingsBadge : null}
              </p>
              <p className="text-sm leading-6 text-slate-700">
                {comparison.breakEvenDays == null
                  ? w("这个用量下，用满 30 天 Token 也不比 Share 贵。", "At this usage, Token costs no more than Share even over all 30 days.")
                  : w(`每月用满 ${comparison.breakEvenDays} 天起，Share 更便宜。`, `Share is cheaper from ${comparison.breakEvenDays} days of use each month.`)}
              </p>
              <p className="text-xs leading-5 text-slate-500">{w("用量按官方 API 价格折算；Token 按实际用量计费，这里是估算。", "Usage is converted at official API prices; Token bills actual usage, so this is an estimate.")}</p>
            </div>
          </section>
        ) : !settled ? (
          <div aria-hidden="true" className="grid min-h-56 gap-3 rounded-xl border border-border bg-white p-4 shadow-sm xl:min-h-40">
            <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2">
              <div className="h-4 w-24 rounded bg-slate-100" />
              <div className="h-9 w-40 rounded-lg bg-slate-100" />
              <div className="h-9 w-64 max-w-full rounded-lg bg-slate-100" />
              <div className="h-9 w-36 rounded-lg bg-slate-100" />
            </div>
            <div className="grid content-end gap-2">
              <div className="h-6 w-4/5 max-w-md rounded bg-slate-100" />
              <div className="h-6 w-3/5 max-w-sm rounded bg-slate-100" />
              <div className="h-5 w-2/5 max-w-xs rounded bg-slate-50" />
            </div>
          </div>
        ) : null}
      </div>
    </section>
  );
}
