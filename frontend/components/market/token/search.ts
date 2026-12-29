import type { KeyRules, Model, Order, Supply, Words } from "./common";
import { usd } from "./pricing";

export const keySearch = (saved?: Pick<KeyRules, "allowWebSearch">) =>
  saved === undefined || saved.allowWebSearch === true;

export function searchReason(w: Words, offers: Pick<Supply, "searchReason">[]) {
  if (offers.some((o) => o.searchReason === null)) return "";
  if (offers.some((o) => o.searchReason === "no_price"))
    return w("没有搜索单价。", "No search price is available.");
  if (offers.some((o) => o.searchReason === "unsupported"))
    return w("这类账号不能搜索。", "This account cannot search the web.");
  return w("Client 需要升级。", "Update the Client to enable search.");
}

export const searchRate = (picos: string, ppm: number) => usd(BigInt(picos) * BigInt(ppm), 18);

export function searchRange(w: Words, models: Pick<Model, "searchPicos" | "coefficientPpm">[]) {
  const prices = models.flatMap((m) => m.searchPicos ? [BigInt(m.searchPicos) * BigInt(m.coefficientPpm)] : []);
  if (!prices.length) return w("当前没有可联网搜索的模型。", "No models in this selection offer web search.");
  const min = prices.reduce((a, b) => a < b ? a : b);
  const max = prices.reduce((a, b) => a > b ? a : b);
  return usd(min, 18) + (min === max ? "" : "–" + usd(max, 18)) + w("/次，另计 Token 费用。", " per search, plus tokens.");
}

export function searchText(w: Words, o: Pick<Order, "searchState" | "searchCount" | "status">) {
  const n = o.searchCount ?? 0;
  if (n) return w(`联网搜索 ${n} 次`, `${n} web search${n === 1 ? "" : "es"}`);
  if (o.searchState === 1) return w("没有联网搜索：Key 没开。", "No web search. It was off for this key.");
  if (o.searchState === 2) return w("没有联网搜索：这个卖家不支持。", "No web search. This seller doesn’t support it.");
  if (o.searchState === 3 && o.status !== "active")
    return w("没有计费的联网搜索。", "No web searches were billed.");
  return "";
}
