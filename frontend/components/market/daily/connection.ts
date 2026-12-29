import type { CoreShareApp } from "../../../lib/share-app";
import { toolNames } from "../token/setup";
import type { Subscription, Words } from "./model";

export type Call = { atMs: number; ok: boolean; status: number; tool: CoreShareApp | null; model: string };
export type TestWindow = { from: number; until: number };

export function firstUse(s: Pick<Subscription, "status" | "outage" | "everUsed">) {
  return s.status === "active" && !s.outage && s.everUsed === false;
}

/** Tests and curl both arrive without a tool name. Older logs only record seconds. */
export function ownTest(call: Call, tests: TestWindow[]) {
  return !call.tool && tests.some(({ from, until }) =>
    call.atMs >= Math.floor(from / 1000) * 1000 && call.atMs <= until);
}

// Only use upstream text to classify the failure. Never return it to the page.
export function failureCause(status: number, reason = "") {
  if (/offline|tunnel-reconnecting|share-tunnel-connection-lost|disconnected|not online|离线/i.test(reason) || status === 404) return "offline";
  if (/time[ _-]?out|timed out|超时/i.test(reason) || status === 408 || status === 504) return "timeout";
  if (/quota.busy|rate.limit|overload|concurren|busy|繁忙|限流/i.test(reason)) return "busy";
  if (/quota|tokens.exhausted|额度/i.test(reason) || status === 402) return "quota";
  if (/model.blocked|model.filtered|upstream/i.test(reason)) return "upstream";
  if (status === 401 || status === 403 || /unauthori|access is required|api token|未授权/i.test(reason)) return "auth";
  if (status === 429 || status === 503) return "busy";
  return "upstream";
}

export function failureHint(cause: ReturnType<typeof failureCause>, w: Words) {
  return {
    offline: w("Share 离线了，等恢复在线后再试。", "The Share is offline. Try again when it is back online."),
    quota: w("额度已用完，请查看订阅里的可用额度和重置时间。", "Quota is used up. Check your subscription for the balance and reset time."),
    auth: w("还没有获得授权。请核对账户和 API Key，刚开通可稍后再试。", "Access is not authorized yet. Check your account and API key. If you just subscribed, try again shortly."),
    busy: w("Share 繁忙或被限流，请减少并发，稍后再试。", "The Share is busy or rate limited. Send fewer requests at once and try again shortly."),
    timeout: w("连接超时，请检查网络后重试。", "The connection timed out. Check your network and try again."),
    upstream: w("上游拒绝了请求，请核对模型。仍有问题，可在『我的订阅』里联系卖家。", "The upstream service rejected the request. Check the model. If the problem continues, contact the seller in My subscriptions."),
  }[cause];
}

export function callLine(call: Call | undefined, since: number, now: number, w: Words) {
  if (!call) return now - since < 90_000
    ? w("等待你的工具发出第一次请求…", "Waiting for the first request from your tool…")
    : w("还没收到请求。请新开终端，按顺序执行上面的每一步，并确认工具里没有登录别的账号。", "No request yet. Open a new terminal, run every step above in order, and check that your tool isn't signed in to another account.");
  const tool = call.tool && toolNames[call.tool];
  if (!call.ok) return (tool
    ? w(`收到 ${tool} 的请求，但失败了（HTTP ${call.status}）。`, `The request from ${tool} failed (HTTP ${call.status}). `)
    : w(`收到一次请求，但失败了（HTTP ${call.status}）。`, `A request arrived but failed (HTTP ${call.status}). `))
    + failureHint(failureCause(call.status), w);
  const minutes = Math.floor((now - call.atMs) / 60_000);
  return [
    tool ? w(`已收到 ${tool} 的请求`, `Received a request from ${tool}`) : w("已收到请求", "Received a request"),
    call.model,
    minutes > 0 ? w(`${minutes} 分钟前`, `${minutes} min ago`) : w("刚刚", "just now"),
  ].filter(Boolean).join(" · ");
}
