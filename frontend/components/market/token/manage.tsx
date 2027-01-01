"use client";
/* Everything the Router owner does for this market. Regular settings pages only
 * keep what other markets share, such as the platform fee. */
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClaimRecord } from "../claims";
import { ChevronRight } from "lucide-react";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { useSearchParams } from "next/navigation";
import { openingSearch, replaceCurrentSearch } from "@/lib/url-search";
import { date, Empty, heading, modelName, money2, money4, muted, tab, useData, useWords, type Ledger } from "./common";
import { names } from "./order-text";
import { Details, OperationDialog, Orders, type Operation } from "./orders";
import { Routes } from "./routes-panel";
import { TokenMarketSettings, type SettingsDraft } from "./settings";

const SECTIONS = ["audit", "routes", "risk", "settings"] as const;
type Section = (typeof SECTIONS)[number];
const SECTION_KEY = "tokenswitch_token_market_manage_tab_v1";

/** A link to one section wins; otherwise the one this browser showed last. */
function firstSection(routed: string): Section {
  const linked = openingSearch("/token-market/", routed, window.location).get("tab");
  if (linked === "admission") return "settings";
  let last: string | null = null;
  try {
    last = window.localStorage.getItem(SECTION_KEY);
  } catch {
    // Storage can be blocked; the page then opens on its first section.
  }
  return SECTIONS.find((s) => s === linked) ?? SECTIONS.find((s) => s === last) ?? "audit";
}

export function Manage({
  draft,
  setDraft,
  version,
  refresh,
}: {
  draft?: SettingsDraft;
  setDraft: (draft?: SettingsDraft) => void;
  version: number;
  refresh: () => void;
}) {
  const w = useWords();
  const routed = useSearchParams();
  const [receipt, setReceipt] = React.useState(() => {
    const id = openingSearch("/token-market/", routed.toString(), window.location).get("order") ?? "";
    return /^tm_[0-9a-f]{32}$/.test(id) ? id : "";
  });
  const [section, setSection] = React.useState<Section>(() => firstSection(routed.toString()));
  const [suggest, setSuggest] = React.useState(() =>
    openingSearch("/token-market/", routed.toString(), window.location).get("suggest") === "1",
  );
  React.useEffect(() => {
    if (!suggest || section !== "settings") return;
    replaceCurrentSearch((query) => query.delete("suggest"));
    setSuggest(false);
  }, [section, suggest]);
  const [pages, setPages] = React.useState<string[]>([]);
  const [category, setCategory] = React.useState(() => window.location.hash === "#tm-claims" ? "claim" : "all");
  const risk = useData<Ledger>(
    "admin/orders?review=true&reviewKind=" +
      category +
      (section === "risk" ? (pages.at(-1) ?? "") : "&summaryOnly=true"),
    version,
    30000,
  );
  const waiting = risk.data?.review?.count ?? 0;
  const labels = {
    audit: w("审计", "Audit"),
    routes: w("链路", "Routes"),
    risk: w("风控", "Risk"),
    settings: w("设置", "Settings"),
  };
  const list = React.useRef<HTMLDivElement>(null);
  const choose = (next: Section) => {
    setSection(next);
    try {
      window.localStorage.setItem(SECTION_KEY, next);
    } catch {
      // The choice still holds until the page is left.
    }
    replaceCurrentSearch((query) => query.set("tab", next));
  };
  return (
    <div className="grid min-w-0 gap-4">
      <div
        ref={list}
        role="tablist"
        aria-label={w("市场管理", "Market management")}
        className="flex min-w-0 items-center gap-1 overflow-x-auto"
        onKeyDown={(e) => {
          const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
          if (!step) return;
          e.preventDefault();
          const at = (SECTIONS.indexOf(section) + step + SECTIONS.length) % SECTIONS.length;
          choose(SECTIONS[at]);
          (list.current?.children[at] as HTMLElement | undefined)?.focus();
        }}
      >
        {SECTIONS.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={id === section}
            tabIndex={id === section ? 0 : -1}
            className={tab(id === section)}
            onClick={() => choose(id)}
          >
            {labels[id]}
            {id === "risk" && waiting ? (
              <span className="font-semibold tabular-nums text-amber-700">{waiting}</span>
            ) : null}
          </button>
        ))}
      </div>
      {section === "audit" ? (
        <Orders mode="audit" keyId="" receipt={receipt} dismissReceipt={() => {
          setReceipt("");
          replaceCurrentSearch(query => query.delete("order"));
        }} version={version} refresh={refresh} />
      ) : section === "routes" ? (
        <Routes version={version} />
      ) : section === "risk" ? (
        <RiskControl
          category={category}
          changeCategory={(v) => {
            setPages([]);
            setCategory(v);
          }}
          previous={pages.length ? () => setPages((p) => p.slice(0, -1)) : undefined}
          next={() => {
            const last = risk.data?.items.at(-1);
            if (last)
              setPages((p) => [
                ...p,
                "&cursorMs=" + (last.unlockMs ?? last.startedMs) + "&cursorId=" + encodeURIComponent(last.id),
              ]);
          }}
          data={risk.data}
          error={risk.error}
          busy={risk.loading}
          refresh={refresh}
        />
      ) : (
        <TokenMarketSettings initialSuggest={suggest} draft={draft} setDraft={setDraft} onChanged={refresh} />
      )}
    </div>
  );
}

