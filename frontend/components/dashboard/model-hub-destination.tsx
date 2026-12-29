// Where requests go: the sentence above a rule, and the answer of a preview.
// Kept free of HeroUI so both can be rendered in unit tests.
import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import { DEFAULT_MODEL_ROUTING_LAYER, modelRoutingErrorMessageKey } from "@/lib/model-routing";
import { isRetryDue, shareDisplayName, type ProtocolOutlet } from "@/lib/model-routing-view";
import type { ModelRoutingResolveResponse } from "@/lib/types";
import { cn } from "@/lib/utils";
import { targetReason } from "./model-hub-share-queue";
import { modelHubLayerName } from "./model-hub-tool-list";

type Translate = ReturnType<typeof useLocaleText>["t"];

/** Where requests go right now, as one sentence with the Share name in bold. */
export function OutletSentence({ outlet, t }: { outlet: ProtocolOutlet; t: Translate }) {
  const { rules, wildcard, targets, current, balanced, ready } = outlet;
  if (!rules.length) return t("gateway.now.noRules");
  if (!wildcard) return t("gateway.now.exactOnly");
  const target = current ?? outlet.lastResort;
  if (!target) return t(outlet.allExhausted ? "gateway.quota.used" : "gateway.now.noneReady");
  if (balanced && ready > 1) return t("gateway.now.balanced", { count: ready });
  const first = targets[0];
  const mark = "\u0000";
  const text = !current
    ? t(isRetryDue(target.cooldown) ? "gateway.now.retryDue" : target.cooldown?.scope === "account" ? "gateway.now.lastResortAccount" : "gateway.now.lastResortRoute", { name: mark })
    : current !== first
    ? t("gateway.now.fallback", { name: mark, first: shareDisplayName(first.share, first.shareId), reason: targetReason(first, t) })
    : t(targets.length > 1 ? "gateway.now.withBackup" : "gateway.now.single", { name: mark });
  const [before, after] = text.split(mark);
  return <>{before}<strong className="font-mono font-semibold text-slate-900">{shareDisplayName(target.share, target.shareId)}</strong>{after}</>;
}

const CANDIDATE_STATUS_KEYS: Record<ModelRoutingResolveResponse["candidates"][number]["status"], MessageKey> = {
  eligible: "modelHub.agent.resolve.status.eligible",
  last_resort: "modelHub.agent.resolve.status.last_resort",
  offline: "modelHub.agent.resolve.status.offline",
  circuit_open: "modelHub.agent.resolve.status.circuit_open",
  missing: "modelHub.agent.resolve.status.missing",
  app_unavailable: "modelHub.agent.resolve.status.app_unavailable",
  unauthorized: "modelHub.agent.resolve.status.unauthorized",
};

/** The saved configuration's answer, with no request sent. */
export function ResolveResult({ result, protocol, name, t }: { result: ModelRoutingResolveResponse; protocol: string; name: (id: string) => string; t: Translate }) {
  const layer = modelHubLayerName(result.matchedLayer === "agent" && result.agentKey ? result.agentKey : DEFAULT_MODEL_ROUTING_LAYER, t);
  const rule = result.matchedWildcard || result.ruleModel === "*" ? t("gateway.rule.others") : result.ruleModel || result.model;
  const errorKey = result.error ? modelRoutingErrorMessageKey(result.error.code, result.error.details) : null;
  const first = result.candidates.find(candidate => candidate.status === "eligible")
    ?? result.candidates.find(candidate => candidate.status === "last_resort");
  return (
    <div className="grid min-w-0 gap-2.5 rounded-lg border border-slate-300 p-3.5" role="status">
      <p className="font-semibold text-slate-900 [overflow-wrap:anywhere]">
        {!result.matched ? t("modelHub.agent.resolve.unmatched") : first ? t("gateway.test.goes", { name: name(first.targetShareId) }) : t("gateway.tools.noneReady")}</p>
      {result.matched ? <p className="text-xs text-slate-500 [overflow-wrap:anywhere]">{layer} › {protocol} › {rule}</p> : null}
      {result.error ? <p className="text-danger">{errorKey ? t(errorKey) : result.error.message || result.error.code}</p> : null}
      {result.candidates.length ? <ol className="grid gap-1.5" aria-label={t("modelHub.agent.resolve.candidates")}>
        {result.candidates.map((candidate, index) => <li key={`${candidate.targetShareId}:${index}`} className="flex min-w-0 flex-wrap items-baseline gap-x-2 [overflow-wrap:anywhere]">
          <span className="w-4 text-xs tabular-nums text-slate-400">{candidate.position + 1}</span>
          <span className="font-mono text-[13px] text-slate-900">{name(candidate.targetShareId)}</span>
          <span className={cn("text-xs", candidate.status === "eligible" ? "text-emerald-700" : "text-slate-500")}>
            {t(CANDIDATE_STATUS_KEYS[candidate.status] || "modelHub.agent.resolve.status.missing")}
            {candidate === first ? ` · ${t("modelHub.agent.resolve.first")}` : ""}
          </span>
        </li>)}
      </ol> : null}
    </div>
  );
}
