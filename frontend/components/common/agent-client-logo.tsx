import { AgentLogo } from "./agent-logo";
import { reportedClientAgentKey } from "@/lib/agent-client-compatibility";
import catalog from "@/lib/generated/provider-presentation.json";

// The usage registry includes products without a Model Hub routing key.
// Decorative only: the adjacent text always names the client.
export function AgentClientLogo({ client }: { client?: string | null }) {
  const asset =
    client === "workbuddy"
      ? catalog.icons.workbuddy
      : client === "codebuddy"
        ? catalog.icons.codebuddy
        : client === "gemini-cli"
          ? catalog.icons.gemini
          : undefined;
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
