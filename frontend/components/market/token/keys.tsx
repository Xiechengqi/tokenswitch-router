"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { CirclePause, KeyRound, Plus, RefreshCw, Terminal, Trash2 } from "lucide-react";
import { DetailDisclosure, DetailRow, DetailRows } from "@/components/common/detail-rows";
import { InfoHint } from "@/components/common/info-hint";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { QuotaMeter, StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import { parseNonNegativeUsdMinor } from "@/lib/market-wallet-money";
import { Examples, ThirdPartyRisk } from "./catalog";
import { allowsOffer, callable, scopeTags, type ScopeTag } from "./pricing";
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
  multiple,
  parseMultiple,
  muted,
  Provider,
  providerName,
  rate,
  suppliersOf,
  tab,
  useAction,
  useData,
  useWords,
  type Catalog,
  type KeyInfo,
  type KeyRules,
  type KeyScope,
  type KeyState,
  type Model,
  type Words,
} from "./common";

const CENT = 86_400;
const DAY = 86_400_000;
const TONES: Record<KeyState, RentalTone> = {
  active: "ok",
  paused: "idle",
  expired: "warn",
  exhausted: "warn",
  invalid: "danger",
};
function stateText(w: Words, state: KeyState) {
  return {
    active: w("可用", "Active"),
    paused: w("已暂停", "Paused"),
    expired: w("已过期", "Expired"),
    exhausted: w("额度用尽", "Limit reached"),
    invalid: w("已失效", "Invalid"),
  }[state];
}
function periodText(w: Words, period: KeyRules["limitPeriod"]) {
  return { day: w("每天", "daily"), month: w("每月", "monthly"), total: w("累计", "in total") }[period];
}
/** The saved rules, for a change that is not about them. */
const rulesOf = (k: KeyInfo): KeyRules => ({
  label: k.label,
  scope: k.scope,
  maxCoefficientPpm: k.maxCoefficientPpm ?? null,
  limitUnits: k.limitUnits == null ? null : Number(k.limitUnits),
  limitPeriod: k.limitPeriod,
  expiresMs: k.expiresMs,
});

type IssuedKey = { id: string; key: string };
type KeyAccess = {
  id: string;
  label: string;
  scope: KeyScope | null;
  maxCoefficientPpm?: number | null;
  initialKey?: string;
};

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
    (k) => k.state === "active" && allowsOffer(offer, k.scope, k.maxCoefficientPpm),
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
                    {k.maxCoefficientPpm == null
                      ? w("不限价", "No price cap")
                      : w("限价为官方价 × ", "Cap × ") + multiple(k.maxCoefficientPpm)}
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

