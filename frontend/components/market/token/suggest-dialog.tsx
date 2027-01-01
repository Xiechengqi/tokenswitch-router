"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Dialog, Empty, More, modelName, muted, providerName, rate, useWords } from "./common";
import { apiNames } from "./endpoints";
import type { Config, Editable, Preview } from "./settings-draft";
import { DEFAULT_PPM } from "./settings-edit";
import { BadDiscount, Discount } from "./settings-parts";
import { mergeSuggestions, suggestionGroups, type Group, type Suggestions } from "./suggest";
import { supplyState } from "./supply-state";

type Edit = Partial<Pick<Group, "selected" | "discount">>;

export function SuggestDialog({
  config, suggestions: { data, error }, preview, stage, close,
}: {
  config: Config;
  suggestions: { data?: Suggestions; error?: string };
  preview: Preview[];
  stage: (change: Editable) => void;
  close: () => void;
}) {
  const w = useWords();
  const [edits, setEdits] = React.useState<Record<string, Edit>>({});
  const initial = React.useMemo(() => suggestionGroups(config, data?.suppliers ?? []), [config, data]);
  const groups = initial.map((g) => ({ ...g, ...edits[g.supplier] }));
  const { count, remaining, over, tooManySuppliers, draft } = mergeSuggestions(config, groups);
  const stale = data && data.revision !== config.revision;
  return (
    <Dialog
      title={w("从在线 Share 添加", "Add from online Shares")}
      subtitle={w("买家价为每百万 Token 的输入 / 输出价。加入草稿后可核对并保存。", "Buyer prices are input / output per 1M tokens. Review the draft before saving.")}
      close={close}
      footer={
        <div className="flex w-full min-w-0 flex-wrap items-center justify-between gap-2">
          <span role="status" className={over || tooManySuppliers ? "text-xs text-amber-800" : muted}>
            {over ? w(`最多 100 个模型，还能加 ${remaining} 个新模型`, `100-model limit. Room for ${remaining} new models.`)
              : tooManySuppliers ? w("最多 50 个供应商", "Up to 50 suppliers")
              : w(`已选 ${count} 项`, `${count} selected`)}
          </span>
          <Button className="h-11" variant="primary" isDisabled={!draft || !!stale} onPress={() => draft && stage(draft)}>
            {w("加入草稿", "Add to draft")}
          </Button>
        </div>
      }
    >
      {error ? <Alert status="danger">{error}</Alert>
        : !data ? <p role="status" className={muted}>{w("正在读取在线 Share…", "Reading online Shares…")}</p>
        : stale ? <Alert status="warning">{w("设置已变更，请刷新设置后重试。", "Settings changed. Refresh settings and try again.")}</Alert>
        : <>
          {!data.suppliers.length ? (
            <Empty>{w("现在没有在线且可出售的 Share", "No online Shares can sell right now.")}</Empty>
          ) : !groups.length ? (
            <Empty>{w("在线 Share 的模型都已在售", "All models on online Shares are already listed.")}</Empty>
          ) : null}
          {data.pendingCatalogs > 0 && (
            <p className={muted}>{w(`${data.pendingCatalogs} 个 Share 的模型列表还没读到，稍后再试`, `Model lists are pending for ${data.pendingCatalogs} Shares. Try again later.`)}</p>
          )}
          {data.custom > 0 && (
            <p className={muted}>{w(`${data.custom} 个 Share 使用自定义来源，请到设置页下方「自定义来源」核验。`, `Review ${data.custom} Shares under Custom sources at the bottom of Settings.`)}</p>
          )}
          {!!Object.keys(data.skipped).length && (
            <ul className={"flex flex-wrap gap-x-4 " + muted}>
              {Object.entries(data.skipped).map(([reason, n]) => (
                <li key={reason}>
                  {reason === "free_share" ? w("公开免费", "Free to use")
                    : reason === "inactive" ? w("未启用或已到期", "Inactive or expired")
                    : reason === "no_token_receipt" ? w("上游不返回用量", "No upstream usage")
                    : supplyState(w, reason).label} · {n}
                </li>
              ))}
            </ul>
          )}
          {groups.map((group) => (
            <Supplier key={group.supplier} group={group} config={config} preview={preview}
              edit={(patch) => setEdits({ ...edits, [group.supplier]: { ...edits[group.supplier], ...patch } })} />
          ))}
        </>}
    </Dialog>
  );
}

