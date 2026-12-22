"use client";

import { ChevronDown } from "lucide-react";
import { AgentClientLogo } from "@/components/common/agent-client-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  type CompatibilityApp,
  type Review,
  PROTOCOLS,
  clientName,
  compatibilityDue,
  compatibilityFor,
  summarizeClients,
  groupReviews,
} from "@/lib/agent-client-compatibility";
import type { MessageKey } from "@/lib/i18n";
import { cn } from "@/lib/utils";

function ClientName({ client }: { client: string }) {
  return (
    <span className="inline-flex items-center gap-1 whitespace-nowrap">
      <AgentClientLogo client={client} />
      {clientName(client)}
    </span>
  );
}

function ReviewRow({
  entry,
  protocols = [entry.protocol],
  conditional,
}: {
  entry: Review;
  protocols?: Review["protocol"][];
  conditional?: boolean;
}) {
  const { t, locale } = useLocaleText();
  const scope = [entry.site?.toUpperCase(), entry.minClientVersion && `Client ≥ ${entry.minClientVersion}`].filter(Boolean);
  return (
    <div className="grid min-w-0 gap-1 py-1.5">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-slate-600">
        <span className="inline-flex flex-wrap items-center gap-1 font-medium text-slate-900">
          <ClientName client={entry.client} /> {entry.clientVersion}
        </span>
        {protocols.map((protocol) => (
          <span key={protocol}>{PROTOCOLS[protocol]}</span>
        ))}
        {scope.length > 0 && (
          <span>
            {t("agentClients.conditional")} {scope.join(" · ")}
          </span>
        )}
        <span
          className={cn(
            "font-medium",
            !conditional && entry.status === "supported" && entry.verificationLevel !== "fixture_verified"
              ? "text-emerald-700"
              : "text-amber-800",
          )}
        >
          {conditional ? t("agentClients.pending") : t(`shareMarket.clientStatus.${entry.status}`)}
        </span>
        <span>{t(`shareMarket.clientVerification.${entry.verificationLevel}`)}</span>
        <time dateTime={entry.verifiedAt} className="tabular-nums">
          {entry.verifiedAt}
        </time>
        {compatibilityDue(entry.verifiedAt) && <span className="text-amber-800">{t("agentClients.due")}</span>}
      </div>
      {!!entry.capabilities.length && (
        <span className="text-slate-700">{entry.capabilities.map((key) => t(`agentClients.${key}` as MessageKey)).join(" · ")}</span>
      )}
      <p className="text-slate-600">{entry.publicLimitations[locale === "zh-CN" ? "zh" : "en"]}</p>
    </div>
  );
}

const focus =
  "cursor-pointer rounded-md focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary";
const reviewKey = (entry: Review) =>
  [entry.client, entry.protocol, entry.clientVersion, entry.profileId, entry.site, entry.minClientVersion].join("/");

