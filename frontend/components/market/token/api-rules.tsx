"use client";
import { Alert, Button } from "@heroui/react";
import * as React from "react";
import { api, field, muted, useAction, useWords, type Api, type ApiMap, type Mode } from "./common";
import { type Config, type Decision } from "./settings-draft";

import { apiNames, apiIds, designationId, designationMatches } from "./endpoints";
import type { ShareProviderModelPolicy } from "../../../lib/types";
const apps = { responses: "Codex", chat: "Codex", messages: "Claude", gemini: "Gemini" };
export function ApiRules({ max, value, set }: { max: ApiMap; value: ApiMap; set: (map: ApiMap) => void }) {
  const w = useWords();
  const modes = {
    both: w("固定或透传", "Fixed or passthrough"),
    single: w("仅固定", "Fixed only"),
    passthrough: w("仅透传", "Passthrough only"),
  };
  const split =
    value.responses && value.chat && value.responses !== value.chat && ![value.responses, value.chat].includes("both");
  return (
    <fieldset className="grid gap-2">
      <legend className="mb-2 text-sm font-semibold">{w("接收的 API", "Accepted APIs")}</legend>
      {apiIds
        .filter((id) => max[id])
        .map((id) => (
          <div key={id} className="flex flex-wrap items-center justify-between gap-2">
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                checked={!!value[id]}
                onChange={(e) => {
                  const next = { ...value };
                  if (e.target.checked) next[id] = max[id];
                  else delete next[id];
                  set(next);
                }}
              />
              {apiNames[id]} <span className={muted}>{apps[id]}</span>
            </label>
            <select
              className={field + " w-40"}
              aria-label={apiNames[id] + " " + w("模型策略", "model policy")}
              disabled={!value[id] || max[id] !== "both"}
              value={value[id] ?? max[id]}
              onChange={(e) => set({ ...value, [id]: e.target.value as Mode })}
            >
              {(Object.keys(modes) as Mode[])
                .filter((m) => max[id] === "both" || m === max[id])
                .map((m) => (
                  <option key={m} value={m}>
                    {modes[m]}
                  </option>
                ))}
            </select>
          </div>
        ))}
      <p className={muted}>
        {split
          ? w(
              "Chat 和 Responses 共用 Codex。这两项策略需要不同 Share 分别供给。",
              "Chat and Responses share Codex. These policies require separate Shares.",
            )
          : w(
              "每个 API 独立匹配，卖家只需开启要接单的入口。",
              "Each API matches independently. Sellers can enable just the APIs they offer.",
            )}
      </p>
      {!Object.keys(value).length && (
        <Alert status="warning">
          {w("未选择 API，暂停接收该来源的新订单。", "No API selected. New orders from this source are paused.")}
        </Alert>
      )}
    </fieldset>
  );
}