function Supplier({ group, config, preview, edit }: {
  group: Group;
  config: Config;
  preview: Preview[];
  edit: (patch: Edit) => void;
}) {
  const w = useWords();
  const { supplier, shares, sellers, models, missing, selected, discount } = group;
  const name = providerName(supplier, w);
  const { ppm } = discount;
  const all = !!models.length && selected.size === models.length;
  const recent = (n: number | null) => {
    if (!n) return null;
    const count = n.toLocaleString("en-US");
    return <span className={muted + " tabular-nums"}>{w(`近 7 天 ${count} 次`, `${count} ${n === 1 ? "reply" : "replies"} in the last 7 days`)}</span>;
  };
  const priceLink = (
    <a href={`/settings/?section=model_prices&supplier=${encodeURIComponent(supplier)}&status=unpriced`}
      target="_blank" rel="noreferrer"
      className="rounded text-xs text-sky-800 underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
      {w("设置供应商价格", "Set supplier prices")}
    </a>
  );
  return (
    <section aria-label={name} className="grid min-w-0 grid-cols-1 rounded-xl border border-slate-300">
      <header className="grid min-w-0 gap-1.5 rounded-t-xl bg-slate-50 p-3">
        <div className="flex flex-wrap items-center justify-between gap-x-2">
          <h3 className="font-semibold text-slate-900 [overflow-wrap:anywhere]">{name}</h3>
          {!!models.length && (
            <label className="flex min-h-9 cursor-pointer items-center gap-2 text-xs">
              <input type="checkbox" checked={all}
                ref={(el) => { if (el) el.indeterminate = !!selected.size && !all; }}
                onChange={() => edit({ selected: new Set(all ? [] : models.map((m) => m.model)) })} />
              {all ? w("全不选", "Clear all") : w("全选", "Select all")} · {selected.size}/{models.length}
            </label>
          )}
        </div>
        <p className={muted}>
          {w(`${shares} 个 Share（${sellers} 位卖家）`, `${shares} Shares (${sellers} sellers)`)} · {group.apis.map((a) => apiNames[a]).join(" / ")}
        </p>
        {!!models.length && (
          <label className="flex flex-wrap items-center gap-1.5">
            {w("售价折扣", "Discount")}
            <Discount label={name + w("折扣", " discount")} value={discount}
              fallback={config.suppliers[supplier] ?? DEFAULT_PPM} set={(discount) => edit({ discount })} />
          </label>
        )}
        {!ppm && <BadDiscount />}
        {group.truncated && <p className="text-xs text-amber-800">
          {w("该供应商只返回前 300 个模型，已在售的已隐藏。", "Only the first 300 models were returned. Existing offers are hidden.")}
        </p>}
      </header>
      {models.map(({ model, shares, price, requests7d }) => {
        const old = config.products.find((p) => p.model === model);
        const alias = old && old.priceKey !== model;
        const tariff = alias ? preview.find((p) => p.model === model && !p.removed)?.price : price;
        const base = tariff?.rates["standard/base"];
        return (
          <div key={model} className="border-t border-slate-200 px-3 hover:bg-slate-50">
            <label className="flex min-h-11 cursor-pointer items-center gap-2 py-2">
              <input type="checkbox" className="shrink-0" checked={selected.has(model)} onChange={(e) => {
                const next = new Set(selected);
                if (e.target.checked) next.add(model);
                else next.delete(model);
                edit({ selected: next });
              }} />
              <span className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 [overflow-wrap:anywhere]">
                <span className="min-w-0 flex-1 basis-36 font-medium" title={model}>{modelName(model)}</span>
                {base && ppm ? <span className="text-xs tabular-nums text-slate-700">
                  {rate(base.input, ppm)} / {rate(base.output, ppm)}
                </span> : null}
                {recent(requests7d)}
                {old && (alias || !old.enabled) && <span className={"basis-full " + muted}>
                  {w("沿用计费模型", "Keeps billing model")} {old.priceKey}{!old.enabled && w(" · 已暂停", " · Paused")}
                </span>}
              </span>
              <span className={"shrink-0 tabular-nums " + muted}>{shares} {w("个 Share", shares === 1 ? "Share" : "Shares")}</span>
            </label>
            {!base && <p className={muted}>{w("还没有价格", "No price yet")} · {priceLink}</p>}
          </div>
        );
      })}
      {!!missing.length && <div className="min-w-0 border-t border-slate-200 px-3 py-1">
        <More label={w(`还没有价格（${missing.length} 个）`, `No price yet (${missing.length})`)}>
          {missing.map((m) => (
            <div key={m.model} className="flex flex-wrap items-baseline gap-x-2 text-slate-700 [overflow-wrap:anywhere]">
              <span title={m.model}>{modelName(m.model)} · {m.shares} {w("个 Share", m.shares === 1 ? "Share" : "Shares")}</span>
              {recent(m.requests7d)}
            </div>
          ))}
        </More>
        <p className={muted}>{priceLink}{w("，或用「添加模型」指定计费模型。", " or use Add model to choose a billing model.")}</p>
      </div>}
    </section>
  );
}
