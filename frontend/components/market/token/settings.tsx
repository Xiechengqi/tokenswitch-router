"use client";
/* Market settings for the Router owner. Price and model edits collect in a draft
 * and are saved together: every save asks for the login password, and the Router
 * accepts only ten of those in 15 minutes. Turning the market on or off is
 * saved at once and leaves the draft alone. */
import { apiNames, apiIds } from "./endpoints";
import { ApiRules, Designation } from "./api-rules";
import type { ApiMap, ApiRulesMap } from "./common";
import { canLinkModel, supplierChoices, supplierApis, unavailableReason } from "./suppliers";
import {
  previewOf,
  type Config,
  type Editable,
  type Preview,
  type SettingsDraft,
  type Suppliers,
} from "./settings-draft";
export type { SettingsDraft } from "./settings-draft";
import * as React from "react";
import Link from "next/link";
import { Alert, Button } from "@heroui/react";
import { CircleDollarSign, Globe, Percent, Plus, Power } from "lucide-react";
import { DetailDisclosure, DetailRow, DetailRows } from "@/components/common/detail-rows";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import {
  api,
  CopyValue,
  Dialog,
  Empty,
  field,
  heading,
  modelName,
  multiple,
  parseMultiple,
  muted,
  Provider,
  providerName,
  rate,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type Product,
} from "./common";

type Editing = "open" | "save" | { supplier?: string } | { product?: Product; from: string };
const DEFAULT_PPM = 100000;
const sorted = (map: object) => Object.entries(map).sort(([a], [b]) => (a < b ? -1 : 1));
const plain = ({ model, priceKey, enabled, sources, apiRules }: Product) =>
  JSON.stringify([model, priceKey, enabled, sorted(sources), sorted(apiRules ?? {})]);
