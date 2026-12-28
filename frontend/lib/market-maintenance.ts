import { parseJson } from "@/lib/api";
import { authFetch } from "@/lib/auth";

export const durations = [15, 30, 60, 120, 240, 480];
export const reasons = ["upgrade", "network", "move", "other"] as const;
export type Reason = typeof reasons[number];
export type Maintenance = {
  startMs: number;
  endMs: number;
  reason: Reason;
  switched?: boolean;
  overdue?: boolean;
};
export type Plan = Maintenance & { id: string; revision: number; extended: boolean };
export type Machine = { clientId: string; label: string; plan: Plan | null };
export type Preview = {
  plan: Plan | null;
  impact: { buyers: number; shares: number; tenants: number; tokens: number };
  suggestions: Record<number, number> | null;
};

export async function maintenance<T>(path: string, data?: object, method = "POST", signal?: AbortSignal) {
  return parseJson<T>(await authFetch("/v1/market-maintenance" + path, {
    signal, cache: "no-store",
    ...(data && { method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(data) }),
  }));
}