export function Keys({
  catalog,
  low,
  version,
  refresh,
  openUsage,
}: {
  catalog: Catalog;
  low: boolean;
  version: number;
  refresh: () => void;
  openUsage: (id: string) => void;
}) {
  const w = useWords();
  const keys = useData<{ items: KeyInfo[]; nowMs: number }>("me/keys", version, 30000);
  const { items = [], nowMs = Date.now() } = keys.data ?? {};
  const [editing, edit] = React.useState<string>();
  const [access, view] = React.useState<KeyAccess>();
  const selected = items.find((k) => k.id === editing);
  const done = (issued?: KeyAccess) => {
    edit(undefined);
    view(issued);
    refresh();
  };
  return (
    <>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className={heading}>
          API Key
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
      {low ? <LowBalance view="keys" /> : null}
      {items.length >= KEY_LIMIT && <Alert status="warning">{limitMessage(w)}</Alert>}
      {keys.error ? <Alert status="danger">{keys.error}</Alert> : null}
      {catalog.baseUrl ? (
        <div className="grid gap-1 rounded-xl border border-slate-200 bg-white p-4 shadow-sm">
          <CopyValue label={w("API 地址，所有 Key 共用", "API address, shared by all keys")} value={catalog.baseUrl} />
          <p className={muted}>
            {w(
              "带不带 /v1 都可以。这里的 Key 会从钱包扣款，与「网关」的 Key 不通用。",
              "Works with or without /v1. These keys charge your wallet and are separate from Gateway keys.",
            )}
          </p>
        </div>
      ) : null}
      {items.length ? (
        <ul className="divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm">
          {items.map((k) => (
            <Row
              key={k.id}
              k={k}
              nowMs={nowMs}
              catalog={catalog}
              show={() => view(k)}
              edit={() => edit(k.id)}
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
      {editing === "new" || selected ? (
        <Editor key={editing} saved={selected} catalog={catalog} close={() => edit(undefined)} done={done} />
      ) : null}
      {access ? (
        <KeyDialog
          key={access.id}
          access={access}
          catalog={catalog}
          close={() => view(undefined)}
          manage={() => {
            view(undefined);
            edit(access.id);
          }}
        />
      ) : null}
    </>
  );
}

function KeyDialog({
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
  const exampleModel = offer ? offer.model : callable(catalog, access.scope, access.maxCoefficientPpm);
  const protocols = [
    ...new Set(
      catalog.models
        .filter(
          (m) =>
            m.model === exampleModel &&
            (!offer || (offer.supplier === m.supplier && offer.api === m.api)) &&
            allowsOffer(m, access.scope, access.maxCoefficientPpm),
        )
        .map((m) => m.api ?? "responses"),
    ),
  ];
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
      {catalog.baseUrl ? <CopyValue label={w("API 地址", "API address")} value={catalog.baseUrl} /> : null}
      {exampleModel ? <CopyValue label={w("模型 ID", "Model ID")} value={exampleModel} /> : null}
      <DetailRows>
        <DetailDisclosure
          icon={Terminal}
          title={w("怎么使用", "How to use it")}
          hint={w("按 API 查看示例", "Examples by API")}
        >
          {exampleModel && protocols.length > 0 && catalog.baseUrl ? (
            <div className="grid gap-3">
              {protocols.map((a) => (
                <Examples key={a} baseUrl={catalog.baseUrl} model={exampleModel} protocol={a} />
              ))}
            </div>
          ) : (
            <p className={muted}>
              {w("当前没有符合此 Key 的授权范围和限价的模型。", "No listed model fits this key’s scope and price cap.")}
            </p>
          )}
        </DetailDisclosure>
      </DetailRows>
    </Dialog>
  );
}

/** A recurring budget follows the ledger's UTC window. A lifetime budget
 * only has a finite time span when the key itself expires. */
function TimeMeter({ k, nowMs }: { k: KeyInfo; nowMs: number }) {
  const w = useWords();
  const lifetime = k.limitPeriod === "total";
  const start = lifetime ? k.createdMs : k.periodStartMs;
  const end = lifetime ? k.expiresMs : k.resetsMs;
  const caption = "flex flex-wrap items-baseline justify-between gap-x-2 text-xs tabular-nums text-slate-600";
  if (lifetime && end == null) {
    const detail = w("长期有效 · 不重置", "No expiry or reset");
    return (
      <>
        <p className={caption}>
          <span>{w("时间", "Time")}</span>
          <span>{detail}</span>
        </p>
        <div
          role="progressbar"
          aria-label={w("有效期", "Key lifetime")}
          aria-valuetext={detail}
          className="h-1.5 rounded-full bg-[repeating-linear-gradient(120deg,#cbd5e1_0_3px,#f1f5f9_3px_6px)]"
        />
      </>
    );
  }
  if (start == null || end == null || end < start) return null;
  const percent = nowMs >= end ? 100 : Math.max(0, ((nowMs - start) * 100) / (end - start));
  // Keep the fractional fill, but don't label a running cycle as complete.
  const whole = Math.floor(percent);
  const label = lifetime ? w("有效期已过", "Key lifetime elapsed") : w("额度周期已过", "Quota period elapsed");
  return (
    <>
      <p className={caption} title={date(start) + " – " + date(end)}>
        <span>
          {w("时间", "Time")} <b className="font-semibold text-sky-800">{percent > 0 && !whole ? "<1" : whole}%</b>
        </span>
        <span className="ml-auto">
          {lifetime ? w("到期", "Expiry") : w("重置", "Reset")} {date(end)}
        </span>
      </p>
      <QuotaMeter label={label} percent={whole} parts={[{ percent, tone: "info" }]} />
    </>
  );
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
  const unavailable = states.has("listed") ? "" : availability[states.has("capped") ? "capped" : "retired"];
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
  show,
  edit,
  usage,
}: {
  k: KeyInfo;
  nowMs: number;
  catalog: Catalog;
  show: () => void;
  edit: () => void;
  usage: () => void;
}) {
  const w = useWords();
  const limit = k.limitUnits == null ? undefined : BigInt(k.limitUnits);
  const spent = BigInt(k.spentUnits);
  const share = (units: bigint) => (limit ? Math.min(100, Number((units * 10000n) / limit) / 100) : 0);
  const used = share(spent);
  const allowed = k.scope ? scopeTags(k.scope, catalog, k.maxCoefficientPpm) : [];
  const expiring = k.expiresMs != null && k.state !== "expired" && (limit === undefined || k.limitPeriod !== "total");
  // Even the smallest dispatch reserves $0.10.
  const notice =
    k.state === "exhausted" && limit !== undefined
      ? [
          limit > spent && w("剩余不足 $0.10", "Less than $0.10 left"),
          !k.resetsMs && w("提高额度后可继续使用", "Raise the limit to keep using it"),
        ]
          .filter(Boolean)
          .join(" · ")
      : "";
  return (
    <li className="grid min-w-0 gap-3 px-4 py-4 md:grid-cols-[minmax(9rem,1.1fr)_minmax(0,1fr)_minmax(12.5rem,1.2fr)_auto] md:items-center lg:gap-x-6">
      <div className="min-w-0">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <h4 className="truncate text-sm font-semibold text-slate-900" title={k.label}>
            {k.label}
          </h4>
          <StatusChip tone={TONES[k.state]}>{stateText(w, k.state)}</StatusChip>
        </div>
        <p className={muted}>
          <code>…{k.suffix}</code> ·{" "}
          {k.lastUsedMs ? w("最近使用", "Last used") + " " + date(k.lastUsedMs) : w("尚未使用", "Never used")}
        </p>
        {k.state === "invalid" ? (
          <p className="text-xs leading-5 text-rose-800">
            {w("登录密码已变更，换新后可继续使用。", "Your password changed. Replace the key to keep using it.")}
          </p>
        ) : expiring ? (
          <p className={muted}>
            {w("有效期至", "Expires")} {date(k.expiresMs!)}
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
            {w("全部，含官验及未来新增", "All, including verified and future sources")}
          </span>
        )}
        {k.maxCoefficientPpm != null ? (
          <span className={"basis-full tabular-nums " + muted}>
            {w("限价为官方价", "Price cap · list")} × {multiple(k.maxCoefficientPpm)}
          </span>
        ) : null}
      </div>
      <div className="grid min-w-0 gap-1.5">
        {limit !== undefined ? (
          <>
            <p className="flex flex-wrap items-baseline justify-between gap-x-2 text-xs text-slate-600">
              <span className="min-w-0 break-words">
                {w("用量", "Used")} <b className="text-sm font-semibold tabular-nums text-slate-900">{money(spent)}</b>{" "}
                / {money(limit)}
              </span>
              <span className="ml-auto">{periodText(w, k.limitPeriod)}</span>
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
            <TimeMeter k={k} nowMs={nowMs} />
            {notice ? <p className={muted}>{notice}</p> : null}
          </>
        ) : (
          <p className="flex items-baseline justify-between gap-2 text-xs text-slate-600">
            <span>
              <b className="text-sm font-semibold tabular-nums text-slate-900">{money(k.monthUnits)}</b>{" "}
              {w("本月", "this month")}
            </span>
            <span>{w("不限额度", "No limit")}</span>
          </p>
        )}
      </div>
      <div className="flex gap-2">
        {k.state !== "invalid" ? (
          <Button size="sm" className="h-9 flex-1" variant="outline" onPress={show}>
            {w("查看", "View")}
          </Button>
        ) : null}
        <Button size="sm" className="h-9 flex-1" variant="outline" onPress={edit}>
          {w("管理", "Manage")}
        </Button>
        <Button size="sm" className="h-9 flex-1" variant="ghost" onPress={usage}>
          {w("用量", "Usage")}
        </Button>
      </div>
    </li>
  );
}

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
  return (
    <div className="mt-2 max-h-72 divide-y divide-slate-200 overflow-y-auto rounded-lg border border-slate-300">
      {[...new Set([...suppliersOf(catalog.models), ...Object.keys(saved)])].map((id) => {
        const offers = catalog.models.filter((m) => m.supplier === id);
        const models = [...new Set([...offers.map((m) => m.model), ...(saved[id] ?? [])])];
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
            {models.map((model) => {
              const offer = offers.find((m) => m.model === model);
              const base = offer?.price?.rates["standard/base"];
              return (
                <label key={model} className={row + " pl-8"}>
                  <input
                    type="checkbox"
                    className="shrink-0 outline-none"
                    checked={chosen.includes(model)}
                    onChange={(e) => put(id, e.target.checked ? [...chosen, model] : chosen.filter((x) => x !== model))}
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
  offer,
  changed,
  catalog,
  close,
  done,
}: {
  catalog: Catalog;
  close: () => void;
  done: (issued?: KeyAccess) => void;
} & ({ saved?: KeyInfo; offer?: never; changed?: never } | { saved?: never; offer: Model; changed: boolean })) {
  const w = useWords();
  const { run, busy, error } = useAction();
  const [label, setLabel] = React.useState(saved?.label ?? (offer ? modelName(offer.model).slice(0, 60) : ""));
  const [all, setAll] = React.useState(!saved?.scope);
  const [picked, pick] = React.useState<KeyScope>(saved?.scope ?? {});
  const [period, setPeriod] = React.useState<KeyRules["limitPeriod"] | "none">(
    saved ? (saved.limitUnits == null ? "none" : saved.limitPeriod) : "month",
  );
  const [cap, setCap] = React.useState(saved?.maxCoefficientPpm == null ? "" : multiple(saved.maxCoefficientPpm));
  const ceiling = parseMultiple(cap.trim()) ?? null;
  const badCap = !!cap.trim() && ceiling == null;
  const [amount, setAmount] = React.useState(cents(saved?.limitUnits ?? null));
  // Number of days from now, a chosen date, or no end.
  const [expiry, setExpiry] = React.useState<"never" | "30" | "90" | "date">(saved?.expiresMs ? "date" : "never");
  const [day, setDay] = React.useState(() => dayInput(saved?.expiresMs ?? Date.now() + 30 * DAY));
  const [consent, agree] = React.useState(false);
  const [confirming, confirm] = React.useState<"rotate" | "revoke" | "">("");

  // Worth explaining only when one model can come from several suppliers.
  const reachable = catalog.models.filter(
    (m) => all || picked[m.supplier] === null || picked[m.supplier]?.includes(m.model),
  );
  const shared =
    new Set(reachable.map((m) => m.model)).size <
    new Set(reachable.map((m) => JSON.stringify([m.supplier, m.model]))).size;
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
  const ready = !changed && !!label.trim() && !badCap && !badAmount && !badModels && (!!saved || consent) && !badDay;

  const rules = (): KeyRules => ({
    label: label.trim(),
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
            scope: value.scope,
            maxCoefficientPpm: value.maxCoefficientPpm,
          });
        });
  const legend = "mb-1.5 text-xs font-medium text-slate-700";
  return (
    <Dialog
      title={saved ? w("管理 Key", "Manage key") : w("创建 API Key", "Create an API key")}
      subtitle={saved ? "…" + saved.suffix : undefined}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <div className="flex w-full items-center justify-end gap-3">
          {!saved && (
            <label className="mr-auto flex min-h-11 cursor-pointer items-center gap-2 text-xs leading-5 text-slate-700">
              <input
                className="size-4 shrink-0"
                type="checkbox"
                checked={consent}
                disabled={busy}
                onChange={(e) => agree(e.target.checked)}
              />
              {w("同意由第三方处理，并从站内钱包扣款", "I accept third-party processing and wallet charges")}
            </label>
          )}
          <Button className="h-11" variant="primary" isDisabled={!ready || busy || !catalog.baseUrl} onPress={submit}>
            {saved ? null : <KeyRound className="size-4" />}
            {saved ? w("保存", "Save") : w("创建", "Create")}
          </Button>
        </div>
      }
    >
      {offer && (
        <div className="grid gap-1 rounded-lg border border-slate-200 bg-slate-50 p-3">
          <b className="break-all font-semibold">{offer.model}</b>
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-700">
            <Provider id={offer.supplier} />
            <span className="tabular-nums">
              {w("限价为官方价 × ", "Cap × ")}
              {multiple(offer.coefficientPpm)}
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
              <button type="button" className={tab(all)} aria-pressed={all} onClick={() => setAll(true)}>
                {w("全部，含以后新增", "All, including new ones")}
              </button>
              <button type="button" className={tab(!all)} aria-pressed={!all} onClick={() => setAll(false)}>
                {w("指定供应商和模型", "Selected suppliers and models")}
              </button>
            </div>
            <div className={"my-1 flex flex-wrap items-center gap-x-2 " + muted}>
              {all
                ? w(
                    "包含本站官验来源及未来新增的来源和模型。",
                    "Includes site-verified sources and all future sources and models.",
                  )
                : null}
              {catalog.models.some((m) => m.supplier !== "router_verified") && (
                <button
                  type="button"
                  className="min-h-9 rounded-md font-medium text-sky-800 underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                  onClick={() => {
                    setAll(false);
                    pick(
                      Object.fromEntries(
                        catalog.models.filter((m) => m.supplier !== "router_verified").map((m) => [m.supplier, null]),
                      ),
                    );
                  }}
                >
                  {w("仅选当前标准来源", "Select current standard sources")}
                </button>
              )}
            </div>
            {all ? null : <ScopePicker catalog={catalog} saved={saved?.scope ?? {}} scope={picked} set={pick} />}
            {shared ? (
              <p className={"mt-1.5 " + muted}>
                {w(
                  "同一模型优先选可用的最低价，同价优先复用会话。低价供给忙或不可用时，可能按更高价收费。",
                  "The lowest available price wins. Ties favor your current session. You may pay more if cheaper suppliers are busy or unavailable.",
                )}
              </p>
            ) : null}
          </fieldset>
          <div>
            <label className="flex flex-wrap items-center gap-2">
              <span className="text-sm font-medium text-slate-900">
                {w("最高价格倍率", "Maximum price multiplier")}
              </span>
              <span className={"ml-auto " + muted}>{w("官方价", "List price")} ×</span>
              <input
                className={field + " w-28 tabular-nums"}
                inputMode="decimal"
                maxLength={12}
                value={cap}
                placeholder={w("不限", "No cap")}
                aria-invalid={badCap}
                onChange={(e) => setCap(e.target.value)}
              />
            </label>
            <p className={"mt-1.5 " + (badCap ? "text-xs leading-5 text-rose-800" : muted)}>
              {badCap
                ? w("请输入 0.000001 至 100，最多六位小数。", "Enter 0.000001 to 100, with up to six decimals.")
                : ceiling != null && !reachable.some((m) => m.coefficientPpm <= ceiling)
                  ? w("所选范围内暂时没有符合限价的模型。", "No selected model currently fits this price cap.")
                  : w(
                      "例如 0.1 表示最多支付官方价的一折。换池时同样生效，留空不限。",
                      "Use 0.1 for 10% of list, including retries. Leave blank for no cap.",
                    )}
            </p>
          </div>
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
              {p === "none" ? w("不限", "None") : periodText(w, p)}
            </button>
          ))}
          {period !== "none" ? (
            <span className="ml-auto flex items-center gap-1.5 text-sm text-slate-600">
              $
              <input
                className={field + " w-28 tabular-nums"}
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
                  "每次派单按 $0.10 和预计输入费用中的较高值预留额度。按实际用量结算，最终花费可能超出额度。",
                  "Each dispatch reserves at least $0.10 or the estimated input cost, whichever is higher. Final usage can exceed the limit.",
                )}
        </p>
      </fieldset>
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
              {v === "never" ? w("长期", "Never") : v === "date" ? w("指定日期", "Date") : v + " " + w("天", "days")}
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
        </DetailRows>
      ) : (
        <ThirdPartyRisk />
      )}
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}
