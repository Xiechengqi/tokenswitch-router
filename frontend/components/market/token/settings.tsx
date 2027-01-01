"use client";
/* Market settings for the Router owner. Price and model edits collect in a draft
 * and are saved together: every save asks for the login password, and the Router
 * accepts only ten of those in 15 minutes. Turning the market on or off is
 * saved at once and leaves the draft alone. */
import { apiNames, apiIds } from "./endpoints";
import { apiGap, supplierApiDraft, supplierChoices, supplierApis, unavailableReason } from "./suppliers";
import { CustomSources } from "./custom-sources";
import { ProductDialog } from "./product-dialog";
import { unlistedSummary, type Suggestions } from "./suggest";
import { SuggestDialog } from "./suggest-dialog";
import { priceBadge, priceError, type DiscountDraft } from "./pricing";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiRules, BadDiscount, Discount, Own } from "./settings-parts";
import { CUSTOM, DEFAULT_PPM, sameOffer, withApis } from "./settings-edit";
import {
  previewOf,
  type Config,
  type Decision,
  type Editable,
  type Preview,
  type SellerImpact,
  type SettingsDraft,
} from "./settings-draft";
export type { SettingsDraft } from "./settings-draft";
import { diffOf, sellerImpactText, type Change, type Edit } from "./settings-diff";
import * as React from "react";
import Link from "next/link";
import { Alert, Button } from "@heroui/react";
import { ArrowRight, Globe, ListTree, Percent, Plus, Power } from "lucide-react";
import { DetailDisclosure, DetailRow, DetailRows } from "@/components/common/detail-rows";
import { useBarHeight } from "@/components/layout/app-bars";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import {
  api,
  CopyValue,
  Dialog,
  Empty,
  field,
  heading,
  modelName,
  muted,
  OfficialPriceLine,
  Provider,
  providerName,
  rate,
  useAction,
  useData,
  useWords,
  type Api,
  type Product,
} from "./common";

type Editing = "open" | "save" | "suggest" | { supplier?: string } | { product?: Product; from: string };

const receives = (config: Config, p: Product, id: string) =>
  config.apiRules[id]?.some((a) => p.apiRules?.[id]?.includes(a) ?? true) ?? false;

