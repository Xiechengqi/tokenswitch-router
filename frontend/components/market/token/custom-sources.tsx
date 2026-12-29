"use client";
/* Shares whose seller typed in the upstream address. Nothing tells the Router
 * who answers there, so the site owner reviews each one before it can sell. */
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Plus } from "lucide-react";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import type { ShareProviderModelPolicy } from "../../../lib/types";
import { apiIds, apiNames, designationId, serves } from "./endpoints";
import {
  api,
  date,
  Dialog,
  Empty,
  field,
  heading,
  modelName,
  More,
  muted,
  tab,
  useAction,
  useData,
  useWords,
  type Api,
} from "./common";
import { priceBadge, type DiscountDraft } from "./pricing";
import { previewOf, type Config, type Decision, type Editable, type Preview } from "./settings-draft";
import {
  CUSTOM, DAY, DEFAULT_PPM, sourceRows, verificationDraft, withVerified,
  type CustomOffer, type Requested, type Reviewed, type Verification, type VerificationSeed,
} from "./settings-edit";
import { shortDay } from "./supply-state";
import { BadDiscount, Discount } from "./settings-parts";

type ModelEdit = { discount?: DiscountDraft; priceKey?: string };
type Lookup = {
  shareId: string;
  subdomain: string;
  identity: string;
  version: number;
  sources: { api: Api; profile: string; driver: string; policy?: ShareProviderModelPolicy }[];
  current?: Verification | null;
};

