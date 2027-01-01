"use client";

import * as React from "react";
import Link from "next/link";
import { Button, Drawer } from "@heroui/react";
import { ChevronRight, CircleDot, Search } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { PublicItemList } from "@/components/market/public-item-list";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import {
  cards,
  Empty,
  heading,
  LowBalance,
  modelName,
  muted,
  Provider,
  providerName,
  rate,
  suppliersOf,
  tab,
  useStatusNames,
  useWords,
  type Api,
  type Catalog,
  type Model,
  type Spend,
} from "./common";
import { apiIds, apiNames, offersByApi } from "./endpoints";
import { openingOffer, trialOffer } from "./first-call";
import { CopyId, Discount, estimates, HourBars, ModelDrawer, StatusDot, Supplier } from "./model-drawer";
import { drawerDialogClassName } from "@/components/dashboard/share-dashboard-utils";
import { cn } from "@/lib/utils";
import { AlertButton } from "@/components/market/alerts/alert-button";
import { MyAlerts } from "@/components/market/alerts/my-alerts";
import { useMarketAlerts } from "@/components/market/alerts/use-market-alerts";
import { modelGroups, offerStatus, readyPercent, type ModelGroup, type ModelSort } from "./model-groups";
import { actualCost } from "./pricing";
import { BurnNote } from "../usage-comparison";
import { firstToken, outputRate } from "./speed";
import { Recovery } from "./trial";
import { idOf, usageHint, usageName, type Use, type UsageView } from "./usage-view";