export function TokenMarketSettings({
  onChanged,
  draft,
  setDraft,
}: {
  onChanged?: () => void;
  draft?: SettingsDraft;
  setDraft: (draft?: SettingsDraft) => void;
}) {
  const w = useWords();
  const [version, refresh] = React.useReducer((n) => n + 1, 0);
  const { data: stored, error } = useData<Config>("admin/settings", version);
  // What the page shows: the saved settings with the unsaved edits on top.
  const data = React.useMemo(
    () =>
      stored && {
        ...stored,
        ...(draft ? { apiRules: draft.apiRules, suppliers: draft.suppliers, products: draft.products } : {}),
      },
    [stored, draft],
  );
  const [saved, setSaved] = React.useState(false);
  const [editing, edit] = React.useState<Editing>();
  const [supply, setSupply] = React.useState<{
    items: Preview[];
    error?: string;
    priceStamp?: string;
    affectedKeys?: number;
    readyPools?: number;
  }>({ items: [] });
  React.useEffect(() => {
    if (!data || (!draft && !data.products.length)) {
      setSupply({ items: [] });
      return;
    }
    setSupply({ items: [] });
    const controller = new AbortController();
    previewOf(data, data.products, controller.signal, draft?.verifications).then(
      (result) => {
        if (!controller.signal.aborted) setSupply(result);
      },
      (e: Error) => {
        if (!controller.signal.aborted) setSupply({ items: [], error: e.message });
      },
    );
    return () => controller.abort();
  }, [data]);
  const open = (next: Editing) => {
    setSaved(false);
    edit(next);
  };
  const problem = error || supply.error;
  const suppliers = Object.keys(data?.suppliers ?? {}).sort((a, b) =>
    providerName(a, w).localeCompare(providerName(b, w)),
  );
  const unsaved = (p: Product) => {
    const old = stored?.products.find((v) => v.model === p.model);
    return !old || plain(old) !== plain(p);
  };
  const changes = data && stored ? data.products.filter(unsaved) : [];
  const repriced =
    data && stored
      ? [
          ...new Set([
            ...supplierChanges(stored.suppliers, data.suppliers),
            ...suppliers.filter((id) => JSON.stringify(data.apiRules[id]) !== JSON.stringify(stored.apiRules[id])),
          ]),
        ]
      : [];
  const stage = (change: Partial<Editable>) => {
    if (!data || !stored) return;
    const next = {
      apiRules: data.apiRules,
      suppliers: data.suppliers,
      products: data.products,
      verifications: draft?.verifications,
      ...change,
    };
    const same =
      !next.verifications?.length &&
      !supplierChanges(stored.suppliers, next.suppliers).length &&
      JSON.stringify(next.apiRules) === JSON.stringify(stored.apiRules) &&
      next.products.map(plain).join() === stored.products.map(plain).join();
    setDraft(same ? undefined : { ...next, base: draft?.base ?? stored.revision });
    edit(undefined);
  };
  return (
    <div className="grid min-w-0 gap-5">
      {problem ? <Alert status="danger">{problem}</Alert> : null}
      {saved ? <Alert status="success">{w("设置已保存", "Settings saved")}</Alert> : null}
      {data && stored ? (
        <>
          {draft ? (
            <div className="sticky top-32 z-10 flex flex-wrap items-center gap-2 rounded-xl border border-amber-300 bg-amber-50 px-4 py-2.5 md:top-20">
              <span className="min-w-0 flex-1 text-sm font-medium text-amber-900">
                {changes.length + repriced.length + (draft.verifications?.length ?? 0)}{" "}
                {w("项修改未保存", "unsaved changes")}
              </span>
              <Button
                size="sm"
                className="h-9"
                variant="ghost"
                onPress={() => {
                  setDraft(undefined);
                  refresh();
                }}
              >
                {w("放弃", "Discard")}
              </Button>
              <Button size="sm" className="h-9" variant="primary" onPress={() => open("save")}>
                {w("保存", "Save")}
              </Button>
            </div>
          ) : null}
          {draft && draft.base !== stored.revision ? (
            <Alert status="warning">
              {w(
                "设置已被修改。当前草稿已保留，请核对后重新选择。",
                "Settings changed. Your draft is preserved for review.",
              )}
            </Alert>
          ) : null}
          <section aria-labelledby="tm-market" className="grid min-w-0 gap-2">
            <h3 id="tm-market" className={heading}>
              {w("市场", "Market")}
            </h3>
            <DetailRows className="border-slate-200">
              <DetailRow
                icon={Power}
                title={
                  <span className="flex flex-wrap items-center gap-2">
                    {w("接受新订单", "New orders")}
                    <StatusChip tone={!data.enabled ? "idle" : data.open ? "ok" : "warn"}>
                      {!data.enabled ? w("已停止", "Off") : data.open ? w("已开放", "On") : w("暂时停止", "Held")}
                    </StatusChip>
                  </span>
                }
                hint={
                  data.enabled && !data.open
                    ? w("全站资金暂停或市场邮箱冲突", "Router finance is paused, or the market email is taken")
                    : undefined
                }
                action={
                  <Button size="sm" className="h-9" variant="outline" onPress={() => open("open")}>
                    {data.enabled ? w("停止接单", "Turn off") : w("开放接单", "Turn on")}
                  </Button>
                }
              />
              <DetailRow
                icon={Percent}
                title={w("平台服务费", "Platform fee") + " · " + data.commissionBps / 100 + "%"}
                hint={w("与其他市场共用，收益 7 天后到账", "Shared with other markets. Income pays out after 7 days")}
                action={
                  <Link
                    href="/settings/?section=provider_commission"
                    className="inline-flex h-9 items-center rounded-lg px-2.5 text-sm font-medium text-slate-700 underline-offset-4 hover:text-slate-900 hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                  >
                    {w("全站设置", "Router settings")}
                  </Link>
                }
              />
              <DetailDisclosure icon={Globe} title={w("市场地址", "Market addresses")} hint={data.baseUrl}>
                <div className="grid gap-3">
                  <CopyValue label={w("API 地址", "API URL")} value={data.baseUrl} />
                </div>
              </DetailDisclosure>
            </DetailRows>
          </section>
          <section aria-labelledby="tm-products" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
            <div className="flex flex-wrap items-center gap-2">
              <h3 id="tm-products" className={heading}>
                {w("供应商与售价", "Suppliers and prices")}
                {suppliers.length ? (
                  <span className="ml-1.5 tabular-nums text-slate-400">{suppliers.length}</span>
                ) : null}
              </h3>
              <Button
                size="sm"
                className="ml-auto h-9 shrink-0"
                variant={suppliers.length ? "outline" : "primary"}
                isDisabled={suppliers.length >= 50}
                onPress={() => open({ supplier: undefined })}
              >
                <Plus className="size-4" />
                {w("添加供应商", "Add supplier")}
              </Button>
            </div>
            {suppliers.length ? (
              suppliers.map((id) => (
                <SupplierGroup
                  key={id}
                  id={id}
                  config={data}
                  repriced={repriced.includes(id)}
                  unsaved={unsaved}
                  supply={supply.items.filter((v) => v.supplier === id)}
                  edit={open}
                />
              ))
            ) : (
              <Empty>{w("还没有供应商", "No suppliers yet")}</Empty>
            )}
          </section>
          {suppliers.includes("router_verified") && (
            <Designation
              config={data}
              decisions={draft?.verifications ?? []}
              stage={(v) => stage({ verifications: v })}
              changed={(rev, id) => {
                if (draft && draft.base === rev - 1)
                  setDraft({
                    ...draft,
                    base: rev,
                    verifications: draft.verifications?.filter((v) => v.shareId !== id),
                  });
                refresh();
                onChanged?.();
              }}
            />
          )}
          {typeof editing === "object" && "supplier" in editing ? (
            <SupplierDialog
              config={data}
              id={editing.supplier}
              published={!!editing.supplier && Object.hasOwn(stored.suppliers, editing.supplier)}
              supply={supply.items}
              stage={stage}
              close={() => edit(undefined)}
            />
          ) : editing === "open" || editing === "save" ? (
            <SaveDialog
              stored={stored}
              draft={editing === "save" ? draft : undefined}
              changes={changes}
              preview={supply.items}
              priceStamp={supply.priceStamp}
              affectedKeys={supply.affectedKeys}
              readyPools={supply.readyPools}
              close={() => edit(undefined)}
              done={() => {
                // The switch moved the revision on; the draft was made by the same person.
                if (editing === "save") setDraft(undefined);
                else if (draft?.base === stored.revision) setDraft({ ...draft, base: draft.base + 1 });
                edit(undefined);
                setSaved(true);
                onChanged?.();
                refresh();
              }}
            />
          ) : typeof editing === "object" && "from" in editing ? (
            <ProductDialog
              config={data}
              product={editing.product}
              from={editing.from}
              added={!stored.products.some((p) => p.model === editing.product?.model)}
              stage={stage}
              close={() => edit(undefined)}
            />
          ) : null}
        </>
      ) : null}
    </div>
  );
}