export function CustomSources({
  config,
  preview,
  decisions,
  version,
  stage,
  changed,
  refresh,
  children,
}: {
  config: Config;
  preview: Preview[];
  /** Reviews waiting in the draft. */
  decisions: Decision[];
  version: number;
  stage: (change: Partial<Editable>) => void;
  /** A review was revoked, which is saved at once. */
  changed: (revision: number, id: string) => void;
  /** Reload settings and verification queues after an immediate close. */
  refresh: () => void;
  /** What these sources charge. */
  children?: React.ReactNode;
}) {
  const w = useWords();
  const { data, error } = useData<{ items: Reviewed[]; requests?: Requested[] }>("admin/verifications", version);
  // An empty ID asks for one first.
  const [open, setOpen] = React.useState<{ id: string; seed?: VerificationSeed }>();
  const [decline, setDecline] = React.useState<Requested>();
  const { saved, requested } = sourceRows(data?.items ?? [], data?.requests ?? [], decisions);
  const linked = React.useRef(false);
  React.useEffect(() => {
    if (!linked.current && data && window.location.hash === "#tm-custom") {
      linked.current = true;
      document.getElementById("tm-custom")?.scrollIntoView({ block: "start" });
    }
  }, [data]);
  const status = (v: Reviewed): ["ok" | "warn" | "idle", string] => {
    if (v.status === "verified")
      return v.expiring
        ? ["warn", w("即将到期", "Expires soon")]
        : ["ok", w("已核验", "Verified")];
    if (v.status === "expired") return ["warn", w("已到期", "Expired")];
    if (v.status === "revoked") return ["idle", w("已撤销", "Revoked")];
    if (v.status === "source_changed") return ["warn", w("来源已变更", "Source changed")];
    return ["idle", w("已失效", "Ended")];
  };
  const scope = (v: { apis: Api[]; models: string[] }) =>
    v.models.map(modelName).join(w("、", ", ")) + " · " + v.apis.map((a) => apiNames[a]).join(" · ");
  const count = saved.length + decisions.length + requested.length;
  const row = "flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3";
  return (
    <section aria-labelledby="tm-custom" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
      <div className="flex flex-wrap items-center gap-2">
        <h3 id="tm-custom" className={heading + " scroll-mt-20"}>
          {w("自定义来源", "Custom sources")}
          {count ? <span className="ml-1.5 tabular-nums text-slate-400">{count}</span> : null}
        </h3>
        <Button
          size="sm"
          className="ml-auto h-9 shrink-0"
          variant="outline"
          isDisabled={decisions.length >= 50}
          onPress={() => setOpen({ id: "" })}
        >
          <Plus className="size-4" />
          {w("核验来源", "Verify a source")}
        </Button>
      </div>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {requested.length ? (
        <section aria-labelledby="tm-source-requests" className="grid min-w-0 gap-2">
          <h4 id="tm-source-requests" className={heading.replace("text-slate-500", "text-amber-700")}>
            {w("待核验", "Needs review")}
            <span className="ml-1.5 tabular-nums text-amber-600">{requested.length}</span>
          </h4>
          <ul className="divide-y divide-amber-200 rounded-xl border border-amber-300 bg-amber-50">
            {requested.map((r) => (
              <li key={r.id} className={row}>
                <div className="grid min-w-0 flex-1 basis-64 gap-0.5">
                  <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-semibold text-slate-900">
                    <span className="min-w-0 break-all" title={r.shareId}>{r.subdomain || r.shareId}</span>
                    <StatusChip tone="warn">
                      {r.renewal ? w("卖家申请续期", "Seller requested renewal") : w("待站长核验", "Awaiting review")}
                    </StatusChip>
                  </span>
                  <span className={"[overflow-wrap:anywhere] " + muted}>{r.seller} · {scope(r)}</span>
                  {r.renewal && (
                    <span className={muted}>
                      {r.renewal.status === "expired" ? w("已到期 ", "Expired ") : w("有效至 ", "Valid until ")}
                      {date(r.renewal.expiresMs)}
                    </span>
                  )}
                  {r.note ? <span className="whitespace-pre-wrap break-words text-xs leading-5 text-slate-700">{r.note}</span> : null}
                  <span className={muted}>{w("提交于 ", "Asked ")}{date(r.createdMs)}</span>
                </div>
                <div className="flex shrink-0 flex-wrap gap-2">
                  <Button
                    size="sm"
                    className="h-9"
                    variant="outline"
                    onPress={() => setOpen({ id: r.shareId, seed: r.renewal ?? r })}
                  >
                    {r.renewal ? w("续期", "Renew") : w("核验", "Review")}
                  </Button>
                  <Button size="sm" className="h-9" variant="outline" onPress={() => setDecline(r)}>
                    {w("不通过", "Decline")}
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {(saved.length + decisions.length) ? (
        <ul className="divide-y divide-slate-200 rounded-xl border border-slate-200 bg-white">
          {decisions.map((d) => (
            <li key={d.shareId} className={row}>
              <div className="grid min-w-0 flex-1 basis-48 gap-0.5">
                <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-semibold text-slate-900">
                  <span className="min-w-0 break-all">{d.shareId}</span>
                  <StatusChip tone="warn">{w("未保存", "Unsaved")}</StatusChip>
                </span>
                <span className={"break-words " + muted}>{scope(d)}</span>
              </div>
              <Button
                size="sm"
                className="h-9"
                variant="outline"
                onPress={() => stage({ verifications: decisions.filter((v) => v !== d) })}
              >
                {w("移出草稿", "Remove draft")}
              </Button>
            </li>
          ))}
          {saved.map((v) => {
            const [tone, label] = status(v);
            const valid = v.status === "verified";
            return (
              <li key={v.shareId} className={row}>
                <div className="grid min-w-0 flex-1 basis-48 gap-0.5">
                  <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-semibold text-slate-900">
                    <span className="min-w-0 break-all" title={v.shareId}>
                      {v.subdomain || v.shareId}
                    </span>
                    <StatusChip tone={tone}>{label}</StatusChip>
                  </span>
                  <span className={"break-words " + muted}>{scope(v)}</span>
                  {valid ? (
                    <span className={muted}>
                      {w("有效至 ", "Valid until ")}
                      {date(v.expiresMs)} · {v.listed ? w("卖家已挂售", "Listed") : w("等待卖家挂售", "Not listed yet")}
                    </span>
                  ) : null}
                </div>
                <Button size="sm" className="h-9" variant="outline" onPress={() => setOpen({ id: v.shareId, seed: v })}>
                  {v.expiring ? w("续期", "Renew") : valid ? w("修改", "Edit") : w("重新核验", "Verify again")}
                </Button>
              </li>
            );
          })}
        </ul>
      ) : data && !requested.length ? (
        <Empty>
          {w("还没有核验过的来源", "No verified sources")}
          <span className="mt-1 block text-xs text-slate-400">
            {w("卖家自填接口地址的 Share，核验后才能出售", "A Share with a custom address sells only after a review")}
          </span>
        </Empty>
      ) : null}
      {children}
      {decline ? (
        <DeclineDialog
          request={decline}
          close={() => setDecline(undefined)}
          done={() => {
            setDecline(undefined);
            refresh();
          }}
        />
      ) : null}
      {open ? (
        <VerifyDialog
          config={config}
          preview={preview}
          decisions={decisions}
          id={open.id}
          seed={open.seed}
          stage={(change) => {
            stage(change);
            setOpen(undefined);
          }}
          changed={(revision, id) => {
            changed(revision, id);
            setOpen(undefined);
          }}
          close={() => setOpen(undefined)}
        />
      ) : null}
    </section>
  );
}

function DeclineDialog({ request, close, done }: { request: Requested; close: () => void; done: () => void }) {
  const w = useWords();
  const { busy, error, run } = useAction();
  const [reason, setReason] = React.useState("");
  const id = React.useId();
  const valid = reason.trim().length > 0 && reason.length <= 300;
  const submit = () =>
    run(async () => {
      await api("admin/verifications/requests/" + encodeURIComponent(request.id) + "/decline", "POST", {
        reason: reason.trim(),
      });
      done();
    });
  return (
    <Dialog
      title={w("不通过核验申请", "Decline review request")}
      subtitle={request.subdomain || request.shareId}
      dirty={!!reason.trim()}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <Button className="h-11" variant="primary" isDisabled={busy || !valid} onPress={submit}>
          {w("确认不通过", "Confirm decline")}
        </Button>
      }
    >
      {error ? <Alert status="danger">{error}</Alert> : null}
      <div className="grid gap-1">
        <label className={muted} htmlFor={id + "-reason"}>
          {w("不通过原因", "Reason")}
        </label>
        <textarea
          id={id + "-reason"}
          autoFocus
          className={field + " min-h-24 resize-y py-2"}
          maxLength={300}
          value={reason}
          onChange={(e) => setReason(e.target.value)}
        />
        <p className={muted}>{w("会通知卖家。不要填写链接或密钥。", "The seller is notified. Do not enter links or keys.")}</p>
      </div>
    </Dialog>
  );
}

function VerifyDialog({
  config,
  preview,
  decisions,
  id,
  seed,
  stage,
  changed,
  close,
}: {
  config: Config;
  preview: Preview[];
  decisions: Decision[];
  id: string;
  seed?: VerificationSeed;
  stage: (change: Partial<Editable>) => void;
  changed: (revision: number, id: string) => void;
  close: () => void;
}) {
  const w = useWords();
  const { busy, error, run } = useAction();
  const [link, setLink] = React.useState(id);
  const [source, setSource] = React.useState<Lookup>();
  const [apis, setApis] = React.useState<Api[]>([]);
  const [models, setModels] = React.useState<string[]>([]);
  const [typed, setTyped] = React.useState<string[]>([]);
  const [adding, setAdding] = React.useState("");
  // Discount and list price of models that no custom source sells yet.
  const [prices, setPrices] = React.useState<Record<string, ModelEdit>>({});
  const [explanation, setExplanation] = React.useState("");
  const [evidence, setEvidence] = React.useState("");
  const [note, setNote] = React.useState("");
  const [expiresMs, setExpires] = React.useState(0);
  const [revoking, setRevoking] = React.useState(false);

  const sold = config.products.filter((p) => CUSTOM in p.sources);
  const policy = (a: Api) => source?.sources.find((s) => s.api === a)?.policy;
  const fits = (list: Api[], model: string) => list.length > 0 && list.every((a) => serves(policy(a), model));
  const fixed = (from = source) =>
    (from?.sources ?? []).flatMap((s) => (s.policy?.mode === "single" ? [s.policy.upstreamModel] : []));
  const candidates = [...new Set([...fixed(), ...models, ...sold.map((p) => p.model), ...typed])].filter((m) =>
    fits(apis, m),
  );
  const passes = apis.length > 0 && apis.every((a) => policy(a)?.mode === "passthrough");

  const lookup = (value: string) =>
    run(async () => {
      const shareId = designationId(value, window.location.origin);
      if (!shareId)
        throw new Error(
          w("请输入准确的 Share ID 或本站 Share 卡片链接。", "Enter a Share ID or a Share card link from this site."),
        );
      const v = await api<Lookup>("admin/verifications/" + encodeURIComponent(shareId));
      const { scope: known, explanation, expiresMs } = verificationDraft(v.current, seed, Date.now());
      const has = v.sources.map((s) => s.api);
      const targets = fixed(v);
      // One fixed model behind every API is the common case: nothing to choose.
      const common = targets.length === has.length && new Set(targets).size === 1;
      const kept = known?.apis.filter((a) => has.includes(a)) ?? [];
      const chosen = kept.length ? kept : common ? has : has.slice(0, 1);
      setSource(v);
      setApis(chosen);
      setModels(
        (known?.models.length ? known.models : targets).filter(
          (m, i, all) =>
            all.indexOf(m) === i && chosen.every((a) => serves(v.sources.find((s) => s.api === a)?.policy, m)),
        ),
      );
      setExplanation(explanation);
      setExpires(expiresMs);
    });
  React.useEffect(() => {
    if (id) void lookup(id);
  }, [id]);

  const toggleApi = (a: Api, on: boolean) => {
    const next = apiIds.filter((v) => (v === a ? on : apis.includes(v)));
    const kept = models.filter((m) => fits(next, m));
    setApis(next);
    setModels(kept.length ? kept : [...new Set(fixed())].filter((m) => fits(next, m)));
  };
  const priced = (model: string) => sold.find((p) => p.model === model);
  const keys = new Map(config.products.map((p) => [p.model, p.priceKey]));
  const listPrice = (model: string) =>
    keys.get(model) ?? (prices[model]?.priceKey || model);
  const badDiscount = models.some((m) => {
    const discount = prices[m]?.discount;
    return !priced(m) && discount && discount.ppm === undefined;
  });
  const ready =
    !!source &&
    fits(apis, models[0] ?? "") &&
    models.every((m) => candidates.includes(m) && (priced(m) || config.priceKeys.includes(listPrice(m)))) &&
    !badDiscount &&
    !!explanation.trim() &&
    expiresMs > Date.now() &&
    expiresMs <= Date.now() + 90 * DAY;

  const add = () =>
    run(async () => {
      if (!source) return;
      const why = evidence.trim();
      const decision: Decision = {
        shareId: source.shareId,
        expectedVersion: source.version,
        identity: source.identity,
        apis,
        models,
        explanation: explanation.trim(),
        privateNote: note.trim(),
        manualEvidence: why ? Object.fromEntries(models.map((m) => [m, why])) : {},
        expiresMs,
      };
      const offers: CustomOffer[] = models
        .filter((m) => !priced(m))
        .map((model) => ({
          model,
          priceKey: listPrice(model),
          ppm: prices[model]?.discount?.ppm ?? null,
        }));
      const next = withVerified({ ...config, verifications: decisions }, decision, offers);
      // The Router checks the source once more. Its answer belongs here, not on the page behind.
      try {
        await previewOf({ ...config, ...next }, next.products, undefined, next.verifications);
      } catch (e) {
        const text = (e as Error).message;
        if (text.includes("evidence required"))
          throw new Error(
            w(
              "模型目录没有该模型的记录，请填写核验依据。",
              "The catalog has no record of this model. Enter your evidence.",
            ),
          );
        if (text.includes("does not offer"))
          throw new Error(w("该来源的模型目录里没有这个模型。", "This source’s catalog does not list the model."));
        throw e;
      }
      stage(next);
    });
  const revoke = () =>
    run(async () => {
      if (!source) return;
      const r = await api<{ revision: number }>("admin/verifications/revoke", "POST", {
        operationId: crypto.randomUUID(),
        shareId: source.shareId,
        expectedVersion: source.version,
      });
      changed(r.revision, source.shareId);
    });
  const check = "flex min-h-9 min-w-0 cursor-pointer items-center gap-2 text-sm";
  const fallback = config.suppliers[CUSTOM] ?? DEFAULT_PPM;
  const rates = new Map(preview.filter((v) => !v.removed && v.price)
    .map((v) => [keys.get(v.model), v.price!.rates["standard/base"]]));
  return (
    <Dialog
      title={source?.current?.expiring ? w("续期", "Renew") : w("核验来源", "Verify a source")}
      subtitle={source?.subdomain}
      dirty={!!source}
      close={close}
      footer={
        source ? (
          <>
            {source.current ? (
              <Button
                className="h-11"
                variant="ghost"
                isDisabled={busy}
                onPress={() => (revoking ? revoke() : setRevoking(true))}
              >
                {revoking ? w("确认立即撤销", "Confirm revocation") : w("撤销核验", "Revoke")}
              </Button>
            ) : null}
            <Button className="h-11" variant="primary" isDisabled={busy || !ready} onPress={add}>
              {busy ? w("核对中…", "Checking…") : w("加入草稿", "Add to draft")}
            </Button>
          </>
        ) : undefined
      }
    >
      {error ? <Alert status="danger">{error}</Alert> : null}
      {!source ? (
        id ? (
          error ? null : (
            <p role="status" className={muted}>
              {w("正在读取来源…", "Reading the source…")}
            </p>
          )
        ) : (
          <form
            className="grid gap-1"
            onSubmit={(e) => {
              e.preventDefault();
              if (link.trim() && !busy) void lookup(link);
            }}
          >
            <label className={muted} htmlFor="tm-custom-id">
              {w("Share ID 或本站 Share 卡片链接", "Share ID, or a Share card link from this site")}
            </label>
            <span className="flex min-w-0 gap-2">
              <input
                id="tm-custom-id"
                autoFocus
                className={field + " min-w-0 flex-1"}
                value={link}
                onChange={(e) => setLink(e.target.value)}
              />
              <Button type="submit" size="sm" className="h-9" variant="outline" isDisabled={busy || !link.trim()}>
                {w("查找", "Find")}
              </Button>
            </span>
          </form>
        )
      ) : (
        <>
          <datalist id="custom-price-keys">
            {config.priceKeys.map((k) => (
              <option value={k} key={k} />
            ))}
          </datalist>
          <fieldset className="min-w-0">
            <legend className={muted}>{w("已核实的 API", "Reviewed APIs")}</legend>
            {source.sources.map((s) => (
              <label key={s.api} className={check} title={s.profile + " · " + s.driver}>
                <input
                  type="checkbox"
                  aria-label={apiNames[s.api]}
                  checked={apis.includes(s.api)}
                  onChange={(e) => toggleApi(s.api, e.target.checked)}
                />
                <span className="font-medium text-slate-900">{apiNames[s.api]}</span>
                <span className={"min-w-0 truncate " + muted}>
                  {s.policy?.mode === "single"
                    ? w("固定 ", "Fixed to ") + modelName(s.policy.upstreamModel)
                    : s.policy?.requestFilter
                      ? w("透传，有模型名单", "Passthrough with a model list")
                      : w("透传", "Passthrough")}
                </span>
              </label>
            ))}
          </fieldset>
          <fieldset className="grid min-w-0 gap-2">
            <legend className={muted}>{w("已核实的模型与折扣", "Reviewed models and discounts")}</legend>
            {candidates.length ? (
              <ul className="divide-y divide-slate-200 rounded-lg border border-slate-300">
                {candidates.map((m) => {
                  const on = models.includes(m);
                  const offer = priced(m);
                  const set = (v: ModelEdit) =>
                    setPrices({ ...prices, [m]: { ...prices[m], ...v } });
                  const unknown = !keys.has(m) && !config.priceKeys.includes(m);
                  return (
                    <li key={m} className="grid gap-1 px-3 py-1.5">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <label className={check + " min-w-0 flex-1 basis-32"}>
                          <input
                            type="checkbox"
                            className="shrink-0"
                            aria-label={m}
                            checked={on}
                            onChange={(e) =>
                              setModels(e.target.checked ? [...models, m] : models.filter((v) => v !== m))
                            }
                          />
                          <span className="min-w-0 truncate font-medium text-slate-900" title={m}>
                            {modelName(m)}
                          </span>
                          {offer && !offer.enabled ? <StatusChip tone="idle">{w("未开放", "Draft")}</StatusChip> : null}
                        </label>
                        {offer ? (
                          <span className="text-sm tabular-nums text-slate-600">
                            {priceBadge(offer.sources[CUSTOM] ?? fallback, w)}
                          </span>
                        ) : on ? (
                          <Discount
                            label={modelName(m) + " " + w("折扣", "discount")}
                            optional
                            value={prices[m]?.discount ?? { ppm: null }}
                            base={rates.get(listPrice(m))}
                            fallback={fallback}
                            set={(discount) => set({ discount })}
                          />
                        ) : null}
                      </div>
                      {on && !offer && unknown ? (
                        <label className="grid gap-1 pb-1.5 pl-6">
                          <span className="text-xs leading-5 text-amber-800">
                            {w(
                              "没有这个模型的官方价，请选择按哪个模型计费",
                              "No list price. Choose a model to charge as",
                            )}
                          </span>
                          <input
                            className={field}
                            list="custom-price-keys"
                            value={prices[m]?.priceKey ?? ""}
                            onChange={(e) => set({ priceKey: e.target.value.trim() })}
                          />
                        </label>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            ) : apis.length && !passes ? (
              <p className="text-xs leading-5 text-amber-800">
                {w("所选 API 没有共同的模型。", "The selected APIs share no model.")}
              </p>
            ) : null}
            {badDiscount ? <BadDiscount /> : null}
            {passes ? (
              <form
                className="flex min-w-0 gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  const m = adding.trim();
                  if (!m || !fits(apis, m)) return;
                  setTyped([...typed, m]);
                  if (!models.includes(m)) setModels([...models, m]);
                  setAdding("");
                }}
              >
                <input
                  aria-label={w("模型 ID", "Model ID")}
                  placeholder={w("输入核实过的模型 ID", "Model ID you reviewed")}
                  list="custom-price-keys"
                  className={field + " min-w-0 flex-1"}
                  value={adding}
                  onChange={(e) => setAdding(e.target.value)}
                />
                <Button
                  type="submit"
                  size="sm"
                  className="h-9"
                  variant="outline"
                  isDisabled={!fits(apis, adding.trim()) || !adding.trim()}
                >
                  {w("加入", "Add")}
                </Button>
              </form>
            ) : null}
          </fieldset>
          <label className="grid gap-1">
            <span className={muted}>{w("公开说明，买家可见", "Public explanation, shown to buyers")}</span>
            <input
              className={field}
              maxLength={200}
              placeholder={w("例如：已核对账号来源和实际模型", "For example: account and model checked")}
              value={explanation}
              onChange={(e) => setExplanation(e.target.value)}
            />
          </label>
          {apis.some((a) => policy(a)?.mode === "passthrough") ? (
            <label className="grid gap-1">
              <span className={muted}>
                {w(
                  "核验依据仅站长可见。模型目录没有记录时必填",
                  "Only the site admin can see this evidence. Required without a catalog record.",
                )}
              </span>
              <input className={field} maxLength={500} value={evidence} onChange={(e) => setEvidence(e.target.value)} />
            </label>
          ) : null}
          <div role="group" aria-label={w("有效期", "Valid for")} className="grid gap-1">
            {source.current?.expiring && (
              <span className="text-sm font-medium text-slate-900">
                {w("现在到 ", "Currently valid until ")}{shortDay(w, source.current.expiresMs)}
                {w("，保存后到 ", ". After saving, valid until ")}{shortDay(w, expiresMs)}
              </span>
            )}
            <span className={muted}>
              {w("有效期至 ", "Valid until ")}
              {date(expiresMs)}
            </span>
            <div className="flex flex-wrap gap-1.5">
              {[7, 30, 90].map((days) => {
                const on = Math.abs(expiresMs - Date.now() - days * DAY) < DAY / 2;
                return (
                  <button
                    key={days}
                    type="button"
                    aria-pressed={on}
                    className={tab(on)}
                    onClick={() => setExpires(Date.now() + days * DAY - 60000)}
                  >
                    {days} {w("天", "days")}
                  </button>
                );
              })}
            </div>
          </div>
          <More label={w("内部备注", "Internal note")}>
            <input
              aria-label={w("内部备注", "Internal note")}
              className={field + " w-full"}
              maxLength={1000}
              value={note}
              onChange={(e) => setNote(e.target.value)}
            />
          </More>
        </>
      )}
    </Dialog>
  );
}