export function Models({
  data,
  addModels,
  selection,
  busy,
  refresh,
  low,
  spend,
  warnLow,
  user,
  usage,
  chooseUse,
  openKeys,
}: {
  data?: Catalog;
  addModels?: () => void;
  selection: { id: string; select: (id: string) => void };
  busy: boolean;
  refresh: () => void;
  low: boolean;
  spend?: Spend;
  /** Say so above the list. */
  warnLow: boolean;
  /** Undefined for a visitor. */
  user?: string;
  /** Every estimate on the page stands for this usage. */
  usage: UsageView;
  chooseUse: (use: Use) => void;
  openKeys: (offer: Model) => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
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
      if (nonce) keepReceipt("");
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
  const [sort, setSort] = React.useState<ModelSort>("default");
  const [filter, setFilter] = React.useState("");
  const [supplier, setSupplier] = React.useState("");
  const [readyOnly, setReadyOnly] = React.useState(false);
  const [lastReceipt, keepReceipt] = React.useState("");
  const previous = intent || lastReceipt;
  const finishRecovery = React.useCallback(() => {
    keepReceipt(intent);
    remember("", intent);
  }, [intent, remember]);
  const paid = React.useCallback(() => {
    if (user) notifyMarketBalanceChanged(user);
    refresh();
  }, [user, refresh]);
  const alerts = useMarketAlerts("token", { onAvailable: refresh });
  const chosenSuppliers = React.useRef(new Map<string, string>());
  const pendingDefault = React.useRef("");
  // Resolve a model-only link or a card opened before /me/spend arrived once.
  // An explicit offer link and a manual choice are already final.
  React.useEffect(() => {
    const id = selection.id;
    if (!id || (!id.startsWith("_/") && id !== pendingDefault.current)) return;
    if (!data?.models.length || (user && spend?.trial === undefined)) return;
    const model = id.slice(id.indexOf("/") + 1);
    const offers = offersByApi(data.models.filter((m) => m.model === model), "");
    if (!offers.length) return;
    const lead = offers.find((m) => idOf(m) === id) ?? offers[0];
    const chosen = offers.find((m) => m.supplier === chosenSuppliers.current.get(model));
    const next = openingOffer(lead, trialOffer(offers, user, spend), chosen);
    pendingDefault.current = "";
    if (idOf(next) !== id) selection.select(idOf(next));
  }, [data, selection, user, spend]);
  const recovery = previous ? (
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
  const apis = apiIds.filter((id) => data.models.some((m) => (m.api ?? "responses") === id));
  const selectedApi = protocol && apis.includes(protocol) ? protocol : "";
  const visible = offersByApi(data.models, selectedApi);
  const suppliers = suppliersOf(visible).sort((a, b) => providerName(a, w).localeCompare(providerName(b, w)));
  // A choice that a refresh removed counts as "all".
  const from = suppliers.includes(supplier) ? supplier : "";
  const terms = filter.toLowerCase().split(/\s+/).filter(Boolean);
  const rows = visible.filter((m) => {
    if (from && m.supplier !== from) return false;
    if (readyOnly && offerStatus(m, data.open) !== "ready") return false;
    const text = [m.model, modelName(m.model), providerName(m.supplier, w), m.supplier].join(" ").toLowerCase();
    return terms.every((term) => text.includes(term));
  });
  const groups = modelGroups(rows, data.open, sort, usage);
  const ready = groups.filter((g) => g.status === "ready");
  const rest = groups.filter((g) => g.status !== "ready");
  const split = ready.length > 0 && rest.length > 0;
  // The drawer and the card's last line cover every supplier, whatever the list is filtered by.
  const everything = modelGroups(offersByApi(data.models, ""), data.open);
  const [, wanted] = /^[^/]+\/(.+)$/.exec(selection.id) ?? [];
  const selected = everything.find((g) => g.model === wanted);
  const filtered = !!(filter || from || selectedApi || readyOnly);
  const grid = (items: ModelGroup[], remind = false) => (
    <div className={cards}>
      {items.map((group) => {
        const all = everything.find((g) => g.model === group.model)?.offers ?? group.offers;
        const trial = trialOffer(all, user, spend);
        return (
          <ModelCard
            key={group.model}
            group={group}
            usage={usage}
            searchable={group.offers.some((m) => selectedApi ? m.searchPicos : (m.endpoints ?? [m]).some((v) => v.searchPicos))}
            trial={!!trial}
            others={all.filter((m) => m.supplier !== group.offers[0].supplier)}
            choose={(m) => {
              const supplier = chosenSuppliers.current.get(m.model);
              const chosen = all.find((v) => v.supplier === supplier);
              const id = idOf(openingOffer(m, trial, chosen));
              pendingDefault.current = user && spend?.trial === undefined ? id : "";
              selection.select(id);
            }}
            remind={remind ? { model: group.model, alerts } : undefined}
          />
        );
      })}
    </div>
  );
  return (
    <>
      {!user && <PublicItemList names={groups.map((g) => g.model)} />}
      {selected ? null : recovery}
      {warnLow ? <LowBalance spend={spend} /> : null}
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className={heading + " mr-auto"}>
          {w("模型", "Models")}
          {groups.length ? <span className="ml-1.5 tabular-nums text-slate-400">{groups.length}</span> : null}
        </h3>
        {suppliers.length > 1 ? (
          <div
            role="group"
            aria-label={w("供应商", "Suppliers")}
            className="order-2 flex min-w-0 basis-full items-center gap-1 overflow-x-auto lg:order-none lg:flex-1 lg:basis-0"
          >
            {["", ...suppliers].map((id) => (
              <button key={id} className={tab(id === from)} aria-pressed={id === from} onClick={() => setSupplier(id)}>
                {id ? <Provider id={id} /> : w("全部", "All")}
              </button>
            ))}
          </div>
        ) : null}
        <label className="flex h-9 min-w-0 items-center gap-1.5 rounded-lg border border-input bg-white px-2.5 focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring max-sm:order-1 max-sm:basis-full sm:w-44">
          <Search aria-hidden className="size-4 shrink-0 text-slate-500" />
          <input
            className="min-w-0 flex-1 bg-transparent text-xs outline-none"
            aria-label={w("搜索模型", "Search models")}
            placeholder={w("模型或供应商", "Model or supplier")}
            type="search"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
        {apis.length > 1 ? (
          <CompactSelect
            ariaLabel="API"
            value={selectedApi}
            onChange={(api) => setProtocol(api as Api | "")}
            options={[
              { value: "", label: w("全部 API", "All APIs") },
              ...apis.map((a) => ({ value: a, label: apiNames[a] })),
            ]}
          />
        ) : null}
        <CompactSelect
          value={sort}
          onChange={(value) => setSort(value as ModelSort)}
          ariaLabel={t("market.token.sort")}
          className="shrink-0"
          triggerClassName="min-w-[9.5rem] pr-2"
          options={[
            { value: "default", label: t("market.token.sort.default") },
            { value: "price", label: t("market.token.sort.price") },
            { value: "first", label: t("market.token.sort.first") },
          ]}
        />
        <button
          type="button"
          className={tab(readyOnly)}
          aria-pressed={readyOnly}
          onClick={() => setReadyOnly(!readyOnly)}
        >
          <CircleDot aria-hidden className="size-3.5" />
          {w("只看可用", "Available only")}
        </button>
        <MyAlerts market="token" alerts={alerts} />
        <MarketRefreshButton busy={busy} onRefresh={refresh} />
        {data.models.length ? (
          <div className="order-3 flex min-w-0 basis-full flex-wrap items-center gap-x-3 gap-y-1">
            <div className="flex min-w-0 max-w-full items-center gap-2">
              <span id="tm-usage" className="shrink-0 text-xs text-slate-600">
                {w("估价按", "Estimate for")}
              </span>
              <div role="group" aria-labelledby="tm-usage" className="flex min-w-0 items-center gap-1 overflow-x-auto">
                {(["coding", "calls", ...(usage.mine ? ["mine"] : [])] as Use[]).map((use) => (
                  <button
                    key={use}
                    type="button"
                    className={tab(use === usage.use)}
                    aria-pressed={use === usage.use}
                    title={usageHint({ ...usage, use }, w)}
                    onClick={() => chooseUse(use)}
                  >
                    {usageName(use, w)}
                  </button>
                ))}
              </div>
            </div>
            <p className={muted}>{usageHint(usage, w)}</p>
          </div>
        ) : null}
      </div>
      {!groups.length ? (
        <Empty>
          {filtered && data.models.length ? (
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
                  setProtocol("");
                  setSupplier("");
                  setReadyOnly(false);
                }}
              >
                {w("清空筛选", "Clear filters")}
              </Button>
            </div>
          ) : addModels ? (
            <div className="grid justify-items-center gap-2">
              <span role="status">{w("还没有上架模型", "No models listed yet")}</span>
              <Button size="sm" variant="primary" className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onPress={addModels}>
                {w("从在线 Share 添加", "Add from online Shares")}
              </Button>
            </div>
          ) : (
            <div className="grid justify-items-center gap-3">
              <span role="status">{w("站长还没有上架模型", "The site owner hasn’t listed any models yet.")}</span>
              <Link href="/share-market/" className="rounded text-sky-800 underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                {w("去 Share 市场", "Visit the Share Market")}
              </Link>
              <AlertButton market="token" criteria={{}} alerts={alerts} />
            </div>
          )}
        </Empty>
      ) : split ? (
        <>
          {grid(ready)}
          <section aria-labelledby="tm-resting" className="grid gap-2 border-t border-slate-200 pt-5">
            <h3 id="tm-resting" className={heading}>
              {w("暂不可用", "Not available now")}
              <span className="ml-1.5 tabular-nums text-slate-400">{rest.length}</span>
            </h3>
            {grid(rest, true)}
          </section>
        </>
      ) : (
        grid(groups)
      )}
      {!selected && wanted && data ? (
        <Drawer.Backdrop isOpen onOpenChange={(open) => !open && selection.select("")}>
          <Drawer.Content placement="right">
            <Drawer.Dialog className={cn(drawerDialogClassName, "!w-full !max-w-none gap-0 !p-0 sm:!w-[min(680px,calc(100vw-4rem))] sm:rounded-l-2xl")}>
              <Drawer.CloseTrigger />
              <Drawer.Header className="gap-0 px-4 pb-3 pt-4 sm:px-6 sm:pt-5">
                <Drawer.Heading className="min-w-0 pr-12 text-xl font-semibold leading-7 tracking-tight [overflow-wrap:anywhere]">
                  {modelName(wanted)}
                </Drawer.Heading>
                <div className="flex min-w-0 flex-wrap items-center gap-x-2 pr-12 pt-1">
                  <CopyId id={wanted} />
                </div>
              </Drawer.Header>
              <Drawer.Body className="!m-0 grid min-w-0 content-start gap-4 px-4 pb-6 pt-1 text-sm sm:px-6">
                <p className="text-slate-600">{w("Token 市场已不再提供这个模型。", "The Token Market no longer offers this model.")}</p>
                <div>
                  <Button size="sm" variant="outline" className="h-9" onPress={() => selection.select("")}>
                    {w("看全部模型", "See all models")}
                  </Button>
                </div>
              </Drawer.Body>
            </Drawer.Dialog>
          </Drawer.Content>
        </Drawer.Backdrop>
      ) : null}
      {selected ? (
        <ModelDrawer
          alertSlot={
            selected.status === "ready" ? undefined : (
              <AlertButton market="token" criteria={{ model: selected.model }} alerts={alerts} className="relative z-10 inline-flex flex-wrap items-center gap-2" />
            )
          }
          group={selected}
          usage={usage}
          chooseUse={chooseUse}
          supplier={selection.id.split("/")[0]}
          initialApi={selectedApi || undefined}
          choose={(m) => {
            pendingDefault.current = "";
            chosenSuppliers.current.set(m.model, m.supplier);
            selection.select(idOf(m));
          }}
          catalog={data}
          low={low}
          spend={spend}
          user={user}
          intent={intent}
          remember={remember}
          recovery={recovery}
          onSettled={paid}
          close={() => selection.select("")}
          openKeys={(m) => {
            if (!user) {
              window.dispatchEvent(new CustomEvent("router-open-login"));
              return;
            }
            selection.select("");
            openKeys(m);
          }}
        />
      ) : null}
    </>
  );
}

