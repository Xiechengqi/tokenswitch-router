"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getAdminResourcePrices, updateAdminResourcePrices } from "@/lib/api";
import {
  codexDefaultRateKeys, codexDefaultsInput, codexFileSearchTemplate, codexImageTemplate, codexStoreDigest,
  imageSurfaces, imageVariants, parseCodexDefaults, parseResourceRate, publicImageModels,
  publicImageTemplate, RESOURCE_UNITS, resourceRateInput, searchSurfaces,
  type ClaudeDefaults, type CodexDefaults, type ResourceDimension, type ResourcePriceState,
} from "@/lib/resource-prices";
import type { MessageKey } from "@/lib/i18n";

type RateRow = { id: number; model: string; dimension: ResourceDimension; qualifier: string; usd: string; bindings: string };
type AliasRow = { id: number; alias: string; target: string };
const inputClass = "min-w-0 rounded-md border border-input focus-visible:ring-inset bg-background px-2 py-1.5 text-sm";
function CodexDefaultPrices({ draft, recommended, busy, update }: {
  draft: CodexDefaults; recommended?: CodexDefaults; busy: boolean; update: (next: CodexDefaults) => void;
}) {
  const { t } = useLocaleText();
  return <fieldset disabled={busy} className="grid min-w-0 gap-3 rounded-md border border-slate-300 p-3 text-sm">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <label className="flex items-center gap-2 font-medium">
        <input type="checkbox" checked={draft.enabled} onChange={event => update({ ...draft, enabled: event.target.checked })} />
        {t("settings.resources.codex.title")}
      </label>
      {recommended && <Button variant="outline" size="sm" className="h-9" isDisabled={busy}
        onClick={() => update({ ...codexDefaultsInput(recommended), enabled: draft.enabled })}>
        {t("settings.resources.codex.restore")}
      </Button>}
    </div>
    <p className="text-xs text-muted-foreground">{t("settings.resources.codex.hint")}</p>
    <div className="grid min-w-0 gap-2 sm:grid-cols-2 xl:grid-cols-4">
      {codexDefaultRateKeys.map(key => {
        const rate = parseResourceRate(draft[key], 1n);
        return <label key={key} className="grid min-w-0 gap-1 text-xs">
          {t(("settings.resources.codex." + key) as MessageKey)}
          <input className={inputClass} inputMode="decimal" value={draft[key]} aria-invalid={!rate || rate === "0"}
            onChange={event => update({ ...draft, [key]: event.target.value })} />
        </label>;
      })}
    </div>
    <p className="text-xs text-muted-foreground">{t("settings.resources.codex.priority")}</p>
    {!parseCodexDefaults(draft) && <p role="alert" className="text-xs text-danger">{t("settings.resources.codex.invalid")}</p>}
  </fieldset>;
}