function Unsaved() {
  const w = useWords();
  return <StatusChip tone="warn">{w("未保存", "Unsaved")}</StatusChip>;
}

/** Suppliers whose default discount was added, changed or removed. */
function supplierChanges(before: Suppliers, after: Suppliers) {
  return [...new Set([...Object.keys(before), ...Object.keys(after)])].filter((id) => before[id] !== after[id]);
}

/** One supplier: its default discount, and every model it may serve. */
function SupplierGroup({
  id,
  config,
  repriced,
  unsaved,
  supply,
  edit,
}: {
  id: string;
  config: Config;
  repriced: boolean;
  unsaved: (p: Product) => boolean;
  supply: Preview[];
  edit: (next: Editing) => void;
}) {
  const w = useWords();
  const products = config.products.filter((p) => id in p.sources);
  const supportsOrders = canLinkModel(config, id);
  return (
    <section
      aria-label={providerName(id, w)}
      className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white"
    >
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-slate-200 bg-slate-50 px-4 py-3">
        <h4 className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1 text-sm font-semibold text-slate-900">
          <Provider id={id} />
          <span className="whitespace-nowrap font-medium tabular-nums text-slate-700">
            {w("官方价", "List")} × {multiple(config.suppliers[id])}
          </span>
          {apiIds
            .filter((a) => config.apiRules[id]?.[a])
            .map((a) => (
              <span key={a} className="text-xs text-slate-600">
                {apiNames[a]}
              </span>
            ))}
          {repriced ? <Unsaved /> : null}
          {!supportsOrders && <StatusChip tone="warn">{w("暂停接单", "Orders paused")}</StatusChip>}
        </h4>
        <div className="flex gap-2">
          {supportsOrders && (
            <Button
              size="sm"
              className="h-9"
              variant="ghost"
              isDisabled={config.products.length >= 100 || !Object.keys(config.apiRules[id] ?? {}).length}
              onPress={() => edit({ product: undefined, from: id })}
            >
              <Plus className="size-4" />
              {w("添加模型", "Add model")}
            </Button>
          )}
          <Button size="sm" className="h-9" variant="outline" onPress={() => edit({ supplier: id })}>
            {w("编辑供应商", "Edit supplier")}
          </Button>
        </div>
      </header>
      {products.length ? (
        <ul className="divide-y divide-slate-200">
          {products.map((p) => (
            <ProductRow
              key={p.model}
              product={p}
              own={p.sources[id]}
              ppm={p.sources[id] ?? config.suppliers[id]}
              unsaved={unsaved(p)}
              preview={supply.filter((v) => v.supplier === id && v.model === p.model && !v.removed)}
              edit={() => edit({ product: p, from: id })}
            />
          ))}
        </ul>
      ) : (
        <p className="px-4 py-5 text-center text-sm text-slate-500">
          {supportsOrders
            ? Object.keys(config.apiRules[id] ?? {}).length
              ? w("还没有模型", "No models yet")
              : w("请在编辑供应商中选择接收的 API", "Edit the supplier to enable an API")
            : unavailableReason(config, id, w)}
        </p>
      )}
    </section>
  );
}

function ProductRow({
  product: p,
  own,
  ppm,
  unsaved,
  preview,
  edit,
}: {
  product: Product;
  /** This model's own coefficient, or null when it follows the supplier. */
  own: number | null;
  ppm: number;
  unsaved: boolean;
  preview: Preview[];
  edit: () => void;
}) {
  const w = useWords();
  const base = preview[0]?.price?.rates["standard/base"];
  const cell = "text-sm font-semibold tabular-nums text-slate-900";
  return (
    <li className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-3 px-4 py-3 md:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_minmax(0,1fr)_auto]">
      <div className="grid min-w-0 gap-0.5">
        <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-semibold text-slate-900">
          <span className="min-w-0 break-all">{modelName(p.model)}</span>
          <StatusChip tone={p.enabled ? "ok" : "idle"}>
            {p.enabled ? w("已开放", "Published") : w("未开放", "Draft")}
          </StatusChip>
          {unsaved ? <Unsaved /> : null}
        </span>
        <span className={"break-all " + muted}>
          <code>{p.model}</code>
          {own === null ? null : <Own ppm={own} />}
        </span>
      </div>
      <Button size="sm" className="h-9 md:order-last" variant="outline" onPress={edit}>
        {w("修改", "Edit")}
      </Button>
      <div className="col-span-2 grid grid-cols-2 gap-4 md:contents">
        <div className="min-w-0">
          <div className={muted}>{w("买家价 输入 / 输出", "Buyer price in / out")}</div>
          {preview.length && !base ? (
            <div className="text-sm font-medium text-amber-800">{w("缺少官方价", "No list price")}</div>
          ) : (
            <div className={cell}>{base ? rate(base.input, ppm) + " / " + rate(base.output, ppm) : "—"}</div>
          )}
        </div>
        <div className="min-w-0">
          <div className={muted}>{w("可用 / 已挂售供给", "Available / listed supply")}</div>
          {preview.length ? (
            preview.map((v) => (
              <div key={v.api} className={cell}>
                {apiNames[v.api]} · {v.ready} / {v.authorized}
              </div>
            ))
          ) : (
            <span className={muted}>{w("无接收 API", "No active API")}</span>
          )}
        </div>
      </div>
    </li>
  );
}

