"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ChevronRight, CircleDot, Search } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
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
  useWords,
  type Api,
  type Catalog,
  type Model,
} from "./common";
import { apiIds, apiNames, offersByApi } from "./endpoints";
import {
  CopyId,
  Discount,
  estimates,
  HourBars,
  ModelDrawer,
  StatusDot,
  Supplier,
  useStatusNames,
} from "./model-drawer";
import { modelGroups, offerStatus, readyPercent, type ModelGroup } from "./model-groups";
import { Recovery } from "./trial";

const idOf = (m: Model) => m.supplier + "/" + m.model;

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
  const groups = modelGroups(rows, data.open);
  const ready = groups.filter((g) => g.status === "ready");
  const rest = groups.filter((g) => g.status !== "ready");
  const split = ready.length > 0 && rest.length > 0;
  // The drawer compares every supplier, whatever the list is filtered by.
  const [, wanted] = /^[^/]+\/(.+)$/.exec(selection.id) ?? [];
  const selected = modelGroups(offersByApi(data.models, ""), data.open).find((g) => g.model === wanted);
  const filtered = !!(filter || from || selectedApi || readyOnly);
  const grid = (items: ModelGroup[]) => (
    <div className={cards}>
      {items.map((group) => (
        <ModelCard key={group.model} group={group} open={data.open} choose={(m) => selection.select(idOf(m))} />
      ))}
    </div>
  );
  return (
    <>
      {!user && <PublicItemList names={groups.map((g) => g.model)} />}
      {selected ? null : recovery}
      {low ? <LowBalance /> : null}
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
      {!groups.length ? (
        <Empty>
          {filtered ? (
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
          ) : (
            w("暂未开放模型", "No models published yet")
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
            {grid(rest)}
          </section>
        </>
      ) : (
        grid(groups)
      )}
      {selected ? (
        <ModelDrawer
          key={selected.model}
          group={selected}
          supplier={selection.id.split("/")[0]}
          initialApi={selectedApi || undefined}
          choose={(m) => selection.select(idOf(m))}
          catalog={data}
          low={low}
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

/** Suppliers shown on a card. The drawer lists them all. */
const SHOWN = 3;

function ModelCard({ group, open, choose }: { group: ModelGroup; open: boolean; choose: (offer: Model) => void }) {
  const w = useWords();
  const names = useStatusNames();
  const [lead] = group.offers;
  const total = estimates(lead);
  const base = lead.price?.rates["standard/base"];
  const more = group.offers.length - SHOWN;
  return (
    <article className="@container relative isolate flex min-w-0 flex-col gap-3 rounded-xl border border-slate-200 bg-white p-3.5 shadow-sm transition-[border-color,box-shadow] duration-200 hover:border-slate-300 hover:shadow-md">
      <header className="min-w-0">
        <div className="flex min-w-0 items-start justify-between gap-2">
          <h4 className="min-w-0 text-base font-semibold leading-6 tracking-tight text-slate-900">
            {/* The whole card opens the cheapest supplier. Rows and the copy button sit above it. */}
            <button
              className="max-w-full cursor-pointer text-left outline-none [overflow-wrap:anywhere] after:absolute after:inset-0 after:rounded-xl focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
              aria-haspopup="dialog"
              onClick={() => choose(lead)}
            >
              {modelName(group.model)}
            </button>
          </h4>
          <span className="inline-flex h-6 shrink-0 items-center gap-1.5 text-xs text-slate-600">
            <StatusDot status={group.status} />
            {names[group.status]}
          </span>
        </div>
        <CopyId id={group.model} />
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
            <span className="ml-auto self-center text-xs text-slate-600">{w("每 1 亿 Token 约", "est. per 100M")}</span>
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
      <ul className="-mx-1.5 -mb-1.5 grid border-t border-slate-200 pt-1.5">
        {group.offers.slice(0, SHOWN).map((m) => {
          const status = offerStatus(m, open);
          return (
            <li key={m.supplier} className="min-w-0">
              <button
                aria-haspopup="dialog"
                onClick={() => choose(m)}
                className="relative z-10 grid w-full min-w-0 cursor-pointer gap-1.5 rounded-lg px-1.5 py-2 text-left outline-none transition-colors hover:bg-slate-100 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              >
                <span className="flex min-w-0 items-center gap-2 text-[13px] leading-5">
                  <span
                    className={
                      "flex min-w-0 flex-1 items-center font-medium " +
                      (status === "ready" ? "text-slate-900" : "text-slate-600")
                    }
                  >
                    <Supplier id={m.supplier} />
                  </span>
                  {status === "busy" ? <span className="shrink-0 text-xs text-amber-800">{names.busy}</span> : null}
                  {m.price ? <Discount ppm={m.coefficientPpm} /> : null}
                </span>
                <span className="flex min-w-0 items-center gap-2 pl-6">
                  <HourBars m={m} className="h-2 flex-1" />
                  <span className="w-11 shrink-0 text-right text-[11px] leading-4 tabular-nums text-slate-600">
                    {readyPercent(m)}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
        {more > 0 ? (
          <li className="flex items-center justify-between gap-2 px-1.5 py-1.5 text-xs text-slate-600">
            {w(`还有 ${more} 家供应商`, `${more} more suppliers`)}
            <ChevronRight aria-hidden className="size-3.5 text-slate-500" />
          </li>
        ) : null}
      </ul>
    </article>
  );
}