function FileSearchTemplate({ rates, usd, busy, add }: {
  rates: RateRow[]; usd: string; busy: boolean; add: (rows: Omit<RateRow, "id">[]) => void;
}) {
  const { t } = useLocaleText();
  const [scope, setScope] = React.useState("");
  const [binding, setBinding] = React.useState("");
  const [store, setStore] = React.useState("");
  const [digest, setDigest] = React.useState<{ id: string; value?: string }>();
  const [model, setModel] = React.useState("gpt-6.2-sol");
  const [surfaces, setSurfaces] = React.useState<readonly (typeof searchSurfaces)[number][]>(searchSurfaces);
  const [verifiedPrice, setVerifiedPrice] = React.useState<string>();
  const verified = verifiedPrice === usd;
  const id = store.trim();
  React.useEffect(() => {
    let current = true;
    if (!id) { setDigest(undefined); return; }
    void codexStoreDigest(id).then(value => {
      if (current) setDigest({ id, value });
    }).catch(() => { if (current) setDigest({ id }); });
    return () => { current = false; };
  }, [id]);
  const preview = codexFileSearchTemplate(surfaces, model.trim(), scope.trim(),
    digest?.id === id ? digest.value ?? "" : "", binding, usd, rates);
  return <details className="rounded-md border border-input p-3 text-sm">
    <summary className="cursor-pointer font-medium">{t("settings.resources.codex.indexTitle")}</summary>
    <fieldset disabled={busy} className="mt-3 grid min-w-0 gap-3">
      <p className="text-xs text-muted-foreground">{t("settings.resources.codex.indexHint")}</p>
      <div className="grid min-w-0 gap-2 sm:grid-cols-2" onChange={() => setVerifiedPrice(undefined)}>
        <label className="grid min-w-0 gap-1 text-xs">{t("settings.resources.codex.scope")}
          <input className={inputClass} value={scope} onChange={e => setScope(e.target.value)} /></label>
        <label className="grid min-w-0 gap-1 text-xs">{t("settings.resources.codex.store")}
          <input className={inputClass} value={store} autoComplete="off" placeholder="vs_…" onChange={e => setStore(e.target.value)} /></label>
        <label className="grid min-w-0 gap-1 text-xs">{t("settings.resources.model")}
          <input className={inputClass} value={model} onChange={e => setModel(e.target.value)} /></label>
        <label className="grid min-w-0 gap-1 text-xs">{t("settings.resources.verification")}
          <textarea className={inputClass} rows={2} value={binding} onChange={e => setBinding(e.target.value)} /></label>
        <div className="flex gap-3">{searchSurfaces.map(surface => <label key={surface} className="flex items-center gap-1">
          <input type="checkbox" checked={surfaces.includes(surface)}
            onChange={e => setSurfaces(e.target.checked ? [...surfaces, surface] : surfaces.filter(s => s !== surface))} />
          {surface.toUpperCase()}
        </label>)}</div>
      </div>
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={verified} disabled={!preview?.rows.length} onChange={e => setVerifiedPrice(e.target.checked ? usd : undefined)} />
        {t("settings.resources.codex.confirm", { usd })}
      </label>
      <div className="flex flex-wrap items-center gap-3">
        <Button variant="outline" size="sm" className="h-9" isDisabled={busy || !verified || !preview?.rows.length}
          onClick={() => { if (verified && preview?.rows.length) { add(preview.rows); setStore(""); setVerifiedPrice(undefined); } }}>
          {t("settings.resources.imageAdd")}
        </Button>
        <span className="text-xs text-muted-foreground" aria-live="polite">
          {preview ? t("settings.resources.imagePreview", { n: preview.rows.length, skipped: preview.duplicates })
            : t("settings.resources.codex.requirements")}
        </span>
      </div>
    </fieldset>
  </details>;
}

function PublicImageTemplate({ rates, busy, add }: { rates: RateRow[]; busy: boolean; add: (rows: Omit<RateRow, "id">[]) => void }) {
  const { t } = useLocaleText();
  const [prices, setPrices] = React.useState(() => publicImageModels.map(() => ""));
  const preview = publicImageTemplate(prices, rates);
  return <details className="rounded-md border border-input p-3 text-sm">
    <summary className="cursor-pointer font-medium">{t("settings.resources.publicImages")}</summary>
    <fieldset disabled={busy} className="mt-3 grid gap-3">
      <p className="text-xs text-muted-foreground">{t("settings.resources.publicImageHint")}</p>
      <div className="grid gap-2 sm:grid-cols-2">
        {publicImageModels.map((model, i) => <label key={model} className="grid min-w-0 gap-1 text-xs">
          {model} · USD
          <input className={inputClass} inputMode="decimal" value={prices[i]}
            onChange={e => setPrices(prices.map((price, index) => i === index ? e.target.value : price))} />
        </label>)}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" isDisabled={busy || !preview?.rows.length}
          onClick={() => { if (preview) { add(preview.rows); setPrices(publicImageModels.map(() => "")); } }}>
          {t("settings.resources.imageAdd")}
        </Button>
        <span className="text-xs text-muted-foreground" aria-live="polite">{preview
          ? t("settings.resources.imagePreview", { n: preview.rows.length, skipped: preview.duplicates })
          : t("settings.resources.invalid")}</span>
      </div>
    </fieldset>
  </details>;
}