/** Saves the draft, or turns the market on or off when there is none. */
function SaveDialog({
  stored,
  draft,
  changes,
  preview,
  priceStamp,
  affectedKeys,
  readyPools,
  close,
  done,
}: {
  stored: Config;
  draft?: SettingsDraft;
  changes: Product[];
  preview: Preview[];
  priceStamp?: string;
  affectedKeys?: number;
  readyPools?: number;
  close: () => void;
  done: () => void;
}) {
  const w = useWords();
  const { run, busy, error } = useAction();
  const [rights, setRights] = React.useState(false);
  const [acceptPause, setAcceptPause] = React.useState(false);
  const paused = preview.filter(
    (p) =>
      p.removed &&
      stored.products.some((old) => old.enabled && old.model === p.model && p.supplier in old.sources) &&
      !preview.some((v) => !v.removed && v.model === p.model && v.supplier === p.supplier),
  );
  const reasons: Record<string, string> = {
    disabled: w("入口未开", "API disabled"),
    fixed: w("固定目标不符", "Fixed target differs"),
    policy: w("策略不符", "Policy mismatch"),
    catalog: w("目录未确认或拒绝", "Catalog missing or denied"),
    filtered: w("模型受限", "Filtered"),
    unlisted: w("尚未挂售", "Not listed"),
    temporary: w("暂不可用", "Temporarily unavailable"),
  };
  const enabled = draft ? stored.enabled : !stored.enabled;
  const [operationId] = React.useState(() => crypto.randomUUID());
  const confirm = enabled || !!draft?.verifications?.length;
  const save = () =>
    run(async () => {
      const { suppliers, products, apiRules } = draft ?? stored;
      await api("admin/settings", "PUT", {
        enabled,
        suppliers,
        apiRules,
        products,
        rightsConfirmed: rights,
        operationId,
        verifications: draft?.verifications,
        priceStamp: draft ? priceStamp : undefined,
        confirmPause: draft && acceptPause ? true : undefined,
        revision: draft?.base ?? stored.revision,
      });
      done();
    });
  return (
    <Dialog
      title={
        draft
          ? w("保存修改", "Save changes")
          : enabled
            ? w("开放接单", "Turn on new orders")
            : w("停止接受新订单", "Turn off new orders")
      }
      close={() => {
        if (!busy) close();
      }}
      footer={
        <Button
          className="h-11"
          variant="primary"
          isDisabled={
            busy ||
            (confirm && !rights) ||
            (!!draft && (draft.base !== stored.revision || !priceStamp || (paused.length > 0 && !acceptPause)))
          }
          onPress={save}
        >
          {draft ? w("保存", "Save") : enabled ? w("开放接单", "Turn on") : w("停止接单", "Turn off")}
        </Button>
      }
    >
      {draft ? (
        <ul className="divide-y divide-slate-200 rounded-xl border border-slate-300">
          {supplierChanges(stored.suppliers, draft.suppliers).map((id) => (
            <li key={id} className="flex items-center justify-between gap-3 px-3 py-2.5">
              <span className="font-medium">
                <Provider id={id} />
              </span>
              <span className="tabular-nums">
                {id in stored.suppliers ? (
                  <s className="mr-1.5 text-slate-500">× {multiple(stored.suppliers[id])}</s>
                ) : null}
                {id in draft.suppliers ? "× " + multiple(draft.suppliers[id]) : w("移除", "Removed")}
              </span>
            </li>
          ))}
          {draft.verifications?.map((v) => (
            <li key={v.shareId} className="grid gap-1 break-all px-3 py-2.5">
              <strong>
                {w("仅官验此 Share", "Verify only this Share")} · {v.shareId}
              </strong>
              <span>{v.models.join(" · ")}</span>
              <span className={muted}>
                {w("公开说明", "Public note")} · {v.explanation} · {new Date(v.expiresMs).toLocaleDateString()}
              </span>
            </li>
          ))}
          {changes.map((p) => {
            const old = stored.products.find((v) => v.model === p.model);
            return (
              <li key={p.model} className="flex items-center justify-between gap-3 px-3 py-2.5">
                <span className="min-w-0 break-all font-medium">{modelName(p.model)}</span>
                <span className="shrink-0 text-slate-600">
                  {!old
                    ? w("新增", "Added")
                    : old.enabled !== p.enabled
                      ? p.enabled
                        ? w("开放", "Published")
                        : w("不再开放", "Withdrawn")
                      : w("已修改", "Changed")}
                </span>
              </li>
            );
          })}
        </ul>
      ) : (
        <p>
          {enabled
            ? w("买家可以立即下单，原有挂售会重新检查资格。", "Buyers can order at once. Listings are checked again.")
            : w(
                "在途订单、退款和到账照常处理，挂售授权保留。",
                "Active orders, refunds and payouts continue. Listings are kept.",
              )}
        </p>
      )}
      {draft &&
        supplierChanges(stored.suppliers, draft.suppliers).some(
          (id) => id in draft.suppliers && !draft.products.some((p) => id in p.sources),
        ) && (
          <p className={muted}>
            {w("尚未关联模型的供应商暂时无法接单。", "Suppliers without a linked model cannot receive orders yet.")}
          </p>
        )}
      {draft && priceStamp && (
        <div className="grid gap-2 text-sm">
          <span>
            {w("去重后可接单池", "Distinct ready pools")} · {readyPools ?? 0}
          </span>
          {!!affectedKeys && (
            <Alert status="warning">
              {affectedKeys}{" "}
              {w(
                "把有效 Key 会失去部分可调用范围。其他可用来源及历史订单不受影响。",
                "active keys lose access to one or more offers. Other sources and past orders are unaffected.",
              )}
            </Alert>
          )}
          {!!paused.length && (
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={acceptPause} onChange={(e) => setAcceptPause(e.target.checked)} />
              {w("确认暂停以下失去全部 API 的来源和模型", "Pause the following offers that lose their last API")} ·{" "}
              {[...new Set(paused.map((p) => providerName(p.supplier, w) + " / " + p.model))].join(", ")}
            </label>
          )}
        </div>
      )}
      {draft &&
        preview.map((p) => (
          <div key={p.supplier + "/" + p.model + "/" + p.api} className={"break-all " + muted}>
            <Provider id={p.supplier} /> · {p.model} · {apiNames[p.api]} ·{" "}
            {p.removed && <strong>{w("移除来源", "Source removed")} · </strong>}
            {!!p.impact?.lost && (
              <strong>
                {w("减少", "Lost")} {p.impact.lost} Share ·{" "}
              </strong>
            )}
            {!!p.impact?.added && (
              <>
                {w("新增", "Added")} {p.impact.added} Share · {p.impact.sellers} {w("位卖家", "sellers")} ·{" "}
                {p.impact.pools} {w("个新独立池", "new pools")} ·{" "}
              </>
            )}
            {w("可接单池", "Ready pools")} {p.impact?.beforeReady} → {p.actualReady ?? p.ready}
            {!p.removed && (
              <div>
                {w("符合 / 已挂售", "Eligible / listed")} {p.potential} / {p.authorized}{" "}
                {Object.entries(p.blocked ?? {}).map(([id, n]) => (
                  <span key={id}>
                    {" "}
                    · {reasons[id] ?? id} {n}
                  </span>
                ))}
              </div>
            )}
          </div>
        ))}
      {draft &&
      changes.some((p) =>
        Object.keys(p.sources).some(
          (id) =>
            id !== "router_verified" && !(id in (stored.products.find((old) => old.model === p.model)?.sources ?? {})),
        ),
      ) ? (
        <p className={muted}>
          {w(
            "新 API 需要卖家主动挂售。仅明确选择跟随的同一 API 可自动接收新模型。",
            "New APIs require seller consent. New models only follow an explicit opt-in for that API.",
          )}
        </p>
      ) : null}
      {confirm ? (
        <label className="flex items-start gap-2 rounded-lg border border-slate-300 px-3 py-2.5 text-xs leading-5">
          <input className="mt-0.5" type="checkbox" checked={rights} onChange={(e) => setRights(e.target.checked)} />
          {w("我已核实开放的来源允许对外提供付费服务", "I verified that the published sources permit paid resupply")}
        </label>
      ) : null}
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}

/** The discount every model of a supplier gets unless it has its own. */
function SupplierDialog({
  config,
  id,
  published,
  supply,
  stage,
  close,
}: {
  config: Config;
  /** Undefined to add one. */
  id?: string;
  published: boolean;
  supply: Preview[];
  stage: (change: Partial<Editable>) => void;
  close: () => void;
}) {
  const w = useWords();
  const [query, setQuery] = React.useState("");
  const [selected, choose] = React.useState("");
  const choices = supplierChoices(config, query, w);
  const chosen = id ?? (choices.includes(selected) ? selected : "");
  const supportsOrders = canLinkModel(config, chosen);
  const [rules, setRules] = React.useState<ApiRulesMap>({});
  const max = config.apiCapabilities[chosen] ?? {};
  const first = apiIds.find((api) => max[api]);
  const map: ApiMap = rules[chosen] ?? config.apiRules[chosen] ?? (!id && first ? { [first]: max[first] } : {});
  const saved = config.suppliers[chosen];
  const [text, setText] = React.useState(multiple(saved ?? DEFAULT_PPM));
  const ppm = parseMultiple(text);
  const products = config.products.filter((p) => chosen in p.sources);
  const rows = products.flatMap((p) => {
    const base = supply.find((v) => v.model === p.model && v.supplier === chosen)?.price?.rates["standard/base"];
    return base ? [{ p, base }] : [];
  });
  return (
    <Dialog
      title={id ? providerName(id, w) : w("添加供应商", "Add supplier")}
      subtitle={id ? w("默认售价折扣和接收规则", "Default discount and API rules") : undefined}
      close={close}
      footer={
        <>
          {id && !products.length ? (
            <Button
              className="h-11"
              variant="ghost"
              onPress={() => {
                const { [id]: _, ...suppliers } = config.suppliers;
                const apiRules = { ...config.apiRules };
                delete apiRules[id];
                stage({ suppliers, apiRules });
              }}
            >
              {w("移除", "Remove")}
            </Button>
          ) : null}
          <Button
            className="h-11"
            variant="primary"
            isDisabled={
              !chosen ||
              !ppm ||
              (!published && (!supportsOrders || !Object.keys(map).length)) ||
              (ppm === saved && JSON.stringify(map) === JSON.stringify(config.apiRules[chosen] ?? {}))
            }
            onPress={() => {
              const products = config.products.map((p) => {
                const old = p.apiRules?.[chosen];
                if (!old) return p;
                const next: ApiMap = {};
                for (const id of apiIds) {
                  const limit = map[id],
                    m = old[id];
                  if (limit && m && (limit === "both" || m === "both" || m === limit))
                    next[id] = limit === "both" ? m : limit;
                }
                return { ...p, apiRules: { ...p.apiRules, [chosen]: next } };
              });
              stage({
                suppliers: { ...config.suppliers, [chosen]: ppm! },
                apiRules: { ...config.apiRules, [chosen]: map },
                products,
              });
            }}
          >
            {w("确定", "Apply")}
          </Button>
        </>
      }
    >
      {!id && (
        <fieldset className="grid min-w-0 gap-2">
          <legend className={"mb-1 " + muted}>{w("供应商", "Supplier")}</legend>
          <input
            type="search"
            className={field + " w-full"}
            aria-label={w("搜索供应商", "Search suppliers")}
            placeholder={w("搜索供应商或 API", "Search suppliers or APIs")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <div
            key={query}
            role="group"
            aria-label={w("供应商列表", "Supplier list")}
            className="grid max-h-[36dvh] min-w-0 grid-cols-1 gap-1.5 overflow-y-auto sm:grid-cols-2"
          >
            {choices.map((key) => {
              const apis = supplierApis(config, key);
              const name =
                key === "router_verified" ? w("自定义 · 本站官验", "Custom · Site verified") : providerName(key, w);
              return (
                <button
                  key={key}
                  type="button"
                  aria-label={name}
                  aria-describedby={"tm-supplier-" + key}
                  aria-pressed={chosen === key}
                  disabled={!apis.length}
                  className={
                    "grid min-w-0 content-start gap-1 rounded-lg px-3 py-2 text-left text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring " +
                    (chosen === key
                      ? "bg-sky-100 text-sky-900"
                      : "bg-slate-100 text-slate-800 enabled:hover:bg-slate-200 disabled:cursor-not-allowed")
                  }
                  onClick={() => choose(key)}
                >
                  <span className="flex min-w-0 items-center gap-1.5 font-semibold">
                    <Provider id={key} logoOnly />
                    <span className="min-w-0 break-words">{name}</span>
                  </span>
                  <span id={"tm-supplier-" + key} className={apis.length ? "text-slate-600" : "text-amber-800"}>
                    {apis.length ? apis.map((api) => apiNames[api]).join(" · ") : unavailableReason(config, key, w)}
                  </span>
                </button>
              );
            })}
            {!choices.length && (
              <Empty>
                {query.trim()
                  ? w("未找到匹配的供应商", "No matching suppliers")
                  : w("所有供应商都已添加", "Every supplier is already here")}
              </Empty>
            )}
          </div>
          {chosen && (
            <span role="status" className="text-xs font-medium text-slate-700">
              {w("已选", "Selected")} · {providerName(chosen, w)}
            </span>
          )}
        </fieldset>
      )}
      <label className="grid gap-1">
        <span className={muted}>{w("售价折扣（官方价倍数）", "Discount (multiple of the list price)")}</span>
        <span className="flex items-center gap-2">
          <input
            className={field + " w-32"}
            inputMode="decimal"
            autoFocus={!!id}
            aria-invalid={!ppm}
            value={text}
            onChange={(e) => setText(e.target.value.trim())}
          />
          <span className={muted}>{w("0.1 即一折", "0.1 is 10% of list")}</span>
        </span>
      </label>
      {supportsOrders && <ApiRules max={max} value={map} set={(v) => setRules({ ...rules, [chosen]: v })} />}
      {supportsOrders && !Object.keys(map).length && (
        <p className="text-xs text-amber-800" role="status">
          {published
            ? w("保存后将暂停该供应商接单。", "Saving pauses orders for this supplier.")
            : w("请至少选择一个接收的 API。", "Select at least one API.")}
        </p>
      )}
      {chosen && !supportsOrders && <p className={muted}>{unavailableReason(config, chosen, w)}</p>}
      {!products.length && chosen && supportsOrders && (
        <p className={muted}>
          {w(
            "请再关联模型。只添加供应商不会新增可接单模型。",
            "Link a model to this supplier before it can receive orders.",
          )}
        </p>
      )}
      {chosen === "router_verified" && (
        <p className={muted}>
          {w("仅接受本站逐张核验的 Share 和指定模型。", "Only individually verified Shares and models qualify.")}
        </p>
      )}
      {!ppm ? (
        <BadDiscount />
      ) : rows.length ? (
        <table className="w-full text-left text-xs leading-6 tabular-nums">
          <thead>
            <tr className="text-slate-500">
              <th className="font-normal">{w("买家价 / 百万 Token", "Buyer price / 1M tokens")}</th>
              <th className="text-right font-normal">{w("输入", "Input")}</th>
              <th className="text-right font-normal">{w("输出", "Output")}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ p, base }) => {
              const own = p.sources[chosen];
              return (
                <tr key={p.model} className="border-t border-slate-200">
                  <td className="break-all py-1 pr-2 font-medium">
                    {modelName(p.model)}
                    {own === null ? null : <Own ppm={own} />}
                  </td>
                  {[base.input, base.output].map((value, i) => (
                    <td key={i} className="py-1 text-right font-semibold text-slate-900">
                      {own === null && ppm !== saved ? (
                        <s className="mr-1.5 font-normal text-slate-500">{rate(value, saved)}</s>
                      ) : null}
                      {rate(value, own ?? ppm)}
                    </td>
                  ))}
                </tr>
              );
            })}
          </tbody>
        </table>
      ) : null}
      {id && supportsOrders && (
        <p className={muted}>
          {rows.some(({ p }) => p.sources[chosen] !== null)
            ? w(
                "单独设置过折扣的模型不变。只影响新订单。",
                "Models with their own discount stay. Applies to new orders only.",
              )
            : w("只影响新订单。", "Applies to new orders only.")}
        </p>
      )}
    </Dialog>
  );
}