const badge = "shrink-0 whitespace-nowrap rounded-md bg-emerald-50 px-1.5 py-0.5 text-xs font-medium text-emerald-800";

/** The offer a request would use. The drawer compares the rest. */
function ModelCard({ group, usage, searchable, trial, others, choose, remind }: {
  group: ModelGroup;
  usage: UsageView;
  searchable: boolean;
  trial: boolean;
  others: Model[];
  choose: (offer: Model) => void;
  remind?: { model: string; alerts: ReturnType<typeof useMarketAlerts> };
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const names = useStatusNames();
  const [lead] = group.offers;
  const total = estimates(lead, usage);
  const base = lead.price?.rates["standard/base"];
  const from = others.filter(m => m.price).reduce<Model | undefined>((best, m) => !best || actualCost(m) < actualCost(best) ? m : best, undefined);
  return (
    <article className="@container relative isolate flex min-w-0 flex-col gap-3 rounded-xl border border-slate-200 bg-white p-3.5 shadow-sm transition-[border-color,box-shadow] duration-200 hover:border-slate-300 hover:shadow-md">
      <header className="min-w-0">
        <div className="flex min-w-0 items-start justify-between gap-2">
          <h4 className="min-w-0 text-base font-semibold leading-6 tracking-tight text-slate-900">
            {/* The whole card is one button. Only the copy button sits above it. */}
            <button
              className="max-w-full cursor-pointer text-left outline-none [overflow-wrap:anywhere] after:absolute after:inset-0 after:rounded-xl focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
              aria-haspopup="dialog"
              onClick={() => choose(lead)}
            >
              {modelName(group.model)}
            </button>
          </h4>
          <span className="inline-flex h-6 shrink-0 items-center gap-1.5 text-xs text-slate-600">
            {remind ? (
              <span className="relative z-10 inline-flex items-center">
                <AlertButton market="token" criteria={{ model: remind.model }} alerts={remind.alerts} compact className="inline-flex items-center" />
              </span>
            ) : null}
            <StatusDot status={group.status} />
            {names[group.status]}
          </span>
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <CopyId id={group.model} />
          {searchable && <span className={badge}>{w("可联网搜索", "Web search")}</span>}
          {trial && <span className={badge}>{w("可试用", "Free trial")}</span>}
        </div>
      </header>
      {base ? (
        <div className="grid gap-1">
          <div className="flex flex-wrap items-baseline gap-x-1.5">
            <span className="text-2xl font-semibold leading-7 tracking-tight tabular-nums text-slate-900">
              {total?.now ?? "—"}
            </span>
            {total?.list ? (
              <s className="text-xs tabular-nums text-slate-500">
                <span className="sr-only">{w("官方价 ", "List price ")}</span>
                {total.list}
              </s>
            ) : null}
            {/* Beside the price this breaks in two lines, together as high as the price. */}
            <span className="grow basis-[4.75rem] self-center text-right text-xs leading-[14px] text-slate-600">
              <span className="inline-block whitespace-nowrap">{w("每 1 亿 Token", "est. per 100M")}</span>
              <span className="sr-only"> · </span>{" "}
              <span className="inline-block whitespace-nowrap font-medium">{usageName(usage.use, w)}</span>
            </span>
          </div>
          <p className={"flex flex-wrap gap-x-3 tabular-nums " + muted}>
            <span>
              {w("输入", "In")} {rate(base.input, lead.coefficientPpm)}
            </span>
            <span>
              {w("输出", "Out")} {rate(base.output, lead.coefficientPpm)}
            </span>
            <span className="text-slate-500">{w("每 100 万", "per 1M")}</span>
          </p>
        </div>
      ) : (
        <p className={muted}>{w("标准价格暂缺", "Tariff unavailable")}</p>
      )}
      <div className="mt-auto grid gap-1.5 border-t border-slate-200 pt-3">
        <p className="flex min-w-0 items-center gap-2 text-[13px] leading-5">
          <span className="flex min-w-0 flex-1 items-center font-medium text-slate-900">
            <Supplier id={lead.supplier} />
          </span>
          {lead.price ? <Discount ppm={lead.coefficientPpm} burn={lead.burnMilli} /> : null}
        </p>
        <BurnNote item={lead} token />
        {lead.speed && (
          <p className={muted + " pl-6 tabular-nums"}>
            {firstToken(t, lead.speed.firstMsP50)}
            {lead.speed.tokensPerSecP50 != null && " · " + outputRate(t, lead.speed.tokensPerSecP50)}
          </p>
        )}
        <div className="flex min-w-0 items-center gap-2 pl-6">
          <HourBars m={lead} className="h-2 flex-1" />
          <span className="w-11 shrink-0 text-right text-[11px] leading-4 tabular-nums text-slate-600">
            {readyPercent(lead)}
          </span>
        </div>
        <p className="mt-1 flex h-5 min-w-0 items-center gap-1.5 text-xs text-slate-600">
          {others.length ? (
            <>
              <span className="truncate">
                {w(`另有 ${others.length} 家`, `${others.length} more`)}
                {from && w("，输出 ", ", output from ") + rate(from.price?.rates["standard/base"]?.output, from.coefficientPpm) + w(" 起", "")}
              </span>
              <span aria-hidden className="ml-auto flex shrink-0 items-center gap-1.5">
                {others.slice(0, 4).map((m) => (
                  <Provider key={m.supplier} id={m.supplier} logoOnly />
                ))}
                <ChevronRight className="size-3.5 text-slate-500" />
              </span>
            </>
          ) : (
            w("仅此一家供应商", "Only supplier")
          )}
        </p>
      </div>
    </article>
  );
}
