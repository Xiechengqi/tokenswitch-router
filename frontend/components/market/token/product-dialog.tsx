"use client";
/* One model of one supplier. The model may also be sold by others: its status
 * and list price are shared with them, its discount and APIs are not. */
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { CircleDollarSign } from "lucide-react";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { apiNames } from "./endpoints";
import type { DiscountDraft } from "./pricing";
import {
  Dialog,
  field,
  modelName,
  muted,
  Provider,
  providerName,
  rate,
  Tariff,
  useWords,
  type Api,
  type Product,
} from "./common";
import { previewOf, type Config, type Editable, type Preview } from "./settings-draft";
import { sameOffer, withOffer, withoutOffer } from "./settings-edit";
import { ApiRules, BadDiscount, Choices, Discount } from "./settings-parts";

export function ProductDialog({
  config,
  product,
  from,
  added,
  stage,
  close,
}: {
  config: Config;
  /** Undefined to add one. */
  product?: Product;
  from: string;
  /** Not saved yet, so it can still disappear altogether. */
  added: boolean;
  stage: (change: Partial<Editable>) => void;
  close: () => void;
}) {
  const w = useWords();
  const [id, setId] = React.useState(product?.model ?? "");
  const [priceKey, setPriceKey] = React.useState(product?.priceKey ?? "");
  const [enabled, setEnabled] = React.useState(product?.enabled ?? true);
  const [discount, setDiscount] = React.useState<DiscountDraft>({ ppm: product?.sources[from] ?? null });
  const [apis, setApis] = React.useState<Api[] | undefined>(product?.apiRules?.[from]);
  const accepted = config.apiRules[from] ?? [];
  const old = product ?? config.products.find((p) => p.model === id);
  const others = Object.keys(old?.sources ?? {}).filter((key) => key !== from);
  // A new model that somebody else already sells keeps their status and list price.
  const joins = !product && !!old;
  const listed = joins && from in old.sources;
  const shared = joins ? old : { model: id, priceKey: priceKey || id, enabled };
  const invalid = discount.ppm === undefined;
  const next = withOffer(config.products, shared, from, discount.ppm ?? null, apis).find((p) => p.model === id);
  const complete = !!id && !listed && (!!(apis ?? accepted).length || !!product);
  // Discounts do not change what is available, so typing one asks nothing.
  const subject = JSON.stringify([id, shared.priceKey, apis]);
  const [result, setResult] = React.useState<{ subject: string; items?: Preview[]; error?: string }>();
  React.useEffect(() => {
    if (!complete) return;
    const controller = new AbortController();
    const [model, priceKey, own] = JSON.parse(subject) as [string, string, Api[] | null];
    const probe: Product = {
      model,
      priceKey,
      enabled: true,
      sources: { [from]: null },
      apiRules: own ? { [from]: own } : {},
    };
    const timer = setTimeout(() => {
      previewOf(config, [probe], controller.signal).then(
        ({ items }) => {
          if (!controller.signal.aborted) setResult({ subject, items: items.filter((v) => v.supplier === from) });
        },
        (e: Error) => {
          if (!controller.signal.aborted) setResult({ subject, error: e.message });
        },
      );
    }, 350);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [complete, config, from, subject]);
  const checked = complete && result?.subject === subject ? result : undefined;
  const live = checked?.items?.filter((v) => !v.removed) ?? [];
  const price = live.find((v) => v.price)?.price;
  const base = price?.rates["standard/base"];
  const ppm = discount.ppm ?? config.suppliers[from];
  const pausing = !!product?.enabled && !!checked?.items && !live.length;
  const changed = !sameOffer(product, next, from);
  const list = (ids: string[]) => ids.map((key) => providerName(key, w)).join(w("、", ", "));
  return (
    <Dialog
      title={product ? modelName(product.model) : w("添加模型", "Add model")}
      subtitle={product ? providerName(from, w) + " · " + product.model : providerName(from, w)}
      dirty={product ? changed || invalid : !!id}
      close={close}
      footer={
        <>
          {product && (others.length || added) ? (
            <Button
              className="-ml-4 mr-auto h-11 text-rose-700"
              variant="ghost"
              onPress={() => stage({ products: withoutOffer(config.products, product.model, from) })}
            >
              {w("从该供应商移除", "Remove from supplier")}
            </Button>
          ) : null}
          <Button
            className="h-11"
            variant="primary"
            isDisabled={!complete || invalid || !changed || (shared.enabled && !price && !pausing)}
            onPress={() =>
              stage({ products: withOffer(config.products, shared, from, discount.ppm ?? null, apis) })
            }
          >
            {w("确定", "Apply")}
          </Button>
        </>
      }
    >
      <datalist id="market-price-keys">
        {config.priceKeys.map((k) => (
          <option value={k} key={k} />
        ))}
      </datalist>
      {product ? null : (
        <label className="grid gap-1">
          <span className={muted}>{w("模型 ID", "Model ID")}</span>
          <input
            className={field}
            list="market-price-keys"
            placeholder="gpt-6.3-astra"
            autoFocus
            value={id}
            onChange={(e) => setId(e.target.value.trim())}
          />
        </label>
      )}
      {listed ? (
        <Alert status="warning">
          {w(
            "这个供应商已有该模型，请在列表里点「修改」。",
            "This supplier already has the model. Edit it in the list.",
          )}
        </Alert>
      ) : null}
      <div className="grid gap-1">
        <span className={muted}>{w("售价折扣，留空则跟随供应商", "Discount. Leave empty to follow the supplier")}</span>
        <Discount optional label={w("售价折扣", "Discount")} value={discount} fallback={config.suppliers[from]} set={setDiscount} />
      </div>
      {invalid ? <BadDiscount /> : null}
      {accepted.length > 1 || apis ? (
        <div className="grid gap-1">
          <Choices
            label={w("接收的 API", "Accepted APIs")}
            items={[
              ["all", w("跟随供应商", "Same as supplier"), !apis, () => setApis(undefined)],
              ["own", w("单独选择", "Choose"), !!apis, () => setApis(apis ?? accepted)],
            ]}
          />
          {apis ? (
            <ApiRules nested max={accepted} value={apis} set={setApis} />
          ) : (
            <span className={muted}>{accepted.map((a) => apiNames[a]).join(" · ")}</span>
          )}
        </div>
      ) : null}
      {joins && !listed ? (
        <p className={muted}>
          {list(others)}
          {w(
            " 已在出售该模型，沿用相同的状态和计费模型。",
            " already sells this model. Its status and list price apply.",
          )}
        </p>
      ) : listed ? null : (
        <fieldset className="grid min-w-0 gap-3 border-t border-slate-200 pt-4">
          {others.length ? <legend className="sr-only">{w("所有供应商共用", "Shared by all suppliers")}</legend> : null}
          {others.length ? (
            <p className="text-xs leading-5 text-amber-800">
              {w("以下两项与其他供应商共用，修改会同时影响 ", "Shared settings. Changes also apply to ")}
              {list(others)}
            </p>
          ) : null}
          <Choices
            label={w("状态", "Status")}
            items={[
              ["on", w("开放", "Published"), enabled, () => setEnabled(true)],
              ["off", w("不开放", "Draft"), !enabled, () => setEnabled(false)],
            ]}
          />
          <label className="grid gap-1">
            <span className={muted}>{w("按哪个模型的官方价计费", "Charge the list price of")}</span>
            <input
              className={field}
              list="market-price-keys"
              placeholder={id || "gpt-6.3-astra"}
              value={priceKey}
              onChange={(e) => setPriceKey(e.target.value.trim())}
            />
          </label>
        </fieldset>
      )}
      {checked?.error ? <Alert status="danger">{checked.error}</Alert> : null}
      {base && price ? (
        <DetailRows>
          <dl className="grid grid-cols-2 gap-3 px-3 py-3 text-xs tabular-nums [overflow-wrap:anywhere]">
            {[
              [w("买家价（输入 / 输出，每百万 Token）", "Buyer in / out per 1M tokens"), rate(base.input, ppm) + " / " + rate(base.output, ppm)],
              [
                w("卖家到手（每百万 Token）", "Seller net per 1M tokens"),
                rate(base.input, ppm, 10000 - config.commissionBps) +
                  " / " +
                  rate(base.output, ppm, 10000 - config.commissionBps),
              ],
            ].map(([label, value]) => (
              <div key={label} className="min-w-0">
                <dt className="text-slate-600">{label}</dt>
                <dd className="text-sm font-semibold text-slate-900">{invalid ? "—" : value}</dd>
              </div>
            ))}
            <div className="col-span-2 min-w-0">
              <dt className="text-slate-600">{w("可接单 / 已挂售 / 符合条件", "Ready / listed / eligible")}</dt>
              {live.map((v) => (
                <dd key={v.api} className="font-semibold text-slate-900">
                  {apiNames[v.api]} · {v.ready} / {v.authorized} / {v.potential}
                </dd>
              ))}
            </div>
          </dl>
          <DetailDisclosure
            icon={CircleDollarSign}
            title={w("官方价", "List price")}
            hint={w("含缓存和长上下文", "With cache and long context")}
          >
            <Tariff price={price} ppm={1000000} />
          </DetailDisclosure>
        </DetailRows>
      ) : checked?.items && live.length ? (
        <Alert status="warning" className="[overflow-wrap:anywhere]">
          {w(
            `${id} 缺少官方价。请改用其他计费模型，或保存为未开放。`,
            `${id} has no list price. Pick another one or save it as a draft.`,
          )}
        </Alert>
      ) : null}
    </Dialog>
  );
}
