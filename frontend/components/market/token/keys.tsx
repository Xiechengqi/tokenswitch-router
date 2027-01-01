"use client";

import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import { AccountNotice } from "../account-notice";
import { linkedItem, useMissing } from "../personal-link";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { CirclePause, KeyRound, Plus, RefreshCw, SlidersHorizontal, Trash2 } from "lucide-react";
import { DetailDisclosure, DetailRow, DetailRows } from "@/components/common/detail-rows";
import { CompactSelect } from "@/components/common/compact-select";
import { InfoHint } from "@/components/common/info-hint";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { QuotaMeter, StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import { parseNonNegativeUsdMinor } from "@/lib/market-wallet-money";
import { replaceCurrentSearch } from "@/lib/url-search";
import { apiIds } from "./endpoints";
import { modelGroups, offerStatus } from "./model-groups";
import { firstApi } from "./setup";
import { keySearch, searchRange } from "./search";
import { SearchToggle } from "./search-toggle";
import { SetupGuide } from "./setup-guide";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { shareDailyHref } from "@/lib/dashboard-nav";
import { KeyConsent } from "./trial";
import { allowsOffer, fallbackPrices, priceBadge, scopeTags, type DiscountDraft, type ScopeTag } from "./pricing";
import { Discount, discountError } from "./settings-parts";
import { keyExhaustedText, priceNote, stateText } from "./spend-copy";
import {
  api,
  CopyValue,
  date,
  Dialog,
  Empty,
  field,
  heading,
  LowBalance,
  modelName,
  money,
  money2,
  muted,
  Provider,
  providerName,
  rate,
  suppliersOf,
  tab,
  useAction,
  useData,
  useWords,
  type Api,
  type Catalog,
  type KeyInfo,
  type KeyRules,
  type KeyScope,
  type KeyState,
  type Model,
  type Spend,
  type Words,
} from "./common";

const CENT = 86_400;
const DAY = 86_400_000;
const TONES: Record<KeyState, RentalTone> = {
  active: "ok",
  price_blocked: "warn",
  paused: "idle",
  expired: "warn",
  exhausted: "warn",
  invalid: "danger",
};
function periodText(w: Words, period: KeyRules["limitPeriod"]) {
  return { day: w("每天", "daily"), month: w("每月", "monthly"), total: w("累计", "in total") }[period];
}
/** The saved rules, for a change that is not about them. */
const rulesOf = (k: KeyInfo): KeyRules => ({
  label: k.label,
  allowWebSearch: keySearch(k),
  fallbackModel: k.fallbackModel,
  scope: k.scope,
  maxCoefficientPpm: k.maxCoefficientPpm ?? null,
  limitUnits: k.limitUnits == null ? null : Number(k.limitUnits),
  limitPeriod: k.limitPeriod,
  expiresMs: k.expiresMs,
});

type IssuedKey = { id: string; key: string };
export type KeyAccess = {
  allowWebSearch?: boolean;
  id: string;
  label: string;
  scope: KeyScope | null;
  maxCoefficientPpm?: number | null;
  initialKey?: string;
};

const capText = (ppm: number | null | undefined, w: Words) =>
  ppm == null ? w("不限价", "No price cap") : w("最高价格 ", "Price cap · ") + priceBadge(ppm, w);

const KEY_LIMIT = 20;

export function ModelConnection({
  offer,
  catalog,
  close,
  manage,
}: {
  offer: Model;
  catalog: Catalog;
  close: () => void;
  manage: () => void;
}) {
  const w = useWords();
  const [step, setStep] = React.useState<"choose" | "new" | KeyAccess>("choose");
  const [revision, reload] = React.useReducer((n) => n + 1, 0);
  const keys = useData<{ items: KeyInfo[] }>("me/keys", revision);
  const title = modelName(offer.model);
  const current = catalog.models.find(
    (m) => m.supplier === offer.supplier && m.model === offer.model && m.api === offer.api,
  );
  if (typeof step !== "string")
    return <KeyDialog access={step} catalog={catalog} offer={offer} close={close} manage={manage} />;
  if (!keys.data)
    return (
      <Dialog title={title} close={close}>
        {keys.error ? (
          <>
            <Alert status="danger">{keys.error}</Alert>
            <Button variant="outline" className="h-9" onPress={reload}>
              {w("重试", "Retry")}
            </Button>
          </>
        ) : (
          <p role="status" className={muted}>
            {w("正在查找可用的 Key…", "Checking your API keys…")}
          </p>
        )}
      </Dialog>
    );
  const authorized = keys.data.items.filter(
    (k) => !k.subscriptionId && k.state === "active" && allowsOffer(offer, k.scope, k.maxCoefficientPpm),
  );
  const matches = authorized.filter(
    (k) =>
      k.limitUnits === null ||
      BigInt(k.limitUnits) - BigInt(k.spentUnits) - BigInt(k.heldUnits) >= BigInt(catalog.minimumUnits),
  );
  const held = matches.length < authorized.length;
  const full = keys.data.items.length >= KEY_LIMIT;
  const changed = !current?.price || current.quote !== offer.quote || current.coefficientPpm !== offer.coefficientPpm;
  if (!full && (step === "new" || !authorized.length))
    return (
      <Editor
        catalog={catalog}
        offer={offer}
        changed={changed}
        close={close}
        done={(issued) => issued && setStep(issued)}
      />
    );
  return (
    <Dialog
      title={title}
      subtitle={<Provider id={offer.supplier} />}
      close={close}
      footer={
        <Button
          variant="primary"
          className="h-11"
          onPress={full ? manage : () => setStep("new")}
          isDisabled={!full && changed}
        >
          {!full && <Plus className="size-4" />}
          {full ? w("管理 Key", "Manage keys") : w("创建专用 Key", "Create a dedicated key")}
        </Button>
      }
    >
      <SellerRequestNotice />
      {changed ? (
        <OfferChanged />
      ) : matches.length ? (
        <>
          <p className={muted}>
            {w(
              "可直接复用以下 Key。原有授权和限价不变。",
              "Reuse a key below without changing its scope or price cap.",
            )}
          </p>
          <ul className="divide-y divide-slate-200 rounded-xl border border-slate-300">
            {matches.map((k) => (
              <li key={k.id} className="flex items-center gap-3 p-3">
                <div className="min-w-0 flex-1">
                  <h4 className="font-medium [overflow-wrap:anywhere]">{k.label}</h4>
                  <span className={muted}>
                    …{k.suffix} ·{" "}
                    {capText(k.maxCoefficientPpm, w)}
                  </span>
                  {catalog.models.some(
                    (m) =>
                      m.model === offer.model &&
                      m.supplier !== offer.supplier &&
                      allowsOffer(m, k.scope, k.maxCoefficientPpm),
                  ) && (
                    <p className="text-xs leading-5 text-amber-800">
                      {w(
                        "也可能由其他供应商接单，按实际接单价收费。",
                        "Other suppliers may serve this model at their own rates.",
                      )}
                    </p>
                  )}
                </div>
                <Button variant="outline" size="sm" className="h-9" onPress={() => setStep(k)}>
                  {w("查看", "View")}
                </Button>
              </li>
            ))}
          </ul>
        </>
      ) : null}
      {held && (
        <Alert status="warning">
          {w(
            "在途请求占用了部分 Key 的额度，结算后可重新查看。",
            "Pending requests have reserved some keys’ limits. Check again after settlement.",
          )}
        </Alert>
      )}
      {full && <Alert status="warning">{limitMessage(w)}</Alert>}
    </Dialog>
  );
}

function limitMessage(w: Words) {
  return w(
    `已达到 ${KEY_LIMIT} 个 Key 的上限。可调整已有 Key 的授权范围，或撤销不用的 Key。`,
    `You have ${KEY_LIMIT} keys. Edit an existing key’s scope or revoke an unused key.`,
  );
}

function OfferChanged() {
  const w = useWords();
  return (
    <Alert status="warning">
      {w("此报价已变化，请返回广场重新选择。", "This offer changed. Go back to Models and select it again.")}
    </Alert>
  );
}

type BuyerLimits = { perMinute: number; parallel: number };

export function AccountLimits({ limits, w }: { limits?: BuyerLimits; w: Words }) {
  if (!limits) return null;
  const { perMinute, parallel } = limits;
  return (
    <p className={muted}>
      {w(
        `每个账号每分钟最多 ${perMinute} 个请求、同时 ${parallel} 个，超出的会先排队。`,
        `Each account can send up to ${perMinute} requests a minute, ${parallel} at a time. Extra requests wait in line.`,
      )}
    </p>
  );
}

export function Keys({
  catalog,
  pause,
  warn,
  spend,
  version,
  refresh,
  openUsage,
}: {
  catalog: Catalog;
  pause?: { text: string; keyLabel: string };
  warn: boolean;
  spend?: Spend;
  version: number;
  refresh: () => void;
  openUsage: (id: string) => void;
}) {
  const w = useWords();
  const keys = useData<{ items: KeyInfo[]; nowMs: number; limits?: BuyerLimits }>("me/keys", version, 30000);
  const { items = [], nowMs = Date.now() } = keys.data ?? {};
  // The key as it was when the editor opened. A later poll must not hand its
  // revision to values that were typed against the older one.
  const [editing, edit] = React.useState<(KeyInfo & { focusPrice?: boolean }) | "new">();
  const [access, view] = React.useState<KeyAccess>();
  const [editTarget, setEditTarget] = React.useState(
    () => new URLSearchParams(typeof window === "undefined" ? "" : window.location.search).get("edit") ?? "",
  );
  const target = linkedItem(editTarget, keys);
  const missingKey = useMissing(editTarget, target === undefined ? undefined : target === null);
  React.useEffect(() => {
    if (!target) return;
    const focusPrice = new URLSearchParams(window.location.search).get("focus") === "price";
    edit({ ...target, focusPrice });
    setEditTarget("");
    replaceCurrentSearch((query) => {
      query.delete("edit");
      if (focusPrice) query.delete("focus");
    });
  }, [target]);
  const done = (issued?: KeyAccess) => {
    edit(undefined);
    view(issued);
    refresh();
  };
  return (
    <>
      {missingKey && (
        <AccountNotice missing={w(
          "当前账号里没找到这个 API Key，可能已撤销，也可能属于你的另一个账号。",
          "This API key isn't in the current account. It may be revoked or belong to another account of yours.",
        )} />
      )}
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className={heading}>
          {w("API Key", "API keys")}
          {items.length ? <span className="ml-1.5 tabular-nums text-slate-400">{items.length}</span> : null}
        </h3>
        <div className="ml-auto flex items-center gap-2">
          <MarketRefreshButton busy={keys.loading} onRefresh={refresh} />
          <Button
            size="sm"
            className="h-9"
            variant={items.length ? "outline" : "primary"}
            isDisabled={!keys.data || !catalog.baseUrl || items.length >= KEY_LIMIT}
            onPress={() => edit("new")}
          >
            <Plus className="size-4" />
            {w("创建 Key", "Create key")}
          </Button>
        </div>
      </div>
      {pause ? <Alert status="warning">{pause.text}</Alert> : warn ? <LowBalance view="keys" spend={spend} /> : null}
      {items.length >= KEY_LIMIT && <Alert status="warning">{limitMessage(w)}</Alert>}
      {keys.error ? <Alert status="danger">{keys.error}</Alert> : null}
      {catalog.baseUrl ? (
        <div className="grid items-center gap-x-6 gap-y-2 rounded-xl border border-slate-200 bg-white px-4 py-3 shadow-sm md:grid-cols-[minmax(0,1fr)_minmax(0,26rem)]">
          <div className="min-w-0">
            <h4 className="text-sm font-medium leading-5 text-slate-900">
              {w("API 地址，所有 Key 共用", "API address, shared by all keys")}
            </h4>
            <p className={muted}>
              {w(
                "带不带 /v1 都可以。付费请求从钱包扣款。这里的 Key 与「网关」的 Key 不通用。",
                "Works with or without /v1. Paid calls use your wallet. These keys are separate from Gateway keys.",
              )}
            </p>
          </div>
          <CopyValue hideLabel label={w("API 地址", "API address")} value={catalog.baseUrl} />
        </div>
      ) : null}
      <AccountLimits limits={keys.data?.limits} w={w} />
      {items.length ? (
        <ul className="divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm">
          {items.map((k) => (
            <Row
              key={k.id}
              k={k}
              nowMs={nowMs}
              catalog={catalog}
              activeWarning={pause?.keyLabel ?? (spend?.level === "out" && !spend.trial ? w("余额不足", "Low balance") : undefined)}
              show={() => view(k)}
              edit={() => edit(k)}
              usage={() => openUsage(k.id)}
            />
          ))}
        </ul>
      ) : keys.data ? (
        <Empty>
          {w("还没有 API Key", "No API keys yet")}
          <p className="mt-1 text-xs text-slate-500">
            {w("创建后即可用上面的地址调用模型", "Create one to call models at the address above")}
          </p>
        </Empty>
      ) : null}
      {editing ? (
        <Editor
          saved={editing === "new" ? undefined : editing}
          focusPrice={editing !== "new" && (editing.focusPrice || editing.state === "price_blocked")}
          catalog={catalog}
          close={() => edit(undefined)}
          done={done}
        />
      ) : null}
      {access ? (
        <KeyDialog
          key={access.id}
          access={access}
          catalog={catalog}
          close={() => view(undefined)}
          manage={() => {
            view(undefined);
            edit(items.find((k) => k.id === access.id));
          }}
        />
      ) : null}
    </>
  );
}

export function KeyDialog({
  access,
  catalog,
  offer,
  close,
  manage,
}: {
  access: KeyAccess;
  catalog: Catalog;
  offer?: Model;
  close: () => void;
  manage: () => void;
}) {
  const w = useWords();
  // Mount only on explicit access. Closing cancels the fetch and drops the secret.
  const { data, loading, error } = useData<{ key: string | null }>(
    access.initialKey ? null : "me/keys/" + encodeURIComponent(access.id) + "/reveal",
  );
  const value = access.initialKey ?? data?.key;
  const [picked, pick] = React.useState(offer?.model);
  const [wantedApi, setApi] = React.useState<Api | undefined>(offer?.api);
  const usable = catalog.models.filter((m) => allowsOffer(m, access.scope, access.maxCoefficientPpm));
  const groups = modelGroups(usable, catalog.open);
  const models = groups.map((g) => g.model);
  const group = groups.find((g) => g.model === picked) ?? groups.find((g) => g.status === "ready") ?? groups.at(0);
  const model = group?.model;
  const apis = apiIds.filter((id) => group?.offers.some((m) => (m.api ?? "responses") === id));
  // Offers come best first, so the first one tells whether the API can be called.
  const statusOf = (id: Api) =>
    offerStatus(group!.offers.find((m) => (m.api ?? "responses") === id) ?? group!.offers[0], catalog.open);
  const api =
    wantedApi && apis.includes(wantedApi) ? wantedApi : firstApi(model ?? "", apis, (id) => statusOf(id) === "ready");
  return (
    <Dialog
      title={access.label}
      subtitle={access.initialKey ? w("API Key 已就绪", "API key ready") : undefined}
      close={close}
      footer={
        <>
          {value === null ? (
            <Button className="h-11" variant="outline" onPress={manage}>
              {w("管理 Key", "Manage key")}
            </Button>
          ) : null}
          <Button className="h-11" variant="primary" onPress={close}>
            {w("关闭", "Close")}
          </Button>
        </>
      }
    >
      <SellerRequestNotice />
      {loading ? (
        <p role="status" className={muted}>
          {w("正在读取 API Key…", "Loading API key…")}
        </p>
      ) : null}
      {error ? <Alert status="danger">{error}</Alert> : null}
      {value ? (
        <div className="grid min-w-0 gap-1.5">
          <CopyValue label="API Key" value={value} secret={access.initialKey ? "hidden" : "visible"} />
          <p className={muted}>
            {w(
              "可随时从列表查看和复制。请勿将 Key 分享给他人。",
              "View or copy it again from the list. Keep this key private.",
            )}
          </p>
        </div>
      ) : value === null ? (
        <Alert status="warning">
          {w(
            "这是升级前创建的 Key。用原 Key 调用一次 /v1/models 后，重新打开即可查看。如果已丢失，可在管理中换新，旧 Key 将立即失效。",
            "This key predates the update. Call /v1/models with it once, then reopen to view it. If lost, replace it in Manage. The old key will stop working immediately.",
          )}
        </Alert>
      ) : null}
      {value ? (
        <section aria-labelledby="tm-setup" className="grid min-w-0 gap-3 border-t border-slate-200 pt-4">
          <div className="flex min-w-0 items-center justify-between gap-3">
            <h4 id="tm-setup" className="shrink-0 text-sm font-semibold text-slate-900">
              {w("接入", "Connect")}
            </h4>
            {model && models.length > 1 ? (
              <CompactSelect
                ariaLabel={w("模型", "Model")}
                className="max-w-64"
                value={model}
                onChange={pick}
                options={models.map((id) => ({ value: id, label: modelName(id) }))}
              />
            ) : model ? (
              <span className="truncate text-xs text-slate-600">{modelName(model)}</span>
            ) : null}
          </div>
          {model && catalog.baseUrl ? (
            <SetupGuide
              baseUrl={catalog.baseUrl}
              model={model}
              apis={apis}
              api={api}
              setApi={setApi}
              market={{ models: usable, open: catalog.open, choose: (m) => pick(m.model) }}
              secret={value}
              allowWebSearch={keySearch(access)}
              statusOf={statusOf}
            />
          ) : (
            <p className={muted}>
              {w("当前没有符合此 Key 的授权范围和限价的模型。", "No listed model fits this key’s scope and price cap.")}
            </p>
          )}
        </section>
      ) : null}
    </Dialog>
  );
}

/** "7 days" until a moment. The exact time belongs in a title. */
function timeLeft(w: Words, ms: number) {
  const minutes = Math.max(1, Math.ceil(ms / 60_000));
  if (minutes < 60) return minutes + w(" 分钟", " min");
  if (minutes < 48 * 60) return Math.round(minutes / 60) + w(" 小时", " h");
  return Math.round(minutes / 1440) + w(" 天", " days");
}

const scopeTagClass =
  "inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-md bg-slate-100 px-1.5 py-0.5 text-xs text-slate-700";

function ScopeBadge({ tag }: { tag: ScopeTag }) {
  const w = useWords();
  const { model, suppliers } = tag;
  const availability = {
    listed: "",
    retired: w("已下架", "retired"),
    capped: w("超限价", "above cap"),
    offline: w("暂无卖家", "no seller now"),
  };
  if (model === null || suppliers.size === 1) {
    const [[supplier, status]] = suppliers;
    return (
      <span
        className={scopeTagClass}
        title={providerName(supplier, w) + " · " + (model ?? w("全部模型", "All models"))}
      >
        <Provider id={supplier} logoOnly={model !== null} />
        <span className="min-w-0 truncate">
          {model === null ? w("全部", "all") : modelName(model)}
          {availability[status] ? " · " + availability[status] : ""}
        </span>
      </span>
    );
  }
  const name = modelName(model);
  const count = suppliers.size + w(" 家供应商", " suppliers");
  const states = new Set(suppliers.values());
  const unavailable = states.has("listed") ? ""
    : availability[states.has("offline") ? "offline" : states.has("capped") ? "capped" : "retired"];
  return (
    <InfoHint
      className="min-w-0 max-w-full"
      label={name + " · " + count}
      trigger={
        <span
          className={
            scopeTagClass +
            " transition-colors group-hover:bg-slate-200 group-data-[open]:bg-sky-100 pointer-coarse:min-h-9"
          }
        >
          <span className="truncate">{name}</span>
          <span className="shrink-0 rounded bg-white px-1 font-semibold tabular-nums text-sky-800">
            {suppliers.size}
          </span>
          {unavailable ? <span className="shrink-0">{unavailable}</span> : null}
        </span>
      }
    >
      <span className="grid min-w-40 gap-2">
        <span className="flex flex-wrap items-baseline justify-between gap-x-3">
          <b className="min-w-0 break-all font-semibold">{name}</b>
          <span className="text-slate-600">{count}</span>
        </span>
        <span className="grid max-h-[min(14rem,32dvh)] gap-1.5 overflow-y-auto">
          {[...suppliers].map(([id, status]) => (
            <span key={id} className="flex min-w-0 items-center justify-between gap-3">
              <Provider id={id} />
              {availability[status] ? <span className="shrink-0 text-slate-600">{availability[status]}</span> : null}
            </span>
          ))}
        </span>
      </span>
    </InfoHint>
  );
}

function Row({
  k,
  nowMs,
  catalog,
  activeWarning,
  show,
  edit,
  usage,
}: {
  k: KeyInfo;
  nowMs: number;
  catalog: Catalog;
  activeWarning?: string;
  show: () => void;
  edit: () => void;
  usage: () => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const limit = k.limitUnits == null ? undefined : BigInt(k.limitUnits);
  const spent = BigInt(k.spentUnits);
  const share = (units: bigint) => (limit ? Math.min(100, Number((units * 10000n) / limit) / 100) : 0);
  const used = share(spent);
  const priceWarning = priceNote(w, k);
  const allowed = k.scope ? scopeTags(k.scope, catalog, k.maxCoefficientPpm) : [];
  // Even the smallest dispatch reserves $0.10.
  const remaining = limit === undefined ? 0n : limit - spent;
  const notice =
    k.state === "exhausted" && limit !== undefined
      ? keyExhaustedText(
          w,
          remaining,
          k.resetsMs && k.resetsMs > nowMs ? timeLeft(w, k.resetsMs - nowMs) : undefined,
        )
      : "";
  return (
    <li className="grid min-w-0 gap-3 px-4 py-4 md:grid-cols-[minmax(9rem,1.1fr)_minmax(0,1fr)_minmax(12.5rem,1.2fr)_13rem] md:items-center lg:gap-x-6">
      <div className="min-w-0">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <h4 className="truncate text-sm font-semibold text-slate-900" title={k.label}>
            {k.label}
          </h4>
          <StatusChip tone={activeWarning && k.state === "active" ? "warn" : TONES[k.state]}>
            {activeWarning && k.state === "active" ? activeWarning : stateText(w, k.state)}
          </StatusChip>
        </div>
        <p className={muted}>
          <code>…{k.suffix}</code> ·{" "}
          {k.lastUsedMs ? w("最近使用", "Last used") + " " + date(k.lastUsedMs) : w("尚未使用", "Never used")}
        </p>
        {k.subscriptionId ? (
          <a href={shareDailyHref("mine", k.subscriptionId)} className="block break-all text-xs leading-5 text-primary underline focus-visible:outline-offset-[-2px]">
            {t("market.overflowKey.link")}
          </a>
        ) : k.state === "invalid" ? (
          <p className="text-xs leading-5 text-rose-800">
            {w("登录密码已变更，换新后可继续使用。", "Your password changed. Replace the key to keep using it.")}
          </p>
        ) : k.expiresMs != null ? (
          <p className={muted}>
            {k.state === "expired" ? w("到期于", "Expired") : w("有效期至", "Expires")} {date(k.expiresMs)}
          </p>
        ) : null}
      </div>
      <div className="flex min-w-0 flex-wrap items-center gap-1">
        {k.scope ? (
          <>
            {allowed.slice(0, 3).map(([id, tag]) => (
              <ScopeBadge key={id} tag={tag} />
            ))}
            {allowed.length > 3 ? <span className={muted}>+{allowed.length - 3}</span> : null}
          </>
        ) : (
          <span className="text-xs text-slate-700">
            {w("全部，含自定义来源及未来新增", "All, including custom and future sources")}
          </span>
        )}
        {!k.subscriptionId && k.fallbackModel && (
          <p className="min-w-0 basis-full text-xs leading-5 text-slate-700 [overflow-wrap:anywhere]">
            {w("备用 ", "Fallback ")}{k.fallbackModel}
          </p>
        )}
        {priceWarning && (
          <p className="min-w-0 basis-full text-xs leading-5 text-amber-800 tabular-nums [overflow-wrap:anywhere]">{priceWarning}</p>
        )}
        {k.maxCoefficientPpm != null && (k.state !== "price_blocked" || k.blockedModels?.length) ? (
          <span className={"basis-full tabular-nums " + muted}>
            {capText(k.maxCoefficientPpm, w)}
          </span>
        ) : null}
      </div>
      <div className="grid min-w-0 gap-1.5">
        {limit !== undefined ? (
          <>
            <p className="flex flex-wrap items-baseline justify-between gap-x-2 text-xs text-slate-600">
              <span className="min-w-0 break-words">
                {w("用量", "Used")}{" "}
                <b className="text-sm font-semibold tabular-nums text-slate-900" title={money(spent)}>
                  {money2(spent)}
                </b>{" "}
                / {money2(limit)}
              </span>
              <span className="ml-auto" title={k.resetsMs ? w("重置于 ", "Resets ") + date(k.resetsMs) : undefined}>
                {periodText(w, k.limitPeriod)}
                {k.resetsMs && k.resetsMs > nowMs
                  ? w(" · ", " · resets in ") + timeLeft(w, k.resetsMs - nowMs) + w("后重置", "")
                  : null}
              </span>
            </p>
            <QuotaMeter
              label={w("已用额度", "Limit used")}
              percent={used}
              parts={[
                {
                  percent: used,
                  tone: used >= 100 || k.state === "exhausted" ? "danger" : used >= 80 ? "warn" : "ok",
                },
                { percent: Math.min(100 - used, share(BigInt(k.heldUnits))), tone: "info", soft: true },
              ]}
            />
            {notice ? <p className={muted}>{notice}</p> : null}
          </>
        ) : (
          <p className="flex items-baseline justify-between gap-2 text-xs text-slate-600">
            <span>
              <b className="text-sm font-semibold tabular-nums text-slate-900" title={money(k.monthUnits)}>
                {money2(k.monthUnits)}
              </b>{" "}
              {w("本月", "this month")}
            </span>
            <span>{w("不限额度", "No limit")}</span>
          </p>
        )}
      </div>
      <div className="grid grid-cols-3 gap-2">
        {!k.subscriptionId && k.state !== "invalid" ? (
          <Button size="sm" className="h-9 w-full" variant="outline" onPress={show}>
            {w("查看", "View")}
          </Button>
        ) : (
          <span className="max-md:hidden" />
        )}
        <Button size="sm" className="h-9 w-full min-w-0 px-1" variant="outline" onPress={edit}>
          {k.state === "price_blocked" ? w("提高上限", "Raise cap") : w("管理", "Manage")}
        </Button>
        <Button size="sm" className="h-9 w-full" variant="ghost" onPress={usage}>
          {w("用量", "Usage")}
        </Button>
      </div>
    </li>
  );
}

/** A list this long gets a search field. */
const SEARCHABLE = 8;

/** Suppliers with their models. A checked supplier stands for all of them. */
function ScopePicker({
  catalog,
  saved,
  scope,
  set,
}: {
  catalog: Catalog;
  /** What the key allows now. A retired choice stays visible, to be removed. */
  saved: KeyScope;
  scope: KeyScope;
  set: (scope: KeyScope) => void;
}) {
  const w = useWords();
  const row =
    "flex min-h-9 min-w-0 cursor-pointer items-center gap-2 rounded-md px-2 text-xs text-slate-800 hover:bg-slate-50 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring";
  const put = (supplier: string, list: string[] | null) => {
    const { [supplier]: _, ...rest } = scope;
    set(list && !list.length ? rest : { ...rest, [supplier]: list });
  };
  const [filter, setFilter] = React.useState("");
  const terms = filter.toLowerCase().split(/\s+/).filter(Boolean);
  const groups = [...new Set([...suppliersOf(catalog.models), ...Object.keys(saved)])].map((id) => {
    const offers = catalog.models.filter((m) => m.supplier === id);
    const models = [...new Set([...offers.map((m) => m.model), ...(saved[id] ?? [])])];
    const matches = models.filter((model) => {
      const text = [model, modelName(model), providerName(id, w)].join(" ").toLowerCase();
      return terms.every((term) => text.includes(term));
    });
    return { id, offers, models, matches };
  });
  const found = groups.filter((g) => g.matches.length);
  return (
    <div className="mt-2 grid min-w-0 gap-2">
      {groups.reduce((n, g) => n + g.models.length, 0) > SEARCHABLE ? (
        <input
          type="search"
          className={field}
          aria-label={w("搜索供应商或模型", "Search suppliers or models")}
          placeholder={w("搜索供应商或模型", "Search suppliers or models")}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      ) : null}
      <p className={"-mb-1 text-right " + muted}>
        {w("输入 / 输出单价，每 100 万 Token", "Input / output price per 1M tokens")}
      </p>
      <div className="max-h-72 divide-y divide-slate-200 overflow-y-auto rounded-lg border border-slate-300">
        {found.length ? null : (
          <p role="status" className="px-3 py-6 text-center text-xs text-slate-600">
            {w("没有符合的模型", "No matching models")}
          </p>
        )}
        {found.map(({ id, offers, models, matches }) => {
          const list = scope[id];
          const chosen = list === null ? models : (list ?? []);
          return (
            <div key={id} role="group" aria-label={providerName(id, w)} className="p-1.5">
              <label className={row + " font-semibold"}>
                <input
                  type="checkbox"
                  className="shrink-0 outline-none"
                  checked={list === null}
                  ref={(el) => {
                    if (el) el.indeterminate = !!list?.length;
                  }}
                  onChange={() => put(id, list === null ? [] : null)}
                />
                <Provider id={id} />
                <span className="ml-auto shrink-0 font-normal text-slate-600">
                  {list === null
                    ? w("全部，含以后新增", "All, including new ones")
                    : list
                      ? list.length + " / " + models.length
                      : ""}
                </span>
              </label>
              {matches.map((model) => {
                const offer = offers.find((m) => m.model === model);
                const base = offer?.price?.rates["standard/base"];
                return (
                  <label key={model} className={row + " pl-8"}>
                    <input
                      type="checkbox"
                      className="shrink-0 outline-none"
                      checked={chosen.includes(model)}
                      onChange={(e) =>
                        put(id, e.target.checked ? [...chosen, model] : chosen.filter((x) => x !== model))
                      }
                    />
                    <span className="min-w-0 truncate" title={model}>
                      {modelName(model)}
                    </span>
                    <span className="ml-auto shrink-0 tabular-nums text-slate-600">
                      {!offer
                        ? w("已下架", "Retired")
                        : base
                          ? rate(base.input, offer.coefficientPpm) + " / " + rate(base.output, offer.coefficientPpm)
                          : ""}
                    </span>
                  </label>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );
}

const pad = (n: number) => String(n).padStart(2, "0");
function dayInput(ms: number) {
  const d = new Date(ms);
  return d.getFullYear() + "-" + pad(d.getMonth() + 1) + "-" + pad(d.getDate());
}
const endOfDay = (date: string) => new Date(date + "T23:59:59").getTime();
const cents = (units: string | null) =>
  units == null ? "10" : (Number(units) / CENT / 100).toFixed(2).replace(/\.00$/, "");

function Editor({
  saved,
  focusPrice,
  offer,
  changed,
  catalog,
  close,
  done,
}: {
  catalog: Catalog;
  close: () => void;
  done: (issued?: KeyAccess) => void;
  focusPrice?: boolean;
} & ({ saved?: KeyInfo; offer?: never; changed?: never } | { saved?: never; offer: Model; changed: boolean })) {
  const w = useWords();
  const { run, busy, error } = useAction();
  const [label, setLabel] = React.useState(saved?.label ?? (offer ? modelName(offer.model).slice(0, 60) : ""));
  // Every supplier but the custom sources. Offered only when both kinds are listed.
  const own = suppliersOf(catalog.models).filter((id) => id !== "router_verified");
  const mixed = own.length > 0 && catalog.models.some((m) => m.supplier === "router_verified");
  const [mode, setMode] = React.useState<"all" | "own" | "pick">(() => {
    if (!saved?.scope) return "all";
    const entries = Object.entries(saved.scope);
    const same = entries.length === own.length && entries.every(([id, list]) => list === null && own.includes(id));
    return mixed && same ? "own" : "pick";
  });
  const all = mode === "all";
  const [picked, pick] = React.useState<KeyScope>(saved?.scope ?? {});
  const [period, setPeriod] = React.useState<KeyRules["limitPeriod"] | "none">(
    saved ? (saved.limitUnits == null ? "none" : saved.limitPeriod) : "month",
  );
  const [cap, setCap] = React.useState<DiscountDraft>({ ppm: saved?.maxCoefficientPpm ?? null });
  const ceiling = cap.ppm ?? null;
  const badCap = cap.ppm === undefined;
  const [amount, setAmount] = React.useState(cents(saved?.limitUnits ?? null));
  // Number of days from now, a chosen date, or no end.
  const [expiry, setExpiry] = React.useState<"never" | "30" | "90" | "date">(saved?.expiresMs ? "date" : "never");
  const [day, setDay] = React.useState(() => dayInput(saved?.expiresMs ?? Date.now() + 30 * DAY));
  const [allowWebSearch, setSearch] = React.useState(() => keySearch(saved));
  const [fallback, setFallback] = React.useState(saved?.fallbackModel ?? "");
  const prices = fallbackPrices(catalog.models, all ? null : picked);
  const missing = !!fallback && !prices.has(fallback);
  const [consent, agree] = React.useState(false);
  const [confirming, confirm] = React.useState<"rotate" | "revoke" | "">("");

  // Worth explaining only when one model can come from several suppliers.
  const reachable = catalog.models.filter(
    (m) => all || picked[m.supplier] === null || picked[m.supplier]?.includes(m.model),
  );
  const outside = missing && (fallback !== saved?.fallbackModel ||
    (catalog.models.some((m) => m.model === fallback) && !reachable.some((m) => m.model === fallback)));
  const shared =
    new Set(reachable.map((m) => m.model)).size <
    new Set(reachable.map((m) => JSON.stringify([m.supplier, m.model]))).size;
  const capBase = reachable.every((m) => m.model === reachable[0].model)
    ? reachable.find((m) => m.price)?.price?.rates["standard/base"] : undefined;
  const tooLow = ceiling != null && !reachable.some((m) => m.coefficientPpm <= ceiling);
  const minor = parseNonNegativeUsdMinor(amount);
  const badAmount = period !== "none" && (minor === null || minor < 10 || minor > 1_000_000_000);
  const now = Date.now();
  const today = dayInput(now);
  const latest = now + 3660 * DAY;
  const cutoff = new Date(latest);
  if (cutoff.setHours(23, 59, 59, 0) > latest) cutoff.setDate(cutoff.getDate() - 1);
  const lastDay = dayInput(cutoff.getTime());
  const originalDay = saved?.expiresMs ? dayInput(saved.expiresMs) : undefined;
  const expires = endOfDay(day);
  const badDay = expiry === "date" && day !== originalDay && !(expires >= now && expires <= latest);
  const badModels = !all && !Object.keys(picked).length;
  const ready = !changed && !!label.trim() && !badCap && !badAmount && !badModels && !outside && (!!saved || consent) && !badDay;

  const rules = (): KeyRules => ({
    label: label.trim(),
    allowWebSearch,
    fallbackModel: fallback || null,
    scope: offer ? { [offer.supplier]: [offer.model] } : all ? null : picked,
    maxCoefficientPpm: offer?.coefficientPpm ?? ceiling,
    limitUnits: period === "none" ? null : (minor ?? 0) * CENT,
    limitPeriod: period === "none" ? "total" : period,
    expiresMs:
      expiry === "never"
        ? null
        : expiry !== "date"
          ? Date.now() + Number(expiry) * DAY
          : saved?.expiresMs && originalDay === day
            ? saved.expiresMs
            : expires,
  });
  const access = rules();
  const put = (value: KeyRules, paused: boolean) =>
    run(async () => {
      await api("me/keys/" + saved!.id, "PUT", { rules: value, paused, revision: saved!.revision });
      done();
    });
  const submit = () =>
    saved
      ? put(rules(), saved.paused)
      : run(async () => {
          const value = rules();
          const made = await api<IssuedKey>("me/keys", "POST", { rules: value, acceptPaidThirdParty: true });
          done({
            id: made.id,
            initialKey: made.key,
            label: value.label,
            allowWebSearch: value.allowWebSearch,
            scope: value.scope,
            maxCoefficientPpm: value.maxCoefficientPpm,
          });
        });
  const { t } = useLocaleText();
  const revoke = saved && (
    <DetailRow
      icon={Trash2}
      title={w("撤销 Key", "Revoke the key")}
      hint={w("立即失效，不能恢复，历史订单保留", "Stops now and cannot be undone. Orders are kept.")}
      action={
        <Button
          size="sm"
          className="h-9 text-rose-700"
          variant="outline"
          isDisabled={busy}
          onPress={() => {
            if (confirming !== "revoke") return confirm("revoke");
            void run(async () => {
              await api("me/keys/" + saved.id, "DELETE");
              done();
            });
          }}
        >
          {confirming === "revoke" ? w("确认撤销", "Confirm") : w("撤销", "Revoke")}
        </Button>
      }
    />
  );
  const legend = "mb-1.5 text-xs font-medium text-slate-700";
  const typed = JSON.stringify([label, all, picked, period, cap.ppm, badCap, amount, expiry, day, consent, allowWebSearch, fallback]);
  const [untouched] = React.useState(typed);
  if (saved?.subscriptionId) {
    return (
      <Dialog title={saved.label} close={() => { if (!busy) close(); }}>
        <p>{t("market.overflowKey.hint")}</p>
        <a href={shareDailyHref("mine", saved.subscriptionId) + "&adjust=overflow"} className="break-all text-primary underline focus-visible:outline-offset-[-2px]">
          {t("market.overflowKey.link")}
        </a>
        <DetailRows>{revoke}</DetailRows>
        {error ? <Alert status="danger">{error}</Alert> : null}
      </Dialog>
    );
  }
  return (
    <Dialog
      title={saved ? w("管理 Key", "Manage key") : w("创建 API Key", "Create an API key")}
      subtitle={saved ? "…" + saved.suffix : undefined}
      dirty={typed !== untouched}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <div className="flex w-full items-center justify-end gap-3 max-sm:flex-col max-sm:items-stretch">
          {!saved && (
            <KeyConsent consent={consent} agree={agree} busy={busy} />
          )}
          <Button
            className="h-11 max-sm:w-full"
            variant="primary"
            isDisabled={!ready || busy || !catalog.baseUrl}
            onPress={submit}
          >
            {saved ? null : <KeyRound className="size-4" />}
            {saved ? w("保存", "Save") : w("创建", "Create")}
          </Button>
        </div>
      }
    >
      {!saved && <SellerRequestNotice />}
      {offer && (
        <div className="grid gap-1 rounded-lg border border-slate-200 bg-slate-50 p-3">
          <b className="break-all font-semibold">{offer.model}</b>
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-700">
            <Provider id={offer.supplier} />
            <span className="tabular-nums">
              {capText(offer.coefficientPpm, w)}
            </span>
          </div>
          <p className={muted}>
            {w(
              "仅限此模型和供应商。可在 API Key 页调整。",
              "Only this model and supplier. Edit these limits in API Key.",
            )}
          </p>
          {changed && <OfferChanged />}
        </div>
      )}
      <label className="grid">
        <span className={legend}>{w("名称", "Name")}</span>
        <input
          className={field}
          maxLength={60}
          value={label}
          placeholder={w("例如：笔记本 Codex", "For example: laptop Codex")}
          onChange={(e) => setLabel(e.target.value)}
        />
      </label>
      {!offer && (
        <>
          <fieldset className="min-w-0">
            <legend className={legend}>{w("可用范围", "What it can use")}</legend>
            <div className="flex flex-wrap gap-1">
              <button type="button" className={tab(all)} aria-pressed={all} onClick={() => setMode("all")}>
                {w("全部", "All")}
              </button>
              {mixed ? (
                <button
                  type="button"
                  className={tab(mode === "own")}
                  aria-pressed={mode === "own"}
                  onClick={() => {
                    setMode("own");
                    pick(Object.fromEntries(own.map((id) => [id, null])));
                  }}
                >
                  {w("不含自定义来源", "Without custom sources")}
                </button>
              ) : null}
              <button
                type="button"
                className={tab(mode === "pick")}
                aria-pressed={mode === "pick"}
                onClick={() => setMode("pick")}
              >
                {w("指定供应商和模型", "Selected suppliers and models")}
              </button>
            </div>
            {mode === "pick" ? (
              <ScopePicker catalog={catalog} saved={saved?.scope ?? {}} scope={picked} set={pick} />
            ) : (
              <p className={"mt-1.5 " + muted}>
                {all
                  ? w("所有供应商和模型，以后新增的也可用。", "Every supplier and model, including ones added later.")
                  : w(
                      `现有 ${own.length} 家供应商的全部模型。以后新增的供应商需手动勾选。`,
                      `All models of the ${own.length} current suppliers. Add later suppliers yourself.`,
                    )}
              </p>
            )}
            {shared ? (
              <p className={(mode === "pick" ? "mt-1.5 " : "") + muted}>
                {w(
                  "新会话选可用的最低价。会话进行中不换供应商，除非它不可用或超过最高价格。",
                  "A new conversation takes the lowest available price and keeps that supplier until it is unavailable or over your cap.",
                )}
              </p>
            ) : null}
          </fieldset>
          <fieldset className="grid min-w-0 gap-1.5">
            <legend className={legend}>{w("没货时改用", "Fallback model")}</legend>
            <CompactSelect
              ariaLabel={w("没货时改用", "Fallback model")}
              value={fallback}
              onChange={setFallback}
              disabled={busy}
              triggerClassName="h-9 border-input focus-visible:ring-inset"
              options={[
                { value: "", label: w("不换，直接报错", "Return an error instead") },
                ...(missing ? [{ value: fallback, label: fallback + w("（当前不可选）", " (unavailable)") }] : []),
                ...Array.from(prices, ([model, rows]) => ({
                  value: model,
                  label: model,
                  summarizeContent: true,
                  content: (
                    <span className="grid min-w-0 text-xs [overflow-wrap:anywhere]">
                      {model}
                      <span className="text-slate-600 tabular-nums">
                        {w("输入 / 输出，每百万 Token ", "Input / output per 1M tokens ")}{[...rows].join(" · ")}
                      </span>
                    </span>
                  ),
                })),
              ]}
            />
            <p className={muted}>
              {w("原模型没有人能接单时，用这个模型回答，按它的价格收费。",
                "When no seller can serve the requested model, this model answers at its own price.")}
            </p>
            {outside && <p className="text-xs text-rose-800">
              {w("请选择范围内的备用模型或取消换用。", "Choose a fallback within this key’s scope or turn it off.")}
            </p>}
          </fieldset>
        </>
      )}
      <fieldset className="min-w-0">
        <legend className={legend}>{w("额度", "Spending limit")}</legend>
        <div className="flex flex-wrap items-center gap-1">
          {(["month", "day", "total", "none"] as const).map((p) => (
            <button
              key={p}
              type="button"
              className={tab(period === p)}
              aria-pressed={period === p}
              onClick={() => setPeriod(p)}
            >
              {p === "none" ? w("不限", "None") : periodText(w, p).replace(/^./, (c) => c.toUpperCase())}
            </button>
          ))}
          {period !== "none" ? (
            <span className="ml-auto flex items-center gap-1.5 text-sm text-slate-600 max-sm:w-full">
              $
              <input
                className={field + " w-28 tabular-nums max-sm:flex-1"}
                inputMode="decimal"
                aria-label={w("额度金额（美元）", "Limit in USD")}
                aria-invalid={badAmount}
                value={amount}
                onChange={(e) => setAmount(e.target.value)}
              />
            </span>
          ) : null}
        </div>
        <p className={"mt-1.5 " + (badAmount ? "text-xs leading-5 text-rose-800" : muted)}>
          {badAmount
            ? w("请输入 $0.10 至 $10,000,000，最多两位小数。", "Enter $0.10 to $10,000,000, with up to two decimals.")
            : period === "none"
              ? w("Key 泄露时可能花光钱包余额。", "A leaked key could spend your whole wallet balance.")
              : w(
                  "用满后停止接受新请求，最后一笔可能略微超出。",
                  "New requests stop at the limit. The last one may go slightly over.",
                )}
        </p>
      </fieldset>
      <SearchToggle
        label={w("允许联网搜索", "Allow web search")}
        hint={searchRange(w, catalog.models.filter((m) => allowsOffer(m, access.scope, access.maxCoefficientPpm)))}
        on={allowWebSearch}
        disabled={busy}
        change={setSearch}
      />
      <DetailRows>
        <DetailDisclosure
          icon={SlidersHorizontal}
          initiallyOpen={focusPrice}
          title={w("更多限制", "More limits")}
          hint={
            badCap || badDay ? (
              <span className="text-rose-800">
                {badCap ? w("限价填写有误", "Check the price cap") : w("到期日期有误", "Check the expiry date")}
              </span>
            ) : (
              [
                offer
                  ? ""
                  : capText(ceiling, w) + (tooLow ? w("（暂无符合的模型）", " (no model fits)") : ""),
                expiry === "never"
                  ? w("长期有效", "Never expires")
                  : expiry === "date"
                    ? w("有效期至 ", "Until ") + day
                    : expiry + w(" 天后到期", " days"),
              ]
                .filter(Boolean)
                .join(" · ")
            )
          }
        >
          <div className="grid gap-4">
            {offer ? null : (
              <div>
                <label className="flex flex-wrap items-center gap-2">
                  <span className="text-xs font-medium text-slate-700">{w("最高价格", "Price cap")}</span>
                  <Discount optional autoFocus={focusPrice} label={w("最高价格", "Price cap")} value={cap} set={setCap} base={capBase} />
                  {saved?.lowestCoefficientPpm != null && (
                    <span className="text-xs text-amber-800">
                      {w("现在最低 ", "Lowest now ")}{priceBadge(saved.lowestCoefficientPpm, w)}
                    </span>
                  )}
                </label>
                <p className={"mt-1.5 " + muted}>
                  {w("留空不限价。高于这个价格的供应商不会被使用。", "Leave blank for no cap. Suppliers above this price won’t be used.")}
                </p>
                {badCap || tooLow ? (
                  <p className="text-xs leading-5 text-rose-800">
                    {badCap ? discountError(w) : w("所选范围内暂时没有符合限价的模型。", "No selected model currently fits this price cap.")}
                  </p>
                ) : null}
              </div>
            )}
            <fieldset className="min-w-0">
              <legend className={legend}>{w("有效期", "Expiry")}</legend>
              <div className="flex flex-wrap items-center gap-1">
                {(["never", "30", "90", "date"] as const).map((v) => (
                  <button
                    key={v}
                    type="button"
                    className={tab(expiry === v)}
                    aria-pressed={expiry === v}
                    onClick={() => setExpiry(v)}
                  >
                    {v === "never"
                      ? w("长期", "Never")
                      : v === "date"
                        ? w("指定日期", "Date")
                        : v + " " + w("天", "days")}
                  </button>
                ))}
                {expiry === "date" ? (
                  <input
                    type="date"
                    className={field + " ml-auto"}
                    aria-label={w("到期日期", "Expiry date")}
                    aria-invalid={badDay}
                    min={today}
                    max={lastDay}
                    value={day}
                    onChange={(e) => setDay(e.target.value)}
                  />
                ) : null}
              </div>
              {badDay && (
                <p className="mt-1.5 text-xs text-rose-800">
                  {w("请选择今天至 ", "Select a date from today through ")}
                  {lastDay}
                </p>
              )}
            </fieldset>
          </div>
        </DetailDisclosure>
      </DetailRows>
      {saved ? (
        <DetailRows>
          <DetailRow
            icon={CirclePause}
            title={saved.paused ? w("已暂停", "Paused") : w("暂停使用", "Pause")}
            hint={w("进行中的请求照常完成", "Running requests still finish")}
            action={
              <Button
                size="sm"
                className="h-9"
                variant="outline"
                isDisabled={busy}
                onPress={() => put(rulesOf(saved), !saved.paused)}
              >
                {saved.paused ? w("恢复", "Resume") : w("暂停", "Pause")}
              </Button>
            }
          />
          <DetailRow
            icon={RefreshCw}
            title={w("换新 Key", "Replace the key")}
            hint={w("旧 Key 立即失效，设置和已用额度不变", "The old one stops now. Settings and spending stay.")}
            action={
              <Button
                size="sm"
                className="h-9"
                variant="outline"
                isDisabled={busy}
                onPress={() => {
                  if (confirming !== "rotate") return confirm("rotate");
                  void run(async () => {
                    const made = await api<IssuedKey>("me/keys/" + saved.id + "/rotate", "POST");
                    done({
                      id: saved.id,
                      initialKey: made.key,
                      label: saved.label,
                      allowWebSearch: keySearch(saved),
                      scope: saved.scope,
                      maxCoefficientPpm: saved.maxCoefficientPpm,
                    });
                  });
                }}
              >
                {confirming === "rotate" ? w("确认换新", "Confirm") : w("换新", "Replace")}
              </Button>
            }
          />
          {revoke}
        </DetailRows>
      ) : null}
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}
