import { AgentLogo } from "@/components/common/agent-logo";
import {
  type VerifiedClient,
  reportedClientAgentKey,
  reportedClientLabel,
  usableClientsForShare,
  verifiedClientsFor,
} from "@/lib/agent-client-compatibility";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";

type AppRef = { app: string; providerType?: string | null };

function clientTitle(client: VerifiedClient, t: ReturnType<typeof useLocaleText>["t"]) {
  return [
    `${client.displayName} ${client.clientVersion}`,
    t(`shareMarket.clientStatus.${client.status}`),
    t(`shareMarket.clientVerification.${client.verificationLevel}`),
    client.verifiedAt,
  ].filter(Boolean).join(" · ");
}

/**
 * One quiet line on a market card naming the Agent clients the seller's Server
 * has reviewed for this Share's Provider types. Renders nothing when none are
 * known, so an older Server or a custom Provider keeps the card unchanged.
 */
export function VerifiedClientsLine({ apps, className }: { apps: readonly AppRef[]; className?: string }) {
  const { t } = useLocaleText();
  const clients = usableClientsForShare(apps);
  if (!clients.length) return null;
  const label = t("shareMarket.catalog.verifiedClients");
  return (
    <p
      className={cn("flex min-w-0 items-center gap-1.5 text-[11px] text-slate-500", className)}
      title={`${label}\n${clients.map((client) => clientTitle(client, t)).join("\n")}`}
    >
      <span className="shrink-0 whitespace-nowrap">{label}</span>
      <span className="flex min-w-0 items-center gap-2 truncate">
        {clients.map((client) => (
          <span key={client.client} className="inline-flex min-w-0 items-center gap-1 whitespace-nowrap text-slate-700">
            <AgentLogo agentKey={client.agentKey} decorative />
            {client.displayName}
          </span>
        ))}
      </span>
    </p>
  );
}

/** Every reviewed client for one App, with its version, status and evidence level. */
export function VerifiedClientsDetail({ app }: { app: AppRef }) {
  const { t } = useLocaleText();
  const clients = verifiedClientsFor(app);
  if (!clients.length) return null;
  return (
    <ul className="grid gap-0.5">
      {clients.map((client) => (
        <li key={client.client} className="flex min-w-0 flex-wrap items-center gap-x-1.5 text-muted-foreground">
          <AgentLogo agentKey={client.agentKey} decorative />
          <span className="font-medium text-foreground">{client.displayName} {client.clientVersion}</span>
          <span>· {t(`shareMarket.clientStatus.${client.status}`)}</span>
          <span>· {t(`shareMarket.clientVerification.${client.verificationLevel}`)}</span>
          {client.verifiedAt ? <span className="tabular-nums">· {client.verifiedAt}</span> : null}
        </li>
      ))}
    </ul>
  );
}

/**
 * The Agent client the seller's Server recognised for one request log, from
 * the caller's own headers. Renders nothing when none was reported.
 */
export function ReportedClient({ family, version }: { family?: string | null; version?: string | null }) {
  const { t } = useLocaleText();
  const label = reportedClientLabel(family, version);
  if (!label) return null;
  return (
    <span className="inline-flex items-center gap-1" title={t("dashboard.requestClient")}>
      <AgentLogo agentKey={reportedClientAgentKey(family)} decorative />
      {label}
    </span>
  );
}
