import { authFetch } from "@/lib/auth";
import { parseJson } from "@/lib/api";
import type { MarketPaymentChannel, MarketPaymentChannelRollout } from "@/lib/market-wallet-api";

const base = "/v1/admin/market-perpay";
export type PerpayConfig = { origin: string; clientId: string; siteId: string; webhookKeyId: string };
export type PerpayOrder = {
  paymentReport?: import("./market-wallet-api").TopupPaymentReport | null;
  id: string; merchantNo: string; gatewayId: string | null; status: string; payMinor: number; creditMinor: number;
  cnyFen: number; payableFen: number | null; receivedFen: number | null; basis: string | null; payment: string | null;
  review: string | null; version: number; checkedAt: string | null; createdAt: string; cursor: number;
  journalId: string | null; error: string | null; rateMicros: number; reversedMinor: number; eventId: string | null;
  relatedOrderId: string | null; failures: number; userId: string; availableMinor: number;
  refundRef: string | null; refundMinor: number | null; checkout: string | null; refund: string | null; notifiedVersion: number;
  lastActor: string | null; lastReason: string | null; correctionOrderId: string | null;
};
export type PerpaySummary = {
  channel: MarketPaymentChannel | null; config?: PerpayConfig; routerOrigin: string; notifyUrl?: string;
  creditPaused?: boolean; orphans?: number; orders: PerpayOrder[];
  stats?: { requests: number; unknown: number; busy: number; review: number };
  health?: { due: number; oldestSeconds: number; rejected: number; lastLookupMs: number;
    sourceAgeSeconds: number | null; fetchedAgeSeconds: number | null; fxReady: boolean };
  exceptions?: { id: string; outcome: string; time: string }[];
  capacity?: { fen: number; total: number; busy: number }[];
};
export type PerpayDecision = {
  action: "check" | "credit" | "refund" | "reverse" | "resolve"; expectedVersion: number; expectedReceivedFen: number | null;
  creditReceived?: boolean;
  evidence?: string; reason?: string; relatedOrderId?: string; unassignedConfirmed?: boolean; amountMinor?: number; expectedShortfallMinor?: number;
};
export type PerpayPreview = { principalMinor?: number; feeMinor?: number; shortfallMinor?: number; fromWalletMinor?: number; blocked?: boolean };
type CreditBlock = "terms" | "amount" | "manual" | "risk" | "frozen";
export type PerpayComparison = {
  dueFen: number; receivedFen: number; creditMinor: number; feeMinor: number;
  receivedBlock: CreditBlock | null; orderBlock: CreditBlock | "short" | null;
};
export type PerpayMode = MarketPaymentChannelRollout | "pause" | "resume";

async function request<T>(path: string, body?: unknown, method = "PUT") {
  return parseJson<T>(await authFetch(base + path, body === undefined ? { cache: "no-store" } : {
    method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body), cache: "no-store",
  }));
}

export function perpaySummary(order = "", before?: number) {
  const params = new URLSearchParams();
  if (order) params.set("order", order);
  if (before != null) params.set("before", String(before));
  return request<PerpaySummary>(params.size ? "?" + params.toString() : "");
}

export function perpaySave(input: PerpayConfig & { apiSecret: string; webhookSecret: string; expectedVersion: number }) {
  return request<{ ready: boolean }>("", input);
}
export function perpayMode(mode: PerpayMode, expectedVersion: number) {
  return request("/rollout", { mode, expectedVersion });
}
export function perpayDecide(order: string, decision: PerpayDecision, dryRun: boolean) {
  return request<PerpayPreview>("/orders/" + encodeURIComponent(order), { ...decision, dryRun }, "POST");
}
export function perpayCompare(order: PerpayOrder) {
  return request<PerpayComparison>("/orders/" + encodeURIComponent(order.id), {
    action: "credit", expectedVersion: order.version, expectedReceivedFen: order.receivedFen, dryRun: true,
  }, "POST");
}
export function perpayEvent(id: string) {
  return request<{ eventId: string; orderId: string; eventType: string; version: number }>("/events/" + encodeURIComponent(id));
}