type Lookup = {
  shareId: string;
  subdomain: string;
  identity: string;
  version: number;
  apis: Api[];
  sources: { api: Api; profile: string; driver: string; policy?: ShareProviderModelPolicy }[];
  current?: { models: string[]; apis: Api[]; expiresMs: number; explanation: string };
};
export function Designation({
  config,
  decisions,
  stage,
  changed,
}: {
  config: Config;
  decisions: Decision[];
  stage: (d: Decision[]) => void;
  changed: (revision: number, id: string) => void;
}) {
  const w = useWords();
  const [id, input] = React.useState("");
  const [source, found] = React.useState<Lookup>();
  const [form, edit] = React.useState<Decision>();
  const [evidence, note] = React.useState("");
  const [revoke, confirm] = React.useState(false);
  const { busy, error, run } = useAction();
  const without = (id: string) => decisions.filter((v) => v.shareId !== id);
  const lookup = () =>
    run(async () => {
      const shareId = designationId(id, window.location.origin);
      if (!shareId)
        throw new Error(
          w("请输入准确的 Share ID 或本站 Share 卡片链接。", "Enter a Share ID or a Share card link from this site."),
        );
      const v = await api<Lookup>("admin/verifications/" + encodeURIComponent(shareId));
      found(v);
      confirm(false);
      const prior = decisions.find((d) => d.shareId === v.shareId);
      note(Object.values(prior?.manualEvidence ?? {})[0] ?? "");
      edit(
        prior ?? {
          shareId: v.shareId,
          expectedVersion: v.version,
          identity: v.identity,
          models: v.current?.models ?? [],
          apis: v.current?.apis ?? [],
          explanation: v.current?.explanation ?? "",
          privateNote: "",
          manualEvidence: {},
          expiresMs: v.current?.expiresMs ?? Date.now() + 30 * 86400000,
        },
      );
    });
  const products = config.products.filter((p) => "router_verified" in p.sources);
  const usable = (a: Api, p: (typeof products)[number]) =>
    designationMatches(
      source?.sources.find((s) => s.api === a)?.policy,
      (p.apiRules?.router_verified ?? config.apiRules.router_verified)?.[a],
      p.model,
    );
  const matches = products.filter((p) => form?.apis.length && form.apis.every((a) => usable(a, p)));
  return (
    <details className="rounded-xl border border-slate-300 p-4 text-sm">
      <summary className="cursor-pointer font-medium">
        {w("自定义 · 本站官验", "Custom · Site verification")} {decisions.length || ""}
      </summary>
      <div className="mt-3 grid gap-3">
        <p className={muted}>
          {w(
            "输入 Share ID 或本站 Share 卡片链接核对来源。官验只确认接收资格，仍需卖家自行挂售。",
            "Enter a Share ID or a Share card link from this site. The seller must still list it.",
          )}
        </p>
        {decisions.map((d) => (
          <div key={d.shareId} className="flex flex-wrap items-center justify-between gap-2">
            <span>
              {d.shareId} · {d.models.join(", ")} · {d.apis.map((a) => apiNames[a]).join(", ")}
            </span>
            <Button size="sm" variant="outline" onPress={() => stage(without(d.shareId))}>
              {w("移出草稿", "Remove draft")}
            </Button>
          </div>
        ))}
        <div className="flex gap-2">
          <input
            aria-label="Share ID"
            placeholder={w("Share ID 或本站卡片链接", "Share ID or local Share card link")}
            className={field + " min-w-0 flex-1"}
            disabled={busy}
            value={id}
            onChange={(e) => {
              input(e.target.value);
              found(undefined);
              edit(undefined);
            }}
          />
          <Button variant="outline" onPress={lookup} isDisabled={busy || !id.trim()}>
            {w("核对来源", "Look up")}
          </Button>
        </div>
        {error && <Alert status="danger">{error}</Alert>}
        {source && form && (
          <>
            <strong>{source.subdomain}</strong>
            {source.sources.map((s) => (
              <label key={s.api} className="flex flex-wrap items-center gap-2">
                <input
                  type="checkbox"
                  checked={form.apis.includes(s.api)}
                  disabled={!form.apis.includes(s.api) && !products.some((p) => usable(s.api, p))}
                  onChange={(e) =>
                    edit({
                      ...form,
                      apis: e.target.checked ? [...form.apis, s.api] : form.apis.filter((x) => x !== s.api),
                      models: [],
                    })
                  }
                />{" "}
                {apiNames[s.api]} · {s.profile} · {s.driver} ·{" "}
                {s.policy?.mode === "single" ? s.policy.upstreamModel : w("透传", "Passthrough")}
              </label>
            ))}
            <div className="flex flex-wrap gap-3">
              {!source.sources.some((s) => products.some((p) => usable(s.api, p))) ? (
                <p className={muted}>
                  {w(
                    "没有匹配的商品。请先为本站官验来源关联模型并开启适用的 API。",
                    "No matching offer. Link a model and enable a compatible API for the verified source first.",
                  )}
                </p>
              ) : (
                form.apis.length > 0 &&
                !matches.length && (
                  <p className={muted}>
                    {w(
                      "所选 API 没有共同匹配的模型，请调整选择。",
                      "No model matches every selected API. Adjust the selection.",
                    )}
                  </p>
                )
              )}
              {matches.map((p) => (
                <label key={p.model}>
                  <input
                    type="checkbox"
                    checked={form.models.includes(p.model)}
                    onChange={(e) =>
                      edit({
                        ...form,
                        models: e.target.checked ? [...form.models, p.model] : form.models.filter((m) => m !== p.model),
                      })
                    }
                  />{" "}
                  {p.model}
                </label>
              ))}
            </div>
            <label>
              {w("公开说明", "Public explanation")}
              <input
                className={field + " w-full"}
                maxLength={200}
                value={form.explanation}
                onChange={(e) => edit({ ...form, explanation: e.target.value })}
              />
            </label>
            <label>
              {w("目录无记录时的人工核验依据（仅管理员可见）", "Private evidence if catalog is unknown")}
              <input
                className={field + " w-full"}
                maxLength={500}
                value={evidence}
                onChange={(e) => note(e.target.value)}
              />
            </label>
            <p className={muted}>
              {w(
                "人工核验不能覆盖目录明确拒绝的模型或本地模型限制。",
                "Manual evidence cannot override a catalog denial or a local model restriction.",
              )}
            </p>
            <label>
              {w("内部备注（仅管理员可见）", "Private note for administrators")}
              <input
                className={field + " w-full"}
                maxLength={1000}
                value={form.privateNote}
                onChange={(e) => edit({ ...form, privateNote: e.target.value })}
              />
            </label>
            <label>
              {w("有效期（最多 90 天）", "Valid until (up to 90 days)")}{" "}
              <input
                type="datetime-local"
                className={field}
                value={
                  form.expiresMs
                    ? new Date(form.expiresMs - new Date(form.expiresMs).getTimezoneOffset() * 60000)
                        .toISOString()
                        .slice(0, 16)
                    : ""
                }
                onChange={(e) => edit({ ...form, expiresMs: Date.parse(e.target.value) })}
              />
            </label>
            <div className="flex flex-wrap gap-2">
              <Button
                variant="outline"
                isDisabled={
                  busy ||
                  !form.apis.length ||
                  !form.models.length ||
                  form.models.some((m) => !matches.some((p) => p.model === m)) ||
                  !form.explanation.trim() ||
                  form.expiresMs > Date.now() + 90 * 86400000 ||
                  !(form.expiresMs > Date.now())
                }
                onPress={() => {
                  stage([
                    ...without(source.shareId),
                    {
                      ...form,
                      manualEvidence: evidence.trim()
                        ? Object.fromEntries(form.models.map((m) => [m, evidence.trim()]))
                        : {},
                    },
                  ]);
                  found(undefined);
                }}
              >
                {w("加入发布草稿", "Add to draft")}
              </Button>
              {source.current && (
                <Button
                  variant="outline"
                  isDisabled={busy}
                  onPress={() =>
                    revoke
                      ? run(async () => {
                          const r = await api<{ revision: number }>("admin/verifications/revoke", "POST", {
                            operationId: crypto.randomUUID(),
                            shareId: source.shareId,
                            expectedVersion: source.version,
                          });
                          changed(r.revision, source.shareId);
                          found(undefined);
                        })
                      : confirm(true)
                  }
                >
                  {revoke ? w("确认立即撤销", "Confirm revocation") : w("撤销官验", "Revoke")}
                </Button>
              )}
            </div>
          </>
        )}
      </div>
    </details>
  );
}
