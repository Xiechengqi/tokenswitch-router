import type { KeyInfo, Model, Spend, Words } from "./common";
import { messages, type AppLocale } from "@/lib/i18n";
import { offerStatus } from "./model-groups";
import { hasTrial } from "./spend-copy";

export function pauseText(w: Words, reason: unknown) {
  const locale = w("zh-CN", "en") as AppLocale;
  if (reason === "market_closed") return messages[locale]["market.token.closed"];
  if (reason === "token_market_buyer_paused") return messages[locale]["market.token.buyerPaused"];
}

export type Step = "key" | "funds" | "connect";
export type Progress = { done: Step[]; current: Step; /** The key to connect a tool with. */ key?: KeyInfo };

const offersTrial = (offer: Model) => (offer.endpoints ?? [offer]).some((m) => m.trialAvailable);

/** Cards compare all suppliers. A drawer row passes just its own supplier. */
export function trialOffer(offers: readonly Model[], user?: string, spend?: Spend) {
  if (!user || hasTrial(spend)) return offers.find(offersTrial);
}

/** Prefer a trial on first open, without undoing a buyer's supplier choice. */
export function openingOffer(lead: Model, trial?: Model, chosen?: Model) {
  if (!trial) return lead;
  return chosen ?? (offersTrial(lead) ? lead : trial);
}

export function firstKeyOffer(models: Model[], user?: string, spend?: Spend) {
  const ready = models.filter(m => offerStatus(m, true) === "ready");
  return ready.length ? openingOffer(ready[0], trialOffer(ready, user, spend)) : undefined;
}

export function keyHint(w: Words, guest: boolean, trial: boolean) {
  if (trial) {
    return guest
      ? w("点开标有「可试用」的模型，登录后创建 Key。", "Open a model marked “Free trial”, then sign in to create a key.")
      : w("点开标有「可试用」的模型，再点“获取 API Key”。", "Open a model marked “Free trial”, then choose “Get an API key”.");
  }
  return guest
    ? w("点开下面任意模型看价格和接入方法，登录后创建 Key。", "Open any model below for its price and setup. Sign in to create a key.")
    : w("点开下面任意模型，再点“获取 API Key”。", "Open any model below, then choose “Get an API key”.");
}

/** How far a buyer is from a first call through a key. Null once a key has been
 * used: whoever got that far needs no guide. `low` is too little to call with. */
export function firstCall(keys: KeyInfo[], low: boolean, trial = false): Progress | null {
  keys = keys.filter((key) => !key.subscriptionId);
  if (keys.some((key) => key.lastUsedMs)) return null;
  const key = keys.find((one) => one.state === "active");
  const done: Step[] = [];
  if (key) done.push("key");
  if (!low && !trial) done.push("funds");
  return { done, current: !key ? "key" : low && !trial ? "funds" : "connect", key };
}