/** Marks a model that does not follow its supplier. */
function Own({ ppm }: { ppm: number }) {
  const w = useWords();
  return (
    <span className="ml-1.5 inline-block whitespace-nowrap rounded-md bg-sky-100 px-1.5 text-xs font-medium leading-5 tabular-nums text-sky-800">
      {w("单独", "Own")} × {multiple(ppm)}
    </span>
  );
}
function BadDiscount() {
  const w = useWords();
  return (
    <Alert status="warning">
      {w("请输入 0.000001 到 100，最多六位小数。", "Enter 0.000001 to 100, up to six decimals.")}
    </Alert>
  );
}

function ProductDialog({
  config,
  product,
  from,
  added,
  stage,
  close,
}: {
  config: Config;
  product?: Product;
  /** The supplier whose list was used, chosen for a new model. */
  from: string;
  /** Not saved yet, so it can still be removed. */
  added: boolean;
  stage: (change: Partial<Editable>) => void;
  close: () => void;
}) {
  const w = useWords();
  const [p, set] = React.useState<Omit<Product, "sources">>(product ?? { model: "", priceKey: "", enabled: true });
  // The discount as typed. An empty one follows the supplier.
  const [own, setOwn] = React.useState<Record<string, string>>(() =>
    Object.fromEntries(
      Object.entries(product?.sources ?? { [from]: null }).map(([id, ppm]) => [id, ppm === null ? "" : multiple(ppm)]),
    ),
  );
  const edit = (v: Partial<Product>) => set({ ...p, ...v });
  const invalid = Object.values(own).some((text) => text && !parseMultiple(text));
  const sources = Object.fromEntries(Object.entries(own).map(([id, text]) => [id, parseMultiple(text) ?? null]));
  const duplicate = !product && config.products.some((old) => old.model === p.model);
  const complete = !!p.model && !!p.priceKey && Object.keys(own).length > 0 && !duplicate;
  // Discounts do not change what is available, so typing one asks nothing.
  const apiRules = Object.fromEntries(Object.entries(p.apiRules ?? {}).filter(([id]) => id in own));
  const subject = JSON.stringify([p.model, p.priceKey, Object.keys(own).sort(), apiRules]);
  const [result, setResult] = React.useState<{ subject: string; items?: Preview[]; error?: string }>();
  React.useEffect(() => {
    if (!complete) return;
    const controller = new AbortController();
    const [model, priceKey, ids, rules] = JSON.parse(subject) as [string, string, string[], ApiRulesMap];
    const timer = setTimeout(() => {
      const probe = {
        model,
        priceKey,
        apiRules: rules,
        enabled: true,
        sources: Object.fromEntries(ids.map((id) => [id, null])),
      };
      previewOf(config, [probe], controller.signal).then(
        ({ items }) => {
          if (!controller.signal.aborted) setResult({ subject, items });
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
  }, [complete, config, subject]);
  const checked = complete && result?.subject === subject ? result : undefined;
  const price = checked?.items?.find((v) => !v.removed)?.price;
  const pausing =
    !!product?.enabled &&
    !!checked?.items &&
    checked.items.every((v) => v.removed) &&
    Object.keys(own).every((id) => id in product.sources);
  const next: Product = { ...p, sources, apiRules };
  const changed = !product || plain(next) !== plain(product);
  return (
    <Dialog
      title={product ? modelName(product.model) : w("添加模型", "Add model")}
      subtitle={product?.model}
      close={close}
      footer={
        <>
          {product && added ? (
            <Button
              className="h-11"
              variant="ghost"
              onPress={() => stage({ products: config.products.filter((old) => old.model !== product.model) })}
            >
              {w("移除", "Remove")}
            </Button>
          ) : null}
          <Button
            className="h-11"
            variant="primary"
            isDisabled={!complete || invalid || !changed || (p.enabled && !price && !pausing)}
            onPress={() =>
              stage({
                products: product
                  ? config.products.map((old) => (old.model === product.model ? next : old))
                  : [...config.products, next],
              })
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
            value={p.model}
            onChange={(e) => {
              const model = e.target.value.trim();
              edit({ model, ...(!p.priceKey || p.priceKey === p.model ? { priceKey: model } : {}) });
            }}
          />
        </label>
      )}
      <Choices
        label={w("状态", "Status")}
        items={[
          ["on", w("开放", "Published"), p.enabled, () => edit({ enabled: true })],
          ["off", w("不开放", "Draft"), !p.enabled, () => edit({ enabled: false })],
        ]}
      />
      <fieldset className="min-w-0">
        <legend className={"mb-1 " + muted}>
          {w("供应商与售价折扣，留空则跟随供应商", "Suppliers and discounts. Leave empty to follow the supplier")}
        </legend>
        <ul className="divide-y divide-slate-200 rounded-lg border border-slate-300">
          {Object.keys(config.suppliers)
            .filter(
              (id) =>
                (canLinkModel(config, id) && Object.keys(config.apiRules[id] ?? {}).length > 0) ||
                Object.hasOwn(product?.sources ?? {}, id),
            )
            .sort((a, b) => providerName(a, w).localeCompare(providerName(b, w)))
            .map((id) => {
              const on = id in own;
              const ppm = parseMultiple(own[id] ?? "") ?? config.suppliers[id];
              const row = checked?.items?.find((v) => v.supplier === id);
              const base = row?.price?.rates["standard/base"];
              return (
                <li key={id} className="grid gap-1 px-3 py-2">
                  <div className="flex min-h-9 items-center gap-2">
                    <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-sm font-medium">
                      <input
                        type="checkbox"
                        className="shrink-0"
                        checked={on}
                        onChange={() => {
                          const { [id]: _, ...rest } = own;
                          setOwn(on ? rest : { ...own, [id]: "" });
                        }}
                      />
                      <Provider id={id} />
                    </label>
                    {on ? (
                      <label className="flex items-center gap-1.5 text-sm text-slate-600">
                        ×
                        <input
                          className={field + " w-24 tabular-nums"}
                          inputMode="decimal"
                          aria-label={providerName(id, w) + " " + w("单独折扣", "own discount")}
                          aria-invalid={!!own[id] && !parseMultiple(own[id])}
                          placeholder={multiple(config.suppliers[id])}
                          value={own[id]}
                          onChange={(e) => setOwn({ ...own, [id]: e.target.value.trim() })}
                        />
                      </label>
                    ) : null}
                  </div>
                  {on && (
                    <div className="ml-6 grid gap-2">
                      <label className="flex items-center gap-2 text-xs">
                        <input
                          type="checkbox"
                          checked={!!apiRules[id]}
                          onChange={(e) => {
                            const next = { ...apiRules };
                            if (e.target.checked) next[id] = { ...config.apiRules[id] };
                            else delete next[id];
                            edit({ apiRules: next });
                          }}
                        />
                        {w("单独限制 API 和模型策略", "Limit APIs and model policies")} ·{" "}
                        {apiRules[id] ? w("单独设置", "Custom") : w("沿用供应商", "Inherited")}
                      </label>
                      {apiRules[id] && (
                        <ApiRules
                          max={config.apiRules[id] ?? {}}
                          value={apiRules[id]}
                          set={(v) => edit({ apiRules: { ...apiRules, [id]: v } })}
                        />
                      )}
                      {checked?.items
                        ?.filter((v) => v.supplier === id && !v.removed)
                        .map((v) => (
                          <span key={v.api} className={muted}>
                            {apiNames[v.api]} · {w("可接单池 / 已挂售 / 符合", "Ready pools / listed / eligible")}{" "}
                            {v.ready} / {v.authorized} / {v.potential}
                          </span>
                        ))}
                    </div>
                  )}
                  {on && row && base ? (
                    <dl className="grid grid-cols-2 gap-x-3 gap-y-1 pl-6 text-xs tabular-nums sm:grid-cols-3">
                      {[
                        [
                          w("买家价 输入 / 输出", "Buyer in / out"),
                          rate(base.input, ppm) + " / " + rate(base.output, ppm),
                        ],
                        [
                          w("卖家到手", "Seller net"),
                          rate(base.input, ppm, 10000 - config.commissionBps) +
                            " / " +
                            rate(base.output, ppm, 10000 - config.commissionBps),
                        ],
                        [
                          w(
                            "可接单池 / 挂售 / 时段外 / 符合（Share）",
                            "Ready pools / listed / outside hours / eligible Shares",
                          ),
                          [row.ready, row.authorized, row.outsideSchedule ?? 0, row.potential].join(" / "),
                        ],
                      ].map(([label, value]) => (
                        <div key={label} className="min-w-0">
                          <dt className="text-slate-600">{label}</dt>
                          <dd className="font-semibold text-slate-900">{value}</dd>
                        </div>
                      ))}
                    </dl>
                  ) : null}
                </li>
              );
            })}
        </ul>
      </fieldset>
      {invalid ? <BadDiscount /> : null}
      <label className="grid gap-1">
        <span className={muted}>{w("按哪个模型的官方价计费", "Charge the list price of")}</span>
        <input
          className={field}
          list="market-price-keys"
          value={p.priceKey}
          onChange={(e) => edit({ priceKey: e.target.value.trim() })}
        />
      </label>
      {duplicate ? (
        <Alert status="warning">
          {w("该模型已添加，请在原模型里勾选供应商。", "This model exists. Add the supplier there.")}
        </Alert>
      ) : null}
      {checked?.error ? <Alert status="danger">{checked.error}</Alert> : null}
      {price ? (
        <DetailRows>
          <DetailDisclosure
            icon={CircleDollarSign}
            title={w("官方价", "List price")}
            hint={w("含缓存和长上下文", "With cache and long context")}
          >
            <Tariff price={price} ppm={1000000} />
          </DetailDisclosure>
        </DetailRows>
      ) : checked?.items ? (
        <Alert status="warning">
          {w("没有可用的官方价，只能存为不开放。", "No list price. It can only be saved as a draft.")}
        </Alert>
      ) : null}
    </Dialog>
  );
}

function Choices({ label, items }: { label: string; items: [string, React.ReactNode, boolean, () => void][] }) {
  const id = React.useId();
  return (
    <div role="group" aria-labelledby={id} className="grid gap-1">
      <span id={id} className={muted}>
        {label}
      </span>
      <div className="flex flex-wrap gap-1.5">
        {items.map(([key, text, on, choose]) => (
          <button key={key} type="button" aria-pressed={on} className={tab(on)} onClick={choose}>
            {text}
          </button>
        ))}
      </div>
    </div>
  );
}