export function TokenMarketSettings({
  onChanged,
  draft,
  setDraft,
  initialSuggest,
}: {
  onChanged?: () => void;
  draft?: SettingsDraft;
  setDraft: (draft?: SettingsDraft) => void;
  initialSuggest: boolean;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const saveBar = useBarHeight("--page-header-h");
  const [version, refresh] = React.useReducer((n) => n + 1, 0);
  const { data: stored, error } = useData<Config>("admin/settings", version);
  const suggestions = useData<Suggestions>(stored ? "admin/suggestions" : null, version);
  const trials = useAction();
  React.useEffect(() => {
    if (stored && window.location.hash === "#tm-products")
      document.getElementById("tm-products")?.scrollIntoView({ block: "start" });
  }, [stored]);
  // What the page shows: the saved settings with the unsaved edits on top.
  const data = React.useMemo(
    () =>
      stored && {
        ...stored,
        ...(draft ? { apiRules: draft.apiRules, suppliers: draft.suppliers, products: draft.products } : {}),
      },
    [stored, draft],
  );
  const [saved, setSaved] = React.useState<"first" | "saved">();
  const [editing, edit] = React.useState<Editing | undefined>(initialSuggest ? "suggest" : undefined);
  const summary = data && suggestions.data?.revision === data.revision && !suggestions.error && !suggestions.loading
    ? unlistedSummary(w, data, suggestions.data.suppliers)
    : undefined;
  const [supply, setSupply] = React.useState<{
    items: Preview[];
    error?: string;
    priceStamp?: string;
    affectedKeys?: number;
    sellerImpact?: SellerImpact;
    readyPools?: number;
    loading?: boolean;
  }>({ items: [] });
  React.useEffect(() => {
    if (!data || (!draft && !data.products.length)) {
      setSupply({ items: [] });
      return;
    }
    // The last figures stay on screen. Saving waits for the new price stamp.
    setSupply((old) => ({ items: old.items, loading: true }));
    const controller = new AbortController();
    previewOf(data, data.products, controller.signal, draft?.verifications).then(
      (result) => {
        if (!controller.signal.aborted) setSupply(result);
      },
      (e: Error) => {
        if (!controller.signal.aborted) setSupply({ items: [], error: priceError(w, e) });
      },
    );
    return () => controller.abort();
  }, [data]);
  const open = (next: Editing) => {
    setSaved(undefined);
    edit(next);
  };
  const canOpen = stored?.products.some((p) => p.enabled && Object.keys(p.sources).some((id) => receives(stored, p, id)));
  const switchButton = (
    <Button size="sm" className="h-9" variant="outline" isDisabled={!stored?.enabled && !canOpen} onPress={() => open("open")}>
      {stored?.enabled ? w("停止接单", "Turn off") : w("开放接单", "Turn on")}
    </Button>
  );
  const problem = error || supply.error;
  const suppliers = Object.keys(data?.suppliers ?? {})
    .filter((id) => id !== CUSTOM)
    .sort((a, b) => providerName(a, w).localeCompare(providerName(b, w)));
  const modelCount = data?.products.filter((p) => Object.keys(p.sources).some((id) => id !== CUSTOM)).length;
  const unsaved = (p: Product, id: string) =>
    !sameOffer(
      stored?.products.find((v) => v.model === p.model),
      p,
      id,
    );
  const changes = data && stored ? diffOf(stored, data) : [];
  const repriced = changes.filter((c) => c.kind === "supplier").map((c) => c.id);
  const stage = (change: Partial<Editable>) => {
    if (!data || !stored) return;
    const next = {
      apiRules: data.apiRules,
      suppliers: data.suppliers,
      products: data.products,
      verifications: draft?.verifications,
      ...change,
    };
    const same = !next.verifications?.length && !diffOf(stored, next).length;
    setDraft(same ? undefined : { ...next, base: draft?.base ?? stored.revision });
    edit(undefined);
  };
  const group = (id: string) =>
    data && (
      <SupplierGroup
        key={id}
        id={id}
        config={data}
        repriced={repriced.includes(id)}
        unsaved={unsaved}
        supply={supply.items.filter((v) => v.supplier === id)}
        loading={!!supply.loading}
        edit={open}
        stage={stage}
      />
    );
  return (
    <div className="grid min-w-0 gap-5">
      {problem ? <Alert status="danger" className="[overflow-wrap:anywhere]">{problem}</Alert> : null}
      {saved && (
        <Alert status="success">
          <div className="flex flex-wrap items-center gap-3">
            {w("设置已保存", "Settings saved")}
            {saved === "first" && !stored?.enabled && canOpen && switchButton}
          </div>
        </Alert>
      )}
      {data && stored ? (
        <>
          {draft ? (
            <div ref={saveBar} className="sticky top-[var(--app-header-h,0px)] z-10 flex flex-wrap items-center gap-2 rounded-xl border border-amber-300 bg-amber-50 px-4 py-2.5">
              <span className="min-w-0 flex-1 text-sm font-medium text-amber-900">
                {changes.length + (draft.verifications?.length ?? 0)} {w("项修改未保存", "unsaved changes")}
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
          {trials.error && <Alert status="danger">{trials.error}</Alert>}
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
                    ? t("market.token.emailTaken")
                    : !stored.enabled && !canOpen
                      ? draft?.products.length
                        ? w("先保存修改", "Save your changes first")
                        : w("先添加至少一个模型", "Add at least one model first")
                      : undefined
                }
                action={switchButton}
              />
              {stored.trialStats && (
                <DetailRow
                  icon={Power}
                  title={w("新买家免费试用", "Free trials for new buyers")}
                  hint={w(
                    `最近7天试用${stored.trialStats.buyers}人、${stored.trialStats.orders}单，其中${stored.trialStats.converted}人后来付费`,
                    `Last 7 days · ${stored.trialStats.buyers} buyers, ${stored.trialStats.orders} trials, ${stored.trialStats.converted} later paid`,
                  )}
                  action={
                    <Button
                      size="sm"
                      variant="outline"
                      className="h-9"
                      aria-pressed={!!stored.trialsEnabled}
                      isDisabled={trials.busy}
                      onPress={() => trials.run(async () => {
                        const { revision } = await api<{ revision: number }>("admin/settings/trials", "PUT", {
                          enabled: !stored.trialsEnabled, revision: stored.revision,
                        });
                        if (draft?.base === stored.revision) setDraft({ ...draft, base: revision });
                        refresh();
                        onChanged?.();
                      })}
                    >
                      {stored.trialsEnabled ? w("关闭试用", "Turn trials off") : w("开启试用", "Turn trials on")}
                    </Button>
                  }
                />
              )}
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
              <div className="min-w-0 flex-1 basis-full sm:basis-64">
                <h3 id="tm-products" className={heading}>
                  {w("模型与售价", "Models and prices")}
                  {modelCount ? (
                    <span className="ml-1.5 tabular-nums text-slate-400">{modelCount}</span>
                  ) : null}
                </h3>
                {summary && <p className={muted + " tabular-nums [overflow-wrap:anywhere]"}>{summary}</p>}
              </div>
              <Button
                size="sm"
                className="ml-auto h-9 shrink-0"
                variant={suppliers.length ? "outline" : "primary"}
                onPress={() => open("suggest")}
              >
                <Plus className="size-4" />
                {w("从在线 Share 添加", "Add from online Shares")}
              </Button>
              <Button
                size="sm"
                className="h-9 shrink-0"
                variant="outline"
                isDisabled={suppliers.length >= 50}
                onPress={() => open({ supplier: undefined })}
              >
                <Plus className="size-4" />
                {w("添加供应商", "Add supplier")}
              </Button>
            </div>
            {suppliers.length ? suppliers.map(group) : <Empty>{w("还没有供应商", "No suppliers yet")}</Empty>}
          </section>
          <CustomSources
            config={data}
            preview={supply.items}
            decisions={draft?.verifications ?? []}
            version={version}
            stage={stage}
            refresh={refresh}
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
          >
            {CUSTOM in data.suppliers ? group(CUSTOM) : null}
          </CustomSources>
          {editing === "suggest" ? (
            <SuggestDialog config={data} suggestions={suggestions} preview={supply.items} stage={stage} close={() => edit(undefined)} />
          ) : typeof editing === "object" && "supplier" in editing ? (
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
              loading={!!supply.loading}
              priceStamp={supply.priceStamp}
              affectedKeys={supply.affectedKeys}
              sellerImpact={supply.sellerImpact}
              readyPools={supply.readyPools}
              close={() => edit(undefined)}
              done={() => {
                // The switch moved the revision on; the draft was made by the same person.
                if (editing === "save") setDraft(undefined);
                else if (draft?.base === stored.revision) setDraft({ ...draft, base: draft.base + 1 });
                edit(undefined);
                setSaved(editing === "save" && !stored.enabled && !canOpen ? "first" : "saved");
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

/** Model, price, supply, edit. A phone labels each value instead. */
const COLUMNS = "items-center gap-x-4 md:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_minmax(0,1fr)_3.5rem]";

function Unsaved() {
  const w = useWords();
  return <StatusChip tone="warn">{w("未保存", "Unsaved")}</StatusChip>;
}

/** One supplier: its default discount, and every model it may serve. */
function SupplierGroup({
  id,
  config,
  repriced,
  unsaved,
  supply,
  loading,
  edit,
  stage,
}: {
  id: string;
  config: Config;
  repriced: boolean;
  unsaved: (p: Product, id: string) => boolean;
  supply: Preview[];
  loading: boolean;
  edit: (next: Editing) => void;
  stage: (change: Partial<Editable>) => void;
}) {
  const w = useWords();
  const products = config.products.filter((p) => id in p.sources);
  const { max, missing, enableAll } = supplierApiDraft(config, id);
  const supportsOrders = max.length > 0;
  return (
    <section
      aria-label={providerName(id, w)}
      className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white"
    >
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-slate-200 bg-slate-50 px-4 py-3">
        <h4 className="flex min-w-0 flex-1 basis-60 flex-wrap items-center gap-x-3 gap-y-1 text-sm font-semibold text-slate-900">
          {id === CUSTOM ? w("模型与售价", "Models and prices") : <Provider id={id} />}
          <span className="whitespace-nowrap font-medium tabular-nums text-slate-700">
            {priceBadge(config.suppliers[id], w)}
          </span>
          {apiIds
            .filter((a) => config.apiRules[id]?.includes(a))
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
              isDisabled={config.products.length >= 100 || !config.apiRules[id]?.length}
              onPress={() => edit({ product: undefined, from: id })}
            >
              <Plus className="size-4" />
              {w("添加模型", "Add model")}
            </Button>
          )}
          <Button size="sm" className="h-9" variant="outline" onPress={() => edit({ supplier: id })}>
            {id === CUSTOM ? w("默认折扣", "Default discount") : w("编辑供应商", "Edit supplier")}
          </Button>
        </div>
      </header>
      {missing.length > 0 && (
        <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-slate-200 px-4 py-2">
          <p className="min-w-0 flex-1 basis-60 text-sm text-slate-700 [overflow-wrap:anywhere]">
            {apiGap(missing, w)}
          </p>
          <Button size="sm" variant="outline" className="ml-auto h-9 shrink-0 focus-visible:outline-offset-[-2px]" onPress={() => stage(enableAll)}>
            {w("全部开放", "Enable all")}
          </Button>
        </div>
      )}
      {products.length ? (
        <div
          aria-hidden
          className={"hidden border-b border-slate-200 px-4 py-2 text-xs text-slate-500 md:grid " + COLUMNS}
        >
          <span>{w("模型", "Model")}</span>
          <span>{w("买家价 输入 / 输出", "Buyer price in / out")}</span>
          <span>{w("可用 / 已挂售供给", "Available / listed supply")}</span>
          <span />
        </div>
      ) : null}
      {products.length ? (
        <ul className="divide-y divide-slate-200">
          {products.map((p) => (
            <ProductRow
              key={p.model}
              product={p}
              own={p.sources[id]}
              ppm={p.sources[id] ?? config.suppliers[id]}
              unsaved={unsaved(p, id)}
              preview={supply.filter((v) => v.supplier === id && v.model === p.model && !v.removed)}
              loading={loading}
              receives={receives(config, p, id)}
              edit={() => edit({ product: p, from: id })}
            />
          ))}
        </ul>
      ) : (
        <p className="px-4 py-5 text-center text-sm text-slate-500">
          {supportsOrders
            ? config.apiRules[id]?.length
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
  loading,
  receives,
  edit,
}: {
  product: Product;
  /** This model's own coefficient, or null when it follows the supplier. */
  own: number | null;
  ppm: number;
  unsaved: boolean;
  preview: Preview[];
  loading: boolean;
  /** Whether any API accepts orders for this pair. */
  receives: boolean;
  edit: () => void;
}) {
  const w = useWords();
  const base = preview[0]?.price?.rates["standard/base"];
  const cell = "text-sm font-semibold tabular-nums text-slate-900";
  const supplied = preview.filter((v) => v.authorized || v.potential);
  return (
    <li className={"grid min-w-0 grid-cols-[minmax(0,1fr)_auto] gap-y-3 px-4 py-3 " + COLUMNS}>
      <div className="grid min-w-0 gap-0.5">
        <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-semibold text-slate-900">
          <span className="min-w-0 break-all">{modelName(p.model)}</span>
          <StatusChip tone={!p.enabled ? "idle" : receives ? "ok" : "warn"}>
            {!p.enabled ? w("未开放", "Draft") : receives ? w("已开放", "Published") : w("未选 API", "No API selected")}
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
          <div className={"md:sr-only " + muted}>{w("买家价 输入 / 输出", "Buyer price in / out")}</div>
          {preview.length && !base ? (
            <div className="text-sm font-medium text-amber-800">{w("缺少官方价", "No list price")}</div>
          ) : (
            <div className={cell + " [overflow-wrap:anywhere]"}>{base ? rate(base.input, ppm) + " / " + rate(base.output, ppm) : "—"}</div>
          )}
        </div>
        <div className="min-w-0">
          <div className={"md:sr-only " + muted}>{w("可用 / 已挂售供给", "Available / listed supply")}</div>
          {supplied.length ? (
            supplied.map((v) => (
              <div key={v.api} className={cell}>
                {apiNames[v.api]} · {v.ready} / {v.authorized}
              </div>
            ))
          ) : (
            <span className={muted}>
              {preview.length ? w("暂无供给", "No supply") : loading ? w("核对中…", "Checking…") : "—"}
            </span>
          )}
        </div>
      </div>
      {preview[0]?.officialChange && (
        <div className="col-span-full min-w-0 md:order-last">
          <OfficialPriceLine change={preview[0].officialChange} />
        </div>
      )}
    </li>
  );
}

/** Saves the draft, or turns the market on or off when there is none. */
function SaveDialog({
  stored,
  draft,
  changes,
  preview,
  loading,
  priceStamp,
  affectedKeys,
  sellerImpact,
  readyPools,
  close,
  done,
}: {
  stored: Config;
  draft?: SettingsDraft;
  changes: Change[];
  preview: Preview[];
  loading: boolean;
  priceStamp?: string;
  affectedKeys?: number;
  sellerImpact?: SellerImpact;
  readyPools?: number;
  close: () => void;
  done: () => void;
}) {
  const w = useWords();
  const { run, busy, error } = useAction();
  const { t } = useLocaleText();
  const [rights, setRights] = React.useState(false);
  const [acceptPause, setAcceptPause] = React.useState(false);
  const sellerNotice = draft && sellerImpactText(w, sellerImpact);
  const paused = preview.filter(
    (p) =>
      p.removed &&
      stored.products.some((old) => old.enabled && old.model === p.model && p.supplier in old.sources) &&
      !preview.some((v) => !v.removed && v.model === p.model && v.supplier === p.supplier),
  );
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
        <ChangeList changes={changes} verifications={draft.verifications ?? []} />
      ) : (
        <p>
          {!enabled && <>{t("market.token.stopRequests")}{" "}</>}
          {enabled
            ? w("买家可以立即下单，原有挂售会重新检查资格。", "Buyers can order at once. Listings are checked again.")
            : w(
                "在途订单、退款和到账照常处理，挂售授权保留。",
                "Active orders, refunds and payouts continue. Listings are kept.",
              )}
        </p>
      )}
      {draft && !priceStamp ? (
        <p role="status" className={muted}>
          {loading
            ? w("正在核对影响…", "Checking the impact…")
            : w("无法核对影响，请关闭后重试。", "The impact is unknown. Close and retry.")}
        </p>
      ) : null}
      {draft && !!affectedKeys && (
        <Alert status="warning">
          {affectedKeys} {w("把有效 Key 会失去部分可调用范围。在用的买家会收到通知。", "active keys lose access to some offers. Buyers using them will be notified.")}
        </Alert>
      )}
      {sellerNotice && <Alert status="warning">{sellerNotice}</Alert>}
      {draft && !!paused.length && (
        <label className="flex items-start gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs leading-5 text-amber-900">
          <input
            className="mt-0.5"
            type="checkbox"
            checked={acceptPause}
            onChange={(e) => setAcceptPause(e.target.checked)}
          />
          <span>
            {w("确认暂停接单", "Pause orders for")} ·{" "}
            <b className="font-semibold">
              {[...new Set(paused.map((p) => providerName(p.supplier, w) + " / " + p.model))].join(", ")}
            </b>
          </span>
        </label>
      )}
      {draft && priceStamp ? <Impact preview={preview} readyPools={readyPools ?? 0} /> : null}
      {confirm ? (
        <label className="flex items-start gap-2 rounded-lg border border-slate-300 px-3 py-2.5 text-xs leading-5">
          <input className="mt-0.5" type="checkbox" checked={rights} onChange={(e) => setRights(e.target.checked)} />
          {w("我已核实开放的来源允许对外提供付费服务", "I verified that the published sources permit paid resupply")}
        </label>
      ) : null}
      {error ? <Alert status="danger" className="[overflow-wrap:anywhere]">{error}</Alert> : null}
    </Dialog>
  );
}

/** What a save changes, as old and new values. */
function ChangeList({ changes, verifications }: { changes: Change[]; verifications: Decision[] }) {
  const w = useWords();
  const discount = (v?: number | null) =>
    v === undefined ? undefined : v === null ? w("跟随供应商", "Supplier’s") : priceBadge(v, w);
  const status = (v?: boolean) => (v === undefined ? undefined : v ? w("开放", "Published") : w("不开放", "Draft"));
  const describe = (e: Edit): [React.ReactNode, string | undefined, string | undefined] => {
    const of = "supplier" in e && e.supplier ? <Provider id={e.supplier} /> : null;
    switch (e.what) {
      case "discount":
        return [of ?? w("售价折扣", "Discount"), discount(e.from), discount(e.to)];
      case "api":
        return [
          <>
            {of} {apiNames[e.api]}
          </>,
          e.on ? undefined : w("接收", "Accepted"),
          e.on ? w("接收", "Accepted") : undefined,
        ];
      case "rules": {
        const names = [w("跟随供应商", "Supplier’s"), w("单独选择", "Own")];
        return [
          <>
            {of} {w("接收的 API", "Accepted APIs")}
          </>,
          names[Number(!e.own)],
          names[Number(e.own)],
        ];
      }
      case "status":
        return [w("状态", "Status"), status(e.from), status(e.to)];
      case "priceKey":
        return [w("计价模型", "Priced as"), e.from, e.to];
    }
  };
  const line = "flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs";
  return (
    <ul className="divide-y divide-slate-200 rounded-xl border border-slate-300">
      {changes.map((c) => (
        <li key={c.kind + c.id} className="grid min-w-0 gap-1.5 px-3 py-2.5">
          <strong className="min-w-0 break-all text-sm font-semibold">
            {c.kind === "supplier" ? <Provider id={c.id} /> : modelName(c.id)}
          </strong>
          {c.edits.map((e, i) => {
            const [label, from, to] = describe(e);
            return (
              <div key={i} className={line}>
                <span className="flex min-w-0 items-center gap-1 text-slate-600">{label}</span>
                <span className="ml-auto flex items-center gap-1.5 tabular-nums">
                  {from !== undefined ? <s className="text-slate-500">{from}</s> : null}
                  {from !== undefined && to !== undefined ? (
                    <ArrowRight aria-label={w("改为", "to")} className="size-3 text-slate-400" />
                  ) : null}
                  {to === undefined ? (
                    <b className="font-semibold text-rose-700">
                      {e.what === "api" ? w("停止", "Stopped") : w("移除", "Removed")}
                    </b>
                  ) : (
                    <b className={"font-semibold " + (from === undefined ? "text-emerald-700" : "text-slate-900")}>
                      {from === undefined ? "+ " : ""}
                      {to}
                    </b>
                  )}
                </span>
              </div>
            );
          })}
        </li>
      ))}
      {verifications.map((v) => (
        <li key={v.shareId} className="grid min-w-0 gap-1 break-all px-3 py-2.5">
          <strong className="text-sm font-semibold">
            {w("核验来源", "Verify")} · {v.shareId}
          </strong>
          <span className={muted}>
            {v.models.join(" · ")} · {w("至", "until")} {new Date(v.expiresMs).toLocaleDateString()}
          </span>
          <span className={muted}>{v.explanation}</span>
        </li>
      ))}
    </ul>
  );
}

/** Supply before and after a save. Closed by default: most saves only change a price. */
function Impact({ preview, readyPools }: { preview: Preview[]; readyPools: number }) {
  const w = useWords();
  const reasons: Record<string, string> = {
    disabled: w("入口未开", "API disabled"),
    fixed: w("固定目标不符", "Fixed target differs"),
    catalog: w("目录未确认或拒绝", "Catalog missing or denied"),
    filtered: w("模型受限", "Filtered"),
    unlisted: w("尚未挂售", "Not listed"),
    temporary: w("暂不可用", "Temporarily unavailable"),
  };
  const moved = preview.filter((p) => p.impact?.lost || p.impact?.added || p.removed).length;
  return (
    <DetailRows>
      <DetailDisclosure
        icon={ListTree}
        title={w("可接单池", "Ready pools") + " · " + readyPools}
        hint={
          moved
            ? moved + w(" 个商品的供给有变化", " offers gain or lose supply")
            : w("供给不变，只影响新订单", "Supply stays the same. New orders only")
        }
      >
        <ul className="divide-y divide-slate-200 text-xs leading-5">
          {preview.map((p) => (
            <li key={p.supplier + "/" + p.model + "/" + p.api} className="grid gap-0.5 py-2">
              <div className="flex min-w-0 flex-wrap items-center gap-x-2">
                <Provider id={p.supplier} logoOnly />
                <span className="min-w-0 break-all font-medium text-slate-900">{p.model}</span>
                <span className="text-slate-600">{apiNames[p.api]}</span>
                <span className="ml-auto font-semibold tabular-nums text-slate-900">
                  {p.impact?.beforeReady ?? 0} → {p.removed ? 0 : (p.actualReady ?? p.ready)}
                </span>
              </div>
              <div className="text-slate-600">
                {[
                  p.removed && w("移除来源", "Source removed"),
                  p.impact?.lost && w("减少 ", "Loses ") + p.impact.lost + " Share",
                  p.impact?.added && w("新增 ", "Gains ") + p.impact.added + " Share",
                  !p.removed && w("已挂售 / 符合 ", "Listed / eligible ") + p.authorized + " / " + p.potential,
                  ...(p.removed ? [] : Object.entries(p.blocked ?? {}).map(([id, n]) => (reasons[id] ?? id) + " " + n)),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </div>
            </li>
          ))}
        </ul>
      </DetailDisclosure>
    </DetailRows>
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
  const { max, selected: defaults } = supplierApiDraft(config, chosen);
  const supportsOrders = max.length > 0;
  const [rules, setRules] = React.useState<Record<string, Api[]>>({});
  const apis = rules[chosen] ?? defaults;
  const saved = config.suppliers[chosen];
  const [discount, setDiscount] = React.useState<DiscountDraft>({ ppm: saved ?? DEFAULT_PPM });
  const { ppm } = discount;
  const products = config.products.filter((p) => chosen in p.sources);
  const rows = products.flatMap((p) => {
    const base = supply.find((v) => v.model === p.model && v.supplier === chosen)?.price?.rates["standard/base"];
    return base ? [{ p, base }] : [];
  });
  return (
    <Dialog
      title={id ? providerName(id, w) : w("添加供应商", "Add supplier")}
      subtitle={id ? w("默认售价折扣和接收的 API", "Default discount and accepted APIs") : undefined}
      dirty={!!selected || ppm !== (saved ?? DEFAULT_PPM) || !!rules[chosen]}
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
              (!published && (!supportsOrders || !apis.length)) ||
              (ppm === saved && JSON.stringify(apis) === JSON.stringify(config.apiRules[chosen] ?? []))
            }
            onPress={() =>
              stage({
                suppliers: { ...config.suppliers, [chosen]: ppm! },
                apiRules: { ...config.apiRules, [chosen]: apis },
                products: withApis(config.products, chosen, apis),
              })
            }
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
              const name = providerName(key, w);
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
        <span className={muted}>{w("售价折扣", "Discount")}</span>
        <Discount label={w("售价折扣", "Discount")} value={discount} set={setDiscount} autoFocus={!!id} />
      </label>
      {supportsOrders && <ApiRules max={max} value={apis} set={(v) => setRules({ ...rules, [chosen]: v })} />}
      {chosen && !supportsOrders && <p className={muted}>{unavailableReason(config, chosen, w)}</p>}
      {!ppm ? (
        <BadDiscount />
      ) : rows.length ? (
        <table className="w-full text-left text-xs leading-6 tabular-nums [overflow-wrap:anywhere]">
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
    </Dialog>
  );
}
