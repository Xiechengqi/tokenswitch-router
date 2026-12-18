import { AgentClientLogo } from "@/components/common/agent-client-logo";
import { AgentLogo } from "@/components/common/agent-logo";
import { AGENT_DISPLAY_NAMES, isAgentKey } from "@/lib/agent-detection";
import { AgentClientSummary, AgentClientSupport } from "@/components/dashboard/agent-client-support";
import { marketCompatibilityApp, reportedClientLabel } from "@/lib/agent-client-compatibility";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ShareMarketAppCapability, ShareMarketRentAppService } from "@/lib/types";

export function VerifiedClientsLine({ apps, className }: { apps: readonly ShareMarketAppCapability[]; className?: string }) {
  return apps.length ? (
    <div className={className}>
      <AgentClientSummary apps={apps.map(marketCompatibilityApp)} />
    </div>
  ) : null;
}

export function VerifiedClientsDetail({ app, capabilities }: { app: ShareMarketRentAppService; capabilities: ShareMarketAppCapability[] }) {
  // Keep compatibility metadata out of the signed price and service snapshot.
  const matching = capabilities.filter((item) => item.app === app.app);
  const live = matching.length === 1 && matching[0].providerType === app.providerType ? matching[0] : undefined;
  const input = live ? marketCompatibilityApp({ ...live, ...app }) : { app: app.app };
  return <AgentClientSupport apps={[input]} />;
}

/**
 * The Agent client the seller's Server recognised for one request log, from
 * the caller's own headers. When the Server reported none (or "other"), the
 * Agent the Router recognised on its own side stands in. Renders nothing when
 * neither is known.
 */
export function ReportedClient({ family, version, agentKey }: {
  family?: string | null;
  version?: string | null;
  agentKey?: string | null;
}) {
  const { t } = useLocaleText();
  const label = reportedClientLabel(family, version);
  if (!label) {
    if (!isAgentKey(agentKey)) return null;
    return (
      <span className="inline-flex items-center gap-1" title={t("dashboard.requestClientRouter")}>
        <AgentLogo agentKey={agentKey} className="size-4" decorative />
        {AGENT_DISPLAY_NAMES[agentKey]}
      </span>
    );
  }
  return (
    <span className="inline-flex items-center gap-1" title={t("dashboard.requestClient")}>
      <AgentClientLogo client={family} />
      {label}
    </span>
  );
}
