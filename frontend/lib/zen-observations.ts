export type ZenObservation = {
  client: "opencode" | "codex" | "claude-code" | "other";
  version: string | null;
  atMs: number;
  surface: "chat" | "responses" | "messages";
  operation: "text" | "tool_call" | "request";
  outcome: "completed" | "cancelled" | "local_cooldown" | "local_capacity" | "preflight"
    | "transport" | "rate_limit" | "access" | "stream_error" | "upstream_error" | "incomplete"
    | "refused" | "unverified" | "free_lane_gate" | "free_usage_limit" | "free_tier_gate"
    | "region_rejected" | "front_proxy_refused";
  cause: "free_lane_gate" | "access" | "rate_limit" | null;
  upstreamStatus: number | null;
  attempts: number;
  modelCheck: "unknown" | "matched" | "mismatch";
  waitUntilMs: number | null;
  firstTokenMs: number | null;
  retryable: boolean | null;
};

export type ZenSnapshot = {
  version: 1;
  model: string;
  app: "codex" | "claude";
  windowMs: number;
  observations: ZenObservation[];
};

// Absence of evidence is distinct from a failed request and from an older
// Client that does not provide the private endpoint at all.
export function zenHistory(snapshot: ZenSnapshot, app: string, model: string, now: number) {
  if (snapshot?.version !== 1 || snapshot.model !== model || snapshot.app !== app ||
      snapshot.windowMs !== 600_000 || !Array.isArray(snapshot.observations)) return null;
  return snapshot.observations
    .filter(item => item?.atMs > now - snapshot.windowMs && item.atMs <= now + 60_000)
    .sort((a, b) => b.atMs - a.atMs);
}