function InterfaceEvidence({ input }: { input: CompatibilityApp }) {
  const { t } = useLocaleText();
  const { known, clients, candidates, conditional } = compatibilityFor(input);
  const pending = candidates.filter((candidate) => !conditional.some((row) => row.client === candidate.key));
  const label = input.app === "claude" ? "Anthropic" : input.app === "codex" ? "OpenAI" : input.app === "gemini" ? "Gemini" : input.app;
  return (
    <section className="grid min-w-0 gap-1 border-t border-slate-200 py-2">
      <div className="flex flex-wrap items-center gap-2">
        <strong className="font-semibold">{label} API</strong>
        {input.blocked && <span className="text-amber-800">{t(`agentClients.${input.blocked}`)}</span>}
        {input.restriction && <span className="text-slate-700">{t(`agentClients.${input.restriction}`)}</span>}
      </div>
      {!known && !input.blocked && <span>{t("agentClients.unknown")}</span>}
      {groupReviews(clients).map(({ entry, protocols }) => (
        <div key={reviewKey(entry)}>
          <ReviewRow entry={entry} protocols={protocols} />
          {entry.history.length > 0 && (
            <details>
              <summary className={cn("text-slate-600", focus)}>
                {t("agentClients.previous")} ({entry.history.length})
              </summary>
              {entry.history.map((old) => (
                <ReviewRow key={reviewKey(old)} entry={old} />
              ))}
            </details>
          )}
        </div>
      ))}
      {conditional.map((entry) => (
        <ReviewRow key={reviewKey(entry)} entry={entry} conditional />
      ))}
      {!!pending.length && (
        <div className="grid gap-1.5 text-slate-600">
          <p>
            <span className="font-medium">{t("agentClients.pending")}</span> · {t("agentClients.pendingHint")}
          </p>
          <ul className="flex flex-wrap gap-x-4 gap-y-1">
            {pending.map(({ key, protocols }) => (
              <li key={key} className="inline-flex flex-wrap items-center gap-x-1.5">
                <ClientName client={key} />
                <span className="text-[11px]">{protocols.map((p) => PROTOCOLS[p]).join(" / ")}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}

export function AgentClientSummary({ apps }: { apps: CompatibilityApp[] }) {
  const { t } = useLocaleText();
  const active = apps.filter((item) => !item.blocked).map((item) => compatibilityFor(item));
  const clients = summarizeClients(active.flatMap((item) => item.clients));
  const candidates = [...new Set(active.flatMap((item) => item.candidates.map((c) => c.key)))];
  const groups = [
    {
      label: t("shareMarket.clientStatus.supported"),
      tone: "text-emerald-700",
      rows: clients.filter((c) => c.status === "supported" && c.verificationLevel !== "fixture_verified"),
    },
    {
      label: t("shareMarket.clientStatus.partial"),
      tone: "text-amber-800",
      rows: clients.filter((c) => c.status === "partial" && c.verificationLevel !== "fixture_verified"),
    },
    { label: t("agentClients.fixture"), tone: "text-slate-600", rows: clients.filter((c) => c.verificationLevel === "fixture_verified") },
  ];
  const restrictions = [...new Set(apps.flatMap((a) => (!a.blocked && a.restriction ? [a.restriction] : [])))];
  const pendingOnly = active.some((item) => item.known) && !active.some((item) => item.clients.length);
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs leading-5 text-slate-600">
      <span className="font-medium text-slate-700">{t("agentClients.title")}</span>
      {groups.map(
        ({ label, tone, rows }) =>
          rows.length > 0 && (
            <span key={label} className="inline-flex flex-wrap items-center gap-x-2 gap-y-1 text-slate-800">
              <span className={tone}>
                {label} {rows.length}
              </span>
              {rows.map((client) => (
                <ClientName key={client.client} client={client.client} />
              ))}
            </span>
          ),
      )}
      {!clients.length &&
        (pendingOnly && candidates.length ? (
          <>
            <span>{t("agentClients.pending")}</span>
            {candidates.slice(0, 3).map((key) => (
              <ClientName client={key} key={key} />
            ))}
            {candidates.length > 3 && <span>+{candidates.length - 3}</span>}
          </>
        ) : (
          <span>
            {!active.length
              ? t(`agentClients.${apps[0]?.blocked ?? "inactive"}`)
              : active.some((item) => item.known)
                ? t("agentClients.noSupport")
                : t("agentClients.unknown")}
          </span>
        ))}
      {restrictions.map((key) => (
        <span key={key} className="text-amber-800">
          {t(`agentClients.${key}`)}
        </span>
      ))}
    </span>
  );
}

export function AgentClientSupport({ apps }: { apps: CompatibilityApp[] }) {
  const { t } = useLocaleText();
  return (
    <details className="group/clients min-w-0 rounded-lg border border-input bg-white text-xs leading-5" data-agent-compatibility>
      <summary
        className={cn(
          "flex min-h-9 list-none items-center justify-between gap-2 px-3 py-2 hover:bg-slate-50 [&::-webkit-details-marker]:hidden",
          focus,
        )}
      >
        <AgentClientSummary apps={apps} />
        <ChevronDown aria-hidden className="size-4 shrink-0 text-slate-600 group-open/clients:rotate-180" />
      </summary>
      <div className="min-w-0 px-3 pb-2">
        {apps.map((input) => (
          <InterfaceEvidence key={input.app} input={input} />
        ))}
        <p className="text-slate-600">{t("agentClients.note")}</p>
      </div>
    </details>
  );
}
