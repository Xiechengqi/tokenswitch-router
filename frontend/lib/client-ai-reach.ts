export const AI_SERVICES = [
  { key: "claude", name: "Claude" },
  { key: "openai", name: "OpenAI" },
] as const;

type Service = (typeof AI_SERVICES)[number]["key"];
type Result = { state: "ok" | "blocked" | "unknown"; checkedAt: number | null };
export type ClientAiReach = Partial<Record<Service, Result>>;

function validResult(value: unknown): value is Result {
  if (!value || typeof value !== "object" || !("state" in value) || !("checkedAt" in value)) return false;
  return value.state === "unknown" ? value.checkedAt === null
    : (value.state === "ok" || value.state === "blocked") && Number.isSafeInteger(value.checkedAt);
}

export function validAiReach(value: unknown): value is ClientAiReach {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  return AI_SERVICES.every(({ key }) => !(key in value) || validResult((value as ClientAiReach)[key]));
}

// Older Routers omit the entire result. Only the Router evaluates freshness.
export function aiResult(reach: ClientAiReach | undefined, key: Service): Result {
  const result = reach?.[key];
  return validResult(result) ? result : { state: "unknown", checkedAt: null };
}

export function hasAiReach(reach?: ClientAiReach) {
  return AI_SERVICES.some(({ key }) => aiResult(reach, key).state !== "unknown");
}

/** Names of the services this Client is confirmed unable to reach. */
export function blockedAiServices(reach?: ClientAiReach): string[] {
  return AI_SERVICES.filter(({ key }) => aiResult(reach, key).state === "blocked").map(({ name }) => name);
}

export function matchesAiReach(reach: ClientAiReach | undefined, required: readonly Service[]) {
  return required.every(key => aiResult(reach, key).state === "ok");
}