function ImageTemplate({ rates, busy, add }: { rates: RateRow[]; busy: boolean; add: (rows: Omit<RateRow,"id">[]) => void }) {
  const { t } = useLocaleText();
  const [surfaces, setSurfaces] = React.useState<readonly (typeof imageSurfaces)[number][]>(imageSurfaces);
  const [models, setModels] = React.useState("gpt-6.2-sol");
  const [prices, setPrices] = React.useState<string[]>(imageVariants.map(()=>""));
  const [binding,setBinding] = React.useState("");
  const [verified,setVerified] = React.useState(false);
  const preview = codexImageTemplate(surfaces, models, prices, binding, rates);
  return <details className="rounded-md border border-input p-3 text-sm">
    <summary className="cursor-pointer font-medium">{t("settings.resources.images")}</summary>
    <fieldset disabled={busy} className="mt-3 grid min-w-0 gap-3" onChange={() => setVerified(false)}>
      <p className="text-xs text-muted-foreground">{t("settings.resources.imageHint")}</p>
      <div className="flex flex-wrap gap-3">{imageSurfaces.map(s => <label key={s} className="flex items-center gap-1">
        <input type="checkbox" checked={surfaces.includes(s)} onChange={e => setSurfaces(e.target.checked ? [...surfaces,s] : surfaces.filter(v => v!==s))}/>
        {s === "images" ? t("dashboard.images.direct") : s === "images-bridge" ? t("dashboard.images.bridge") : t("dashboard.images.chat") + " " + s.toUpperCase()}
      </label>)}</div>
      {surfaces.some(s=>s!=="images") && <label className="grid gap-1">{t("settings.resources.drivers")}
        <input className={inputClass} value={models} onChange={e => setModels(e.target.value)}/></label>}
      <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">{imageVariants.map((v,i)=><label key={v} className="grid gap-1 text-xs">
        {v} · USD<input className={inputClass} inputMode="decimal" value={prices[i]} onChange={e => setPrices(prices.map((p,n)=>n===i?e.target.value:p))}/>
      </label>)}</div>
      <label className="grid gap-1">{t("settings.resources.verification")}
        <textarea className={inputClass} value={binding} onChange={e=>setBinding(e.target.value)} /></label>
    </fieldset>
    {binding.trim() && <label className="mt-2 flex items-center gap-2"><input type="checkbox" disabled={busy} checked={verified} onChange={e=>setVerified(e.target.checked)}/>{t("settings.resources.imageVerify")}</label>}
    <div className="mt-2 flex flex-wrap items-center gap-3">
      <Button size="sm" variant="outline" isDisabled={busy || !preview?.rows.length || (!!binding.trim() && !verified)}
        onClick={() => { if (preview) { add(preview.rows); setVerified(false); } }}>{t("settings.resources.imageAdd")}</Button>
      <span className="text-xs text-muted-foreground">{preview ? t("settings.resources.imagePreview",{n:preview.rows.length,skipped:preview.duplicates}) : t("settings.resources.invalid")}</span>
    </div>
    {!!preview?.rows.length && <ul className="mt-2 max-h-40 overflow-auto break-all font-mono text-xs">{preview.rows.map(r=><li key={r.model+":"+r.qualifier}>{r.model} · {r.qualifier} · {r.usd} USD</li>)}</ul>}
  </details>;
}