function RiskControl({
  category,
  changeCategory,
  previous,
  next,
  data,
  error,
  busy,
  refresh,
}: {
  category: string;
  changeCategory: (v: string) => void;
  previous?: () => void;
  next: () => void;
  data?: Ledger;
  error?: string;
  busy: boolean;
  refresh: () => void;
}) {
  const w = useWords(),
    labels = names(w);
  const { t } = useLocaleText();
  const [selected, select] = React.useState("");
  const [op, act] = React.useState<Operation>();
  // Filled in after the page rendered; the list itself reloads every 30 seconds.
  const [openedAt] = React.useState(() => Date.now());
  const claims = data?.items ?? [];
  const order = claims.find((o) => o.id === selected);
  const alerts = data?.alerts ?? [];
  const blocks = data?.blocks ?? [];
  const circuits = data?.circuits ?? [];
  const kinds: Record<string, string> = {
    seller: w("卖家", "Seller"),
    buyer: w("买家", "Buyer"),
    share: w("供给", "Share"),
  };
  const lane = "divide-y divide-slate-200 overflow-hidden rounded-xl border bg-white text-sm ";
  return (
    <div className="grid min-w-0 gap-5">
      {error ? <Alert status="danger">{error}</Alert> : null}
      <section aria-labelledby="tm-claims" className="grid min-w-0 gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3 id="tm-claims" className={claims.length ? heading.replace("text-slate-500", "text-amber-700") : heading}>
            {w("待复核订单", "Orders for review")}
            {data?.review?.count ? (
              <span className="ml-1.5 tabular-nums text-amber-600">{data.review.count}</span>
            ) : null}
          </h3>
          <span className={"ml-auto tabular-nums " + muted}>
            {data?.review?.overdue ? (
              <strong className="mr-2 font-semibold text-rose-700">
                {w("复核逾期", "Overdue")} {data.review.overdue}
              </strong>
            ) : null}
            {data?.review ? w("待付总额 ", "Pending ") + money2(data.review.units) : null}
          </span>
          <MarketRefreshButton busy={busy} onRefresh={refresh} />
        </div>
        <div
          role="group"
          aria-label={w("复核分类", "Review category")}
          className="flex min-w-0 items-center gap-1 overflow-x-auto"
        >
          {(
            [
              ["all", w("全部待复核", "All pending"), data?.review?.count],
              ["claim", w("待裁决", "Open disputes"), data?.openClaims],
              ["waiting", t("market.claim.waiting"), undefined],
              ["frozen", w("有效冻结", "Active holds"), data?.review?.restricted],
              ["blocked", w("处理受阻", "Blocked"), data?.review?.blocked],
              ["evidence", w("证据冲突", "Evidence conflicts"), data?.review?.evidence],
              ["finance", w("财务差异", "Ledger mismatches"), data?.review?.finance],
              ["resolved", w("已处理", "Resolved"), undefined],
            ] as const
          ).map(([value, label, count]) => (
            <button
              key={value}
              className={tab(value === category)}
              aria-pressed={value === category}
              onClick={() => {
                select("");
                changeCategory(value);
              }}
            >
              {label}
              {count ? (
                <span className={"tabular-nums " + (value === category ? "text-sky-600" : "text-slate-400")}>
                  {count}
                </span>
              ) : null}
            </button>
          ))}
        </div>
        {claims.length ? (
          <ul className={lane + (category === "resolved" ? "border-slate-300" : "border-amber-300")}>
            {claims.map((o) => (
              <li key={o.id}>
                <button
                  className="flex w-full items-center gap-3 px-4 py-3 text-left hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                  onClick={() => select(o.id)}
                >
                  <span className="grid min-w-0 flex-1 gap-0.5">
                    <span className="line-clamp-2 break-words font-medium">
                      {[
                        category === "resolved" &&
                          (o.exception?.disposition || labels[o.payout ?? ""] || w("已处理", "Resolved")),
                        o.blocked && (labels[o.blocked] ?? o.blocked),
                        o.exception && !o.exception.closedMs && (labels[o.exception.reason] ?? o.exception.reason),
                        ...(o.restrictions ?? []).filter(h => h.kind !== "claim").map(h => h.reason),
                      ]
                        .filter(Boolean)
                        .join(" · ") || (!o.claim && w("财务复核", "Financial review"))}
                    </span>
                    {o.claim && <ClaimRecord claim={o.claim} />}
                    <span className={muted + " [overflow-wrap:anywhere]"}>
                      {modelName(o.model)} · {date(o.claim?.createdMs ?? o.startedMs)}{" "}
                      {o.nextReviewMs ? (
                        <>
                          · {w("复核期限", "Review by")} {date(o.nextReviewMs)}
                        </>
                      ) : o.unlockMs && !o.paidOutMs ? (
                        <>
                          · {w("预计到账", "Pays out")} {date(o.unlockMs)}
                        </>
                      ) : null}
                    </span>
                  </span>
                  <span className="shrink-0 font-medium tabular-nums">{money4(o.paidUnits)}</span>
                  <ChevronRight className="size-4 shrink-0 text-slate-500" />
                </button>
              </li>
            ))}
          </ul>
        ) : data ? (
          <Empty>
            {category === "resolved"
              ? w("没有已处理的订单", "No resolved orders")
              : w("没有待复核订单", "No orders awaiting review")}
          </Empty>
        ) : null}
        {data?.hasMore || previous ? (
          <div className="flex justify-end gap-2">
            <Button variant="outline" size="sm" className="h-9" isDisabled={busy || !previous} onPress={previous}>
              {w("上一页", "Previous")}
            </Button>
            <Button variant="outline" size="sm" className="h-9" isDisabled={busy || !data?.hasMore} onPress={next}>
              {w("下一页", "Next")}
            </Button>
          </div>
        ) : null}
      </section>
      {alerts.length ? (
        <section aria-labelledby="tm-alerts" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
          <h3 id="tm-alerts" className={heading.replace("text-slate-500", "text-rose-700")}>
            {w("账务异常", "Ledger mismatches")}
            <span className="ml-1.5 tabular-nums">{alerts.length}</span>
          </h3>
          <ul className={lane + "border-rose-300"}>
            {alerts.map((a) => (
              <li key={a.code + a.subject} className="grid gap-0.5 break-all px-4 py-3">
                <span className="font-medium">{a.subject}</span>
                <span className={muted}>{a.code}</span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {data ? (
        <section aria-labelledby="tm-blocks" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
          <h3 id="tm-blocks" className={heading}>
            {w("已暂停", "Blocked")}
            {blocks.length ? <span className="ml-1.5 tabular-nums text-slate-400">{blocks.length}</span> : null}
          </h3>
          {blocks.length ? (
            <ul className={lane + "border-slate-200"}>
              {blocks.map((b) => {
                const [code, orderId] = b.reason.split(":");
                return (
                  <li key={b.kind + b.subject} className="flex items-center gap-3 px-4 py-3">
                    <StatusChip tone="warn">{kinds[b.kind] ?? b.kind}</StatusChip>
                    <span className="grid min-w-0 flex-1 gap-0.5">
                      <span className="truncate font-medium" title={b.subject}>
                        {data.names?.[b.subject] ?? b.subject}
                      </span>
                      <span className={"break-all " + muted}>
                        {code === "usage_out_of_range" ? labels[code] + " · " + orderId : b.reason}
                      </span>
                    </span>
                    <Button
                      size="sm"
                      className="h-9 shrink-0"
                      variant="outline"
                      onPress={() =>
                        act({
                          action: "unblock",
                          subject: b.subject,
                          kind: b.kind,
                          label: w("恢复", "Resume ") + (kinds[b.kind] ?? b.kind),
                          about: data.names?.[b.subject] ?? b.subject,
                          hint: w("恢复后可以接收新请求。", "New requests are allowed again."),
                        })
                      }
                    >
                      {w("恢复", "Resume")}
                    </Button>
                  </li>
                );
              })}
            </ul>
          ) : (
            <Empty>
              {w("没有暂停的买家、卖家或供给", "No blocked buyers, sellers or Shares")}
              <span className="mt-1 block text-xs text-slate-400">
                {w("在审计的订单详情里可以暂停", "Block one from an order in the audit")}
              </span>
            </Empty>
          )}
        </section>
      ) : null}
      {circuits.length ? (
        <section aria-labelledby="tm-circuits" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
          <h3 id="tm-circuits" className={heading}>
            {w("自动冷却", "Cooldowns")}
            <span className="ml-1.5 tabular-nums text-slate-400">{circuits.length}</span>
          </h3>
          <ul className={lane + "border-slate-200"}>
            {circuits.map((c) => {
              const { name, pool } = scopeText(c.scope);
              const denied = c.until > 8640000000000000;
              const waits = c.until > openedAt;
              return (
                <li key={c.scope} className="flex items-center gap-3 px-4 py-3">
                  <span className="grid min-w-0 flex-1 gap-0.5">
                    <span className="truncate font-medium">{name ?? w("整个账号", "Whole account")}</span>
                    <span className={"break-all " + muted}>
                      {labels[c.reason] ?? c.reason} · {w("连续失败", "failed")} {c.failures} {w("次", "times")}
                      {waits && !denied ? " · " + w("至", "until") + " " + date(c.until) : ""}
                    </span>
                    <span className={"truncate " + muted} title={c.scope}>
                      {pool}
                    </span>
                  </span>
                  <StatusChip tone={denied ? "danger" : waits ? "warn" : "idle"}>
                    {denied
                      ? w("无模型权限", "No access")
                      : waits
                        ? w("冷却中", "Cooling down")
                        : w("等待复测", "Awaiting retry")}
                  </StatusChip>
                  {c.reason === "model_denied" ? (
                    <Button
                      size="sm"
                      className="h-9 shrink-0"
                      variant="outline"
                      onPress={() =>
                        act({
                          action: "restore_model",
                          subject: c.scope,
                          label: w("允许一次恢复尝试", "Enable recovery probe"),
                        })
                      }
                    >
                      {w("恢复探测", "Probe")}
                    </Button>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </section>
      ) : null}
      {op ? (
        <OperationDialog
          op={op}
          close={() => act(undefined)}
          stale={refresh}
          done={() => {
            act(undefined);
            select("");
            refresh();
          }}
        />
      ) : order ? (
        <Details o={order} seller={false} admin names={data?.names} prompt={act} close={() => select("")} />
      ) : null}
    </div>
  );
}

/** Scopes are `account/{pool}` or `model/{pool length}/{pool}/{model}/responses`. */
function scopeText(scope: string): { name?: string; pool: string } {
  const [, size, rest] = /^model\/(\d+)\/(.*)$/.exec(scope) ?? [];
  if (!rest) return { pool: scope.replace(/^account\//, "") };
  return {
    pool: rest.slice(0, Number(size)),
    name: modelName(rest.slice(Number(size) + 1).replace(/\/responses$/, "")),
  };
}
