import { roundWalletUnits } from "@/lib/market-wallet-money";
import { currentPageHref, historyStateForQueryRewrite, replaceCurrentSearch } from "@/lib/url-search";
import type { Words } from "./common";
import { modelName, requestText } from "./model-groups";

export type Conversation = {
  id: string;
  keyIds: string[];
  models: string[];
  tool: string | null;
  firstMs: number;
  lastMs: number;
  requests: number;
  failed: number;
  tokens: number;
  paidUnits: string;
  active: number;
};

export type UsageMode = "conversations" | "requests";
const storageKey = (user: string) => "tokenswitch_token_market_history:" + user;

export function readMode(user: string): UsageMode {
  try {
    if (localStorage.getItem(storageKey(user)) === "requests") return "requests";
  } catch {
    // Storage may be unavailable.
  }
  return "conversations";
}

export function saveMode(user: string, mode: UsageMode) {
  try {
    localStorage.setItem(storageKey(user), mode);
  } catch {
    // Keep the in-memory choice for this visit.
  }
}

export function usageMode(preferred: UsageMode, receipt: string, search: string, status: string): UsageMode {
  return receipt || search.trim() || status ? "requests" : preferred;
}

export function openConversation(id: string) {
  const href = currentPageHref(location.href, (p) => {
    p.set("view", "usage");
    p.set("conversation", id);
    p.delete("order");
  });
  history.pushState({ ...historyStateForQueryRewrite(history.state), tokenConversation: id }, "", href);
}

export function closeConversation(id: string, leave: () => void) {
  if (history.state?.tokenConversation === id) history.back();
  else {
    // A shared link may have no previous page on this site.
    replaceCurrentSearch((p) => p.delete("conversation"));
    leave();
  }
}

const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });

export function conversationText(c: Conversation, w: Words, locale: string, model = "", now = Date.now()) {
  const first = new Date(c.firstMs);
  const last = new Date(c.lastMs);
  const day = (d: Date) => d.toLocaleDateString(locale, { month: "short", day: "numeric" });
  const clock = (d: Date) => d.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const other = /^d\d+:/.test(c.id);
  const end = last.toDateString() === new Date(now).toDateString() ? w("今天", "Today") : day(last);
  const time = other ? day(last) : first.toDateString() === last.toDateString()
    ? `${clock(first)}–${clock(last)}`
    : `${day(first)} ${clock(first)} – ${end} ${clock(last)}`;
  const count = c.models.length;
  const name = modelName(model || c.models[0]);
  const title = other ? w("零散请求", "Other requests") : c.tool ||
    (count > 1 ? w(`${name} 等 ${count} 个`, `${name} + ${count - 1} more`) : name);
  const paid = roundWalletUnits(c.paidUnits, 4).replace(/(\.\d\d)00$/, "$1");
  const requests = requestText(w, c.requests);
  return {
    title, time, paid, requests,
    note: model && count > 1 ? w("含其他模型", "Includes other models") : "",
    tokens: compact.format(c.tokens),
    failed: c.failed ? w(`失败 ${c.failed} 次`, `${c.failed} failed`) : "",
    active: c.active ? w("进行中", "In progress") : "",
    summary: w(`这次对话：${time}，${c.requests.toLocaleString()} 次，${paid}`, `Conversation · ${time} · ${requests} · ${paid}`),
  };
}