export function ResourcePricesEditor() {
  const { t } = useLocaleText();
  const [state, setState] = React.useState<ResourcePriceState>();
  const [rates, setRates] = React.useState<RateRow[]>([]);
  const [claude, setClaude] = React.useState<ClaudeDefaults>();
  const [defaults, setDefaults] = React.useState<CodexDefaults>();
  const [aliases, setAliases] = React.useState<AliasRow[]>([]);
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [dirty, setDirty] = React.useState(false);
  const nextId = React.useRef(1);
  const apply = React.useCallback((data: ResourcePriceState) => {
    const rows = Object.entries(data.settings.models).flatMap(([model, values]) => Object.entries(values).map(([key, picos]) => {
      const [dimension, ...suffix] = key.split("/");
      if (!(dimension in RESOURCE_UNITS)) throw new Error("unsupported resource dimension");
      return { id: nextId.current++, model, dimension: dimension as ResourceDimension, qualifier: suffix.join("/"),
        bindings: (data.settings.hostedToolVerifications ?? []).filter(v => v.model === model && v.resource === key).map(v => v.binding).join("\n"),
        usd: resourceRateInput(picos, RESOURCE_UNITS[dimension as ResourceDimension]) };
    }));
    const search = data.settings.claudeDefaults;
    setClaude(search && { ...search, webSearch: resourceRateInput(search.webSearch, 1n) });
    setDefaults(data.settings.codexDefaults && codexDefaultsInput(data.settings.codexDefaults));
    setState(data); setRates(rows);
    setAliases(Object.entries(data.settings.exactAliases).map(([alias, target]) => ({ id: nextId.current++, alias, target })));
    setDirty(false);
  }, []);
  const reload = React.useCallback(async () => {
    setBusy(true); setError("");
    try { apply(await getAdminResourcePrices()); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  }, [apply]);
  React.useEffect(() => { void reload(); }, [reload]);
  const addPrices = (rows: Omit<RateRow, "id">[]) => {
    const additions = rows.map(row => ({ ...row, id: nextId.current++ }));
    setRates(current => [...current, ...additions]);
    setDirty(true);
  };
  const editRate = (id: number, patch: Partial<RateRow>) => { setDirty(true); setRates(rows => rows.map(row => row.id === id ? { ...row, ...patch } : row)); };
  const editAlias = (id: number, patch: Partial<AliasRow>) => { setDirty(true); setAliases(rows => rows.map(row => row.id === id ? { ...row, ...patch } : row)); };
  const save = async () => {
    if (!state) return;
    const settings: ResourcePriceState["settings"] = { models: Object.create(null), exactAliases: Object.create(null) };
    if (claude) {
      const webSearch = parseResourceRate(claude.webSearch, 1n);
      if (!webSearch || webSearch === "0") { setError(t("settings.resources.codex.invalid")); return; }
      settings.claudeDefaults = { ...claude, webSearch };
    }
    if (defaults) {
      settings.codexDefaults = parseCodexDefaults(defaults);
      if (!settings.codexDefaults) { setError(t("settings.resources.codex.invalid")); return; }
    }
    for (const row of rates) {
      const model = row.model.trim(), qualifier = row.qualifier.trim();
      const picos = parseResourceRate(row.usd, RESOURCE_UNITS[row.dimension]);
      if (!model || picos === undefined || qualifier && !/^[a-z0-9._/-]+$/.test(qualifier)) { setError(t("settings.resources.invalid")); return; }
      const key = row.dimension + (qualifier ? "/" + qualifier : "");
      settings.models[model] ??= Object.create(null);
      if (Object.hasOwn(settings.models[model], key)) { setError(t("settings.resources.duplicate")); return; }
      settings.models[model][key] = picos;
      for (const binding of row.bindings.trim().split(/\s+/).filter(Boolean)) {
        if (!qualifier.startsWith("codex-v1/") || picos === "0" || !/^[a-f0-9]{64}$/.test(binding)) {
          setError(t("settings.resources.verificationHint")); return;
        }
        (settings.hostedToolVerifications ??= []).push({ model, resource: key, binding });
      }
    }
    for (const row of aliases) {
      const alias = row.alias.trim(), target = row.target.trim();
      if (!alias || !target || Object.hasOwn(settings.exactAliases, alias)) { setError(t("settings.resources.duplicate")); return; }
      settings.exactAliases[alias] = target;
    }
    setBusy(true); setError("");
    try { apply(await updateAdminResourcePrices(state.revision, settings)); }
    catch (cause) { setError((cause instanceof Error ? cause.message : String(cause)) + " " + t("settings.resources.conflictHint")); }
    finally { setBusy(false); }
  };
  return <div className="grid min-w-0 grid-cols-1 gap-3 border-t pt-5">
    <div className="flex min-w-0 items-center gap-1"><h3 className="font-medium">{t("settings.resources.title")}</h3><InfoHint>{t("settings.resources.hint")} {t("settings.resources.verificationHint")}</InfoHint></div>
    {defaults && <>
      <CodexDefaultPrices draft={defaults} recommended={state?.recommendedCodexDefaults} busy={busy}
        update={next => { setDefaults(next); setDirty(true); }} />
      <FileSearchTemplate key={state?.revision} rates={rates} usd={defaults.fileSearch} busy={busy} add={addPrices} />
    </>}
    {claude && <fieldset disabled={busy} className="grid min-w-0 gap-3 rounded-md border border-slate-300 p-3 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="flex items-center gap-2 font-medium">
          <input type="checkbox" checked={claude.enabled} onChange={event => { setClaude({ ...claude, enabled: event.target.checked }); setDirty(true); }} />
          {t("settings.resources.claude.title")}
        </label>
        {state?.recommendedClaudeDefaults && <Button variant="outline" size="sm" className="h-9" isDisabled={busy}
          onPress={() => { setClaude({ ...claude, webSearch: resourceRateInput(state.recommendedClaudeDefaults!.webSearch, 1n) }); setDirty(true); }}>
          {t("settings.resources.codex.restore")}
        </Button>}
      </div>
      <label className="grid min-w-0 gap-1 text-xs sm:max-w-xs">
        {t("settings.resources.codex.webSearch")}
        <input className={inputClass} inputMode="decimal" value={claude.webSearch}
          onChange={event => { setClaude({ ...claude, webSearch: event.target.value }); setDirty(true); }} />
      </label>
    </fieldset>}
    <ImageTemplate rates={rates} busy={busy || !state} add={addPrices} />
    <PublicImageTemplate rates={rates} busy={busy || !state} add={addPrices} />
    {(["image.output", "tool.web_search"] as const).map(dimension => <datalist key={dimension} id={`codex-price-${dimension}`}>
      {(dimension === "image.output" ? ["http", "ws", "images", "images-bridge"] : ["http", "ws"]).flatMap(surface =>
        (dimension === "image.output" ? ["gpt-image-2/1024x1024/medium", ...["low","high"].flatMap(f => ["plain","mask"].map(m => `gpt-image-2/reference/${f}/${m}`))]
          : ["web_search"]).map(variant =>
          <option key={surface + variant} value={`codex-v1/${surface}/${variant}`} />))}
    </datalist>)}
    <div className="overflow-x-auto"><table className="w-full min-w-[740px] text-left text-xs">
      <thead><tr>{["model", "dimension", "variant", "price", "verification"].map(key => <th className="pb-2 pr-2" key={key}>{t(("settings.resources." + key) as MessageKey)}</th>)}<th /></tr></thead>
      <tbody>{rates.map(row => <tr key={row.id}>
        <td className="pb-2 pr-2"><input aria-label={t("settings.resources.model")} className={inputClass} value={row.model} disabled={busy} onChange={e => editRate(row.id, { model: e.target.value, bindings: "" })} /></td>
        <td className="pb-2 pr-2"><select aria-label={t("settings.resources.dimension")} className={inputClass} value={row.dimension} disabled={busy} onChange={e => editRate(row.id, { dimension: e.target.value as ResourceDimension, usd: "", bindings: "" })}>
          {(Object.keys(RESOURCE_UNITS) as ResourceDimension[]).map(key => <option key={key} value={key}>{t(("settings.resources.kind." + key) as MessageKey)}</option>)}
        </select></td>
        <td className="pb-2 pr-2"><input aria-label={t("settings.resources.variant")} className={inputClass} value={row.qualifier} disabled={busy} list={`codex-price-${row.dimension}`} placeholder="1024x1024/high" onChange={e => editRate(row.id, { qualifier: e.target.value, bindings: "" })} /></td>
        <td className="pb-2 pr-2"><input aria-label={t("settings.resources.price")} className={inputClass + " w-32"} value={row.usd} disabled={busy} inputMode="decimal" placeholder="0.00" onChange={e => editRate(row.id, { usd: e.target.value, bindings: "" })} />
          <span className="ml-1 text-muted-foreground">{t(RESOURCE_UNITS[row.dimension] === 1000000n ? "settings.resources.perMillion" : RESOURCE_UNITS[row.dimension] === 1000n ? "settings.resources.perSecond" : "settings.resources.perItem")}</span></td>
        <td className="pb-2 pr-2">{row.qualifier.startsWith("codex-v1/") && <textarea aria-label={t("settings.resources.verification")} title={t("settings.resources.verificationHint")} className={inputClass} value={row.bindings} disabled={busy} onChange={e => editRate(row.id, { bindings: e.target.value })} />}</td>
        <td className="pb-2"><Button size="sm" variant="ghost" isDisabled={busy} onClick={() => { setRates(rows => rows.filter(r => r.id !== row.id)); setDirty(true); }}>{t("common.delete")}</Button></td>
      </tr>)}</tbody>
    </table></div>
    <Button size="sm" variant="outline" className="justify-self-start" isDisabled={busy || !state} onClick={() => { setRates(rows => [...rows, { id: nextId.current++, model: "", dimension: "image.output", qualifier: "", usd: "", bindings: "" }]); setDirty(true); }}>{t("settings.resources.add")}</Button>
    <div className="flex min-w-0 items-center gap-1"><h4 className="text-sm font-medium">{t("settings.resources.aliasTitle")}</h4><InfoHint>{t("settings.resources.aliasHint")}</InfoHint></div>
    {aliases.map(row => <div key={row.id} className="grid gap-2 sm:grid-cols-[1fr_1fr_auto]">
      <input className={inputClass} aria-label={t("settings.resources.alias")} value={row.alias} disabled={busy} onChange={e => editAlias(row.id, { alias: e.target.value })} />
      <input className={inputClass} aria-label={t("settings.resources.target")} value={row.target} disabled={busy} onChange={e => editAlias(row.id, { target: e.target.value })} />
      <Button size="sm" variant="ghost" isDisabled={busy} onClick={() => { setAliases(rows => rows.filter(r => r.id !== row.id)); setDirty(true); }}>{t("common.delete")}</Button>
    </div>)}
    <Button size="sm" variant="outline" className="justify-self-start" isDisabled={busy || !state} onClick={() => { setAliases(rows => [...rows, { id: nextId.current++, alias: "", target: "" }]); setDirty(true); }}>{t("settings.resources.addAlias")}</Button>
    <p className="break-all text-xs text-muted-foreground">{t("settings.resources.publication", { revision: state?.pricingRevision ?? "—" })}</p>
    {error ? <p role="alert" className="text-sm text-red-600">{error}</p> : null}
    <div className="flex gap-2">
      <Button variant="primary" isDisabled={busy || !dirty || !state || (!!defaults && !parseCodexDefaults(defaults))} onClick={() => void save()}>{t("common.save")}</Button>
      <Button variant="outline" isDisabled={busy} onClick={() => void reload()}>{t(dirty ? "settings.resources.discardReload" : "common.reload")}</Button>
    </div>
  </div>;
}
