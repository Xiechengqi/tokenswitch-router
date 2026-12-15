import { AgentLogo } from "./agent-logo";
import { reportedClientAgentKey } from "@/lib/agent-client-compatibility";
import catalog from "@/lib/generated/provider-presentation.json";

// The usage registry includes products without a Model Hub routing key.
function clientAsset(client?: string | null) {
  if (client === "workbuddy") return catalog.icons.workbuddy;
  if (client === "codebuddy") return catalog.icons.codebuddy;
  if (client === "gemini-cli") return catalog.icons.gemini;
  return undefined;
}

export function hasClientLogo(client?: string | null) {
  return Boolean(clientAsset(client) || reportedClientAgentKey(client));
}

// Decorative only: the parent supplies the accessible name.
export function AgentClientLogo({ client }: { client?: string | null }) {
  const asset = clientAsset(client);
  if (!asset) return <AgentLogo agentKey={reportedClientAgentKey(client)} className="size-4" decorative />;
  if (asset.mode === "image") return <img src={asset.content} alt="" width={16} height={16} className="size-4 shrink-0 object-contain" />;
  return (
    <span
      aria-hidden
      className="inline-flex size-4 shrink-0 items-center [&>svg]:size-full"
      dangerouslySetInnerHTML={{ __html: asset.content }}
    />
  );
}
