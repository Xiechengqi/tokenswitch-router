import type { RentalTone } from "@/components/dashboard/share-market/rental-ui";
import copy from "@/lib/token-listing.json";
import type { Supply, Words } from "./common";
import type { OfferChange, ScheduleFeed } from "./schedule";
import { apiNames } from "./endpoints";
import { modelName, requestText, unlistedModelName } from "./model-groups";
import { officialPriceText, priceBadge, sellerPrice, shortDay } from "./pricing";
import { providerName } from "./suppliers";

export function supplyGroups(feed?: ScheduleFeed & { items: Supply[] }) {
  const groups = new Map<string, Supply[]>();
  for (const row of feed?.items ?? []) {
    const s = {
      ...row,
      serverNowMs: feed?.serverNowMs,
      schedule: feed?.scheduleVersion === 1 ? feed.schedules?.[row.shareId] : undefined,
    };
    if (
      !s.authorized &&
      !s.stopped &&
      s.available &&
      s.syncState !== "removed" &&
      s.schedule?.problem === "schedule_unconfirmed"
    )
      s.reason = "schedule_unconfirmed";
    groups.set(s.shareId, [...(groups.get(s.shareId) ?? []), s]);
  }
  return groups;
}

export const isListed = (list: Supply[]) =>
  list.some((x) => x.stopped || x.authorized || x.reason === "syncing" || x.reason === "schedule_unconfirmed");

export const canKeepGrant = (s: Supply) => !!s.schedule?.confirmed && s.authorized && !s.needsConsent;

/** An earlier listing that has to be confirmed again, even when nothing is edited. */
export const mustRenew = (s: Supply) =>
  s.authorized &&
  ((!!s.policy?.expiresAt && s.policy.expiresAt <= (s.serverNowMs ?? Date.now())) || s.schedule?.confirmed === false);

export function rentedClientText(w: Words, client: NonNullable<Supply["rentedClient"]>) {
  const label = w("租用的 Client", "Rented Client");
  if (!client.endingAt) return label;
  const end = new Date(client.endingAt * 1000);
  const date = [end.getMonth() + 1, end.getDate()].map((n) => String(n).padStart(2, "0")).join("-");
  return label + w(" 到 ", " until ") + date;
}

export function listingParallel(s: Supply) {
  if (s.policy) return String(s.policy.parallelLimit ?? "");
  const limit = s.shareParallelLimit ?? 0;
  return String(limit > 0 ? Math.min(3, limit) : 3);
}

export function busyHint(w: Words, s: Supply) {
  const n = s.busyToday ?? 0;
  const limit = s.policy?.parallelLimit;
  if (!s.authorized || s.stopped || n <= 0 || (limit !== 1 && limit !== 2)) return;
  const count = requestText(w, n);
  return w(
    `今天市场上这些模型有 ${count}因为卖家都在忙没接上，可以调高并发。`,
    `Today the market missed ${count} for these models because all sellers were busy. You can raise your parallel limit.`,
  );
}

export const offersOf = (list: Supply[]) => list.filter((x) => x.eligible && x.api && x.model && x.supplier && x.quote);
export const targetId = (r: Supply) => JSON.stringify([r.api, r.supplier, r.model]);

const declined = (s: Supply) => s.schedule?.declined?.some(([api, model]) => api === s.api && model === s.model);

/** Only suggest an API for a model already sold by this Share through the same supplier. */
export function extraApiOffers(rows: Supply[]) {
  const offers = offersOf(rows);
  return offers.filter((r) =>
    r.authorized && r.schedule?.confirmed && !r.stopped && !r.needsConsent && !r.selected && !declined(r) &&
    offers.some((sold) => sold.selected && sold.model === r.model && sold.supplier === r.supplier),
  );
}

/** Keep the original quote order for submission, regardless of display or click order. */
export function listingSelection(offers: Supply[], initial: string[], chosen: string[], follow: Supply["api"][]) {
  const choices = offers
    .filter((r) => chosen.includes(targetId(r)))
    .map(({ api, supplier, model, quote }) => ({ api, supplier, model, quote, follow: follow.includes(api) }));
  const changed = offers.some(
    (r) => initial.includes(targetId(r)) !== chosen.includes(targetId(r)) || !!r.follow !== follow.includes(r.api),
  );
  return { choices, changed };
}

export const byRequests = (rows: Supply[]) =>
  [...rows].sort((a, b) => (b.requests7d ?? 0) - (a.requests7d ?? 0));

const weekTotal = (rows: Supply[]) => rows.reduce((sum, r) => sum + (r.requests7d ?? 0), 0);
export const availableRequests = (list: Supply[]) => weekTotal(list.filter((r) => r.available));
export const byAvailableRequests = (a: Supply[], b: Supply[]) => availableRequests(b) - availableRequests(a);

export function availableText(w: Words, list: Supply[]) {
  const n = availableRequests(list);
  if (n) return w(`最近 7 天市场上有 ${requestText(w, n)}`, `${requestText(w, n)} across the market in the last 7 days`);
}

export function recentOffers(s: Supply) {
  if (!s.schedule?.confirmed || s.stopped) return [];
  const now = s.serverNowMs ?? Date.now();
  return (s.schedule.offerChanges ?? []).filter(
    (v) => v.fromPpm !== v.toPpm && v.atMs <= now && now - v.atMs < 7 * 86_400_000,
  );
}

export { shortDay };

export function officialOffers(s: Supply) {
  return s.schedule?.confirmed && !s.stopped ? s.schedule.officialChanges : undefined;
}

export function renewalPrompt(w: Words, s: Supply) {
  const v = s.verification;
  if (!v?.expiring || !v.listed || s.stopped) return;
  const end = shortDay(w, v.expiresMs);
  const r = s.review;
  let text = w(`来源核验 ${end}到期，到期停止接单`, `Source verification expires on ${end}. Orders will stop then.`);
  if (r?.state === "open") {
    const day = shortDay(w, r.createdMs);
    text = w(`已于 ${day} 申请续期，结果会通知你`, `Renewal requested on ${day}. We’ll notify you of the result.`);
  } else if (r?.state === "declined") {
    const reason = r.reason?.trim() ?? "";
    text = w(
      `续期未通过：${reason}${/[。！？]$/.test(reason) ? "" : "。"}${end}前照常接单`,
      `Renewal declined: ${reason}${/[.!?]$/.test(reason) ? "" : "."} Orders continue until ${end}.`,
    );
  }
  return { text, action: w("申请续期", "Request renewal"), models: v.models };
}

export function offerPrice(w: Words, ppm: number, fee: number, change?: OfferChange) {
  const price = w("到手 ", "") + sellerPrice(ppm, fee, w);
  if (!change || change.toPpm !== ppm || change.fromPpm === ppm) return price;
  const before = sellerPrice(change.fromPpm, change.feeBps, w);
  const day = shortDay(w, change.atMs);
  return price + w(`（${day}前 ${before}）`, ` (${before} before ${day})`);
}

/** One line per price move. A change of a whole source names its models together.
 * `stops`: only what the site no longer sells, for a row that shows its own price. */
export function listingChanges(w: Words, s: Supply, fee: number, stops = false) {
  const groups = new Map<string, { change: OfferChange; models: Set<string> }>();
  for (const change of recentOffers(s)) {
    if (stops && change.toPpm !== null) continue;
    const key = change.toPpm === null ? "stopped" : offerPrice(w, change.toPpm, fee, change);
    const group = groups.get(key) ?? { change, models: new Set<string>() };
    group.models.add(modelName(change.model));
    groups.set(key, group);
  }
  const lines = [...groups].map(([price, { change, models }]) => {
    const names = [...models];
    const text = names.length > 3
      ? w(`${names.slice(0, 2).join("、")} 等 ${names.length} 个模型`,
        `${names.slice(0, 2).join(", ")} and ${names.length - 2} more models`)
      : names.join(w("、", ", "));
    return change.toPpm === null
      ? w(`站长已停售 ${text}`, `The site admin stopped sales of ${text}`)
      : text + " · " + price;
  });
  for (const [model, change] of stops ? [] : Object.entries(officialOffers(s) ?? {})) {
    const text = officialPriceText(w, change, s.serverNowMs);
    if (text) lines.push(modelName(model) + " · " + text);
  }
  return lines;
}

export function offerText(w: Words, row: Supply, fee: number) {
  const change = row.selected
    ? recentOffers(row).find((v) => v.model === row.model && v.supplier === row.supplier)
    : undefined;
  const price = offerPrice(w, row.coefficientPpm ?? 0, fee, change);
  const n = row.requests7d;
  const official = row.selected && row.model && officialPriceText(w, officialOffers(row)?.[row.model], row.serverNowMs);
  return [price, official, n && w(`${n.toLocaleString()} 次`, requestText(w, n))].filter(Boolean).join(" · ");
}

export function offerNote(w: Words, offers: Supply[]) {
  return offers.some((r) => r.requests7d)
    ? w(
        "价格是扣除服务费后的到手价，次数是最近 7 天全市场的请求数。",
        "Prices show what you receive after the service fee. Counts cover all market requests in the last 7 days.",
      )
    : w("各模型显示的是扣除服务费后的到手价。", "Each model shows what you receive after the service fee.");
}

const period = (days: number) => days === 1 ? "the last day" : `the last ${days} days`;

export function demandDetail(w: Words, s: Supply): [string, string] | undefined {
  const d = s.schedule?.demand;
  if (!d?.days) return;
  return [
    w(`最近 ${d.days} 天请求`, `Requests in ${period(d.days)}`),
    `${d.mine.toLocaleString()} / ${d.requests.toLocaleString()}` + w(" 次", ""),
  ];
}

type Hint = { text: string; link?: { label: string; href: string }; after?: string };

export function listingHint(w: Words, s: Supply, list: Supply[], fix: string | undefined, canAdjust: boolean): Hint | undefined {
  if (fix) return { text: fix };
  const busy = canAdjust && busyHint(w, s);
  if (busy) return { text: busy };
  const d = s.schedule?.demand;
  if (!d || !["ready", "busy", "schedule_waiting"].includes(s.reason)) return;
  const { days, requests, mine, lower, same, topLower } = d;
  const n = days ? requests : weekTotal(list.filter((r) => r.selected));
  const count = requestText(w, n);
  if (!n) {
    let text = w(
      `最近 ${days || 7} 天没有买家用过你挂的模型和接口。`,
      `No buyers used your listed models and APIs in ${period(days || 7)}.`,
    );
    const best = byRequests(offersOf(list).filter((r) => !r.selected && !declined(r)))[0];
    if (best?.requests7d) {
      const model = modelName(best.model!);
      const api = apiNames[best.api!];
      const total = requestText(w, best.requests7d);
      text += w(
        `${model}（${api}）有 ${total}，可在挂售设置里加上。`,
        ` ${model} (${api}) had ${total}. You can add it in listing settings.`,
      );
    }
    return { text };
  }
  if (!days) return { text: w(
    `刚挂出不到一天。最近 7 天市场上这些模型有 ${count}。`,
    `Listed less than a day ago. These models had ${count} across the market in the last 7 days.`,
  ) };
  if (mine * 5 >= requests) return;
  if (lower * 2 >= requests - mine && topLower) {
    const source = providerName(topLower.supplier, w);
    const price = priceBadge(topLower.coefficientPpm, w);
    const taken = topLower.requests.toLocaleString();
    const text = w(
      `最近 ${days} 天有 ${count}，${taken} 次由价格更低的「${source}」（${price}）接走。`,
      `Of ${count} in ${period(days)}, ${source} handled ${taken} at a lower price (${price}).`,
    );
    if (s.rentedClient || s.schedule?.dailyListed) return { text };
    return {
      text: text + w("价格由站长统一定，想自己定价可去 ", " The site owner sets prices. To set your own daily rate, list on the "),
      link: { label: w("Share 市场", "Share Market"), href: "/share-market/?view=selling" },
      after: w("按天出租。", "."),
    };
  }
  if (same) return { text: w(
    `最近 ${days} 天有 ${count}，你接了 ${mine.toLocaleString()} 次。同价来源轮流接单，离线时分不到单，进行中的对话会留在原来的账号。`,
    `You handled ${mine.toLocaleString()} of ${count} in ${period(days)}. Sources at the same price take turns while online. Ongoing chats stay with the same account.`,
  ) };
}

export function listingMessage(w: Words, reason: unknown, allShares = false) {
  const key = reason === "suspended" && allShares ? "suspended_seller" : reason;
  if (typeof key !== "string" || !Object.hasOwn(copy, key)) return;
  const { zh, en } = copy[key as keyof typeof copy];
  return w(zh, en);
}

type State = { tone: RentalTone; label: string; fix?: string };

/** What a Share is doing now and, if the seller can change that, how. */
export function supplyState(w: Words, reason: string, s?: Supply, detail = s?.capacityReason): State {
  if (reason === "offline" && s?.schedule?.restoreByMs) {
    const at = new Date(s.schedule.restoreByMs).toLocaleString(w("zh-CN", "en-US"), { dateStyle: "medium", timeStyle: "short" });
    return { tone: "danger", label: w("离线中", "Offline"),
      fix: w(`${at} 前恢复就保留挂售。`, `Reconnect before ${at} to keep your listing.`) };
  }
  if (reason === "listing_ended" && s?.schedule?.ended?.reason === "client_gone")
    return { tone: "warn", label: w("已下架", "Removed"),
      fix: w("Client 连续 7 天没有上线，挂售已下架。", "Your Client was offline for 7 consecutive days. The listing was removed.") };
  if (reason === "market_waiting" && s?.unlistedModels) {
    const { first, count } = s.unlistedModels;
    const name = first && unlistedModelName(first);
    const example = name ? `（${name}${count > 1 ? ` 等 ${count} 个` : ""}）` : "";
    const models = !name ? "this Share’s models" : count === 1 ? name : `this Share’s ${count} models, including ${name}`;
    return {
      tone: "idle",
      label: w("无匹配商品", "No matching offer"),
      fix: w(
        `Token 市场还没卖这份 Share 的模型${example}，需要站长上架。`,
        `The Token Market doesn’t offer ${models}. The site owner needs to list ${count === 1 ? "it" : "them"}.`,
      ),
    };
  }
  // Both end by themselves, so there is nothing for the seller to do.
  if (reason === "quota" && detail === "upstream_limited") return { tone: "warn", label: w("上游限流", "Rate limited") };
  if (reason === "health" && detail === "limit_recheck")
    return { tone: "info", label: w("限流刚结束，复查中", "Limit over, checking") };
  const states: Record<string, State> = {
    ready: { tone: "ok", label: w("接单中", "Selling") },
    schedule_waiting: { tone: "idle", label: w("等待时段", "Outside hours") },
    schedule_ended: { tone: "idle", label: w("时段已结束", "Window ended") },
    schedule_unconfirmed: {
      tone: "warn",
      label: w("时段未确认", "Unconfirmed"),
      fix: w("新单已暂停，请核对并重新保存挂售设置。", "Orders paused. Review and save the listing again."),
    },
    schedule_identity: {
      tone: "warn",
      label: w("需确认时段", "Review hours"),
      fix: w("账号已变更，请重新选择时段。", "The account changed. Choose selling hours again."),
    },
    schedule_invalid: {
      tone: "warn",
      label: w("时段异常", "Invalid hours"),
      fix: w("无法读取原时段，已暂停接单。请重新设置。", "Unable to read hours. Orders paused until reset."),
    },
    clock_skew: {
      tone: "warn",
      label: w("时钟异常", "Clock skew"),
      fix: w("请联系管理员校准 Router 时间。", "Ask the administrator to sync the Router clock."),
    },
    busy: { tone: "info", label: w("并发已满", "Busy") },
    stopped: { tone: "warn", label: w("已停止接单", "Orders stopped") },
    syncing: { tone: "info", label: w("同步中", "Syncing") },
    eligible: { tone: "idle", label: w("未挂售", "Not listed") },
    listing_ended: { tone: "warn", label: w("挂售已失效", "Listing ended") },
    cooldown: { tone: "warn", label: w("冷却中", "Cooling down") },
    paused: { tone: "idle", label: w("市场暂停", "Market paused") },
    health: { tone: "info", label: w("健康检查中", "Checking health") },
    offline: {
      tone: "danger",
      label: w("离线", "Offline"),
      fix: w("启动 Client 后自动恢复接单。", "Selling resumes once the Client is running."),
    },
    inactive: { tone: "idle", label: w("未启用", "Inactive") },
    grant_expired: { tone: "warn", label: w("已自动下架", "Ended") },
    grant_limit: {
      tone: "warn",
      label: w("挂售额度用完", "Limit used up"),
      fix: w("提高额度，或等额度周期重置后自动恢复。", "Raise the limit, or wait for its window to reset."),
    },
    quota: { tone: "warn", label: w("账号额度用尽", "Account quota used up") },
    account_refused: { tone: "danger", label: w("账号被上游拒绝", "Account refused") },
    provider_unavailable: { tone: "danger", label: w("供应商不可用", "Provider unavailable") },
    model_denied: { tone: "danger", label: w("模型访问受限", "Model denied") },
    reconfirm: { tone: "warn", label: w("需重新授权", "Consent needed") },
    seller_identity: { tone: "danger", label: w("账号信息冲突", "Account conflict") },
    owner_missing: {
      tone: "danger",
      label: w("所有者未注册", "Owner not registered"),
      fix: w("请用 Share 所有者邮箱在本站注册并验证。", "Sign up here and verify the email that owns this Share."),
    },
    identity_conflict: { tone: "danger", label: w("上游账号重复", "Duplicate account") },
    upgrade_required: { tone: "warn", label: w("请升级 Client", "Upgrade Client") },
    rental: s?.rentedClient ? {
      tone: "idle",
      label: w("租用的 Client 暂不可用", "Rented Client unavailable"),
    } : {
      tone: "idle",
      label: w("出租中", "Rented"),
      fix: w("Client 租约结束后可恢复接单。整租或车位需等租约结束并下架。", "Orders can resume when the Client rental ends. Whole Share and seat rentals must also be unlisted."),
    },
    free_share: {
      tone: "idle",
      label: w("免费 Share", "Free Share"),
      fix: w("关闭公开免费后可接单。", "Turn off free access to sell."),
    },
    personal_only: {
      tone: "idle",
      label: w("只给自己用", "Personal use only"),
      fix: w("在 Client 的分享设置里关闭「先只给自己用」后可接单。", "Turn off “Just me for now” in the share settings of the Client to sell."),
    },
    usage_rejected: { tone: "warn", label: w("暂停接单 · 用量越界", "Paused · Usage over limit") },
    suspended: {
      tone: "danger",
      label: w("已暂停接单", "Orders suspended"),
      fix: w("平台核对后会恢复接单并通知你。", "The platform will resume orders after review and notify you."),
    },
    not_in_catalog: { tone: "idle", label: w("账号不支持", "Not supported") },
    no_token_receipt: {
      tone: "warn",
      label: w("缺少用量回执", "No token receipt"),
      fix: w(
        "上游不返回可核对的 Token 用量，暂时无法按量挂售。",
        "This upstream does not report the token usage needed for metered sales.",
      ),
    },
    market_waiting: {
      tone: "idle",
      label: w("无匹配商品", "No matching offer"),
      fix: w("请核对本站接收的供应商、API 和模型策略。", "Check the published supplier, API and model policies."),
    },
    catalog_required: { tone: "warn", label: w("缺少模型支持证据", "Model support unconfirmed") },
    binding_missing: { tone: "warn", label: w("未启用对应 API", "API disabled") },
    no_selected_offer: { tone: "warn", label: w("已暂停 · 无匹配商品", "Paused · No matching offer") },
    verification_required: {
      tone: "warn",
      label: w("待核验", "Not verified"),
      fix: w("自定义来源需由站长核验后才能接单。", "The site owner must verify custom sources before they sell."),
    },
    verification_expired: { tone: "warn", label: w("核验已到期", "Review expired") },
    verification_revoked: { tone: "warn", label: w("核验已撤销", "Review revoked") },
    source_required: {
      tone: "warn",
      label: w("等待来源信息", "Awaiting source"),
      fix: w("请更新 Client 并同步 Share。", "Update the Client and sync the Share."),
    },
    source_mismatch: { tone: "warn", label: w("请核对上游绑定", "Check upstream binding") },
    model_mismatch: { tone: "idle", label: w("等待匹配模型", "No matching model") },
  };
  const state = Object.hasOwn(states, reason) ? states[reason] : { tone: "idle" as const, label: reason };
  if (reason === "ready" || (reason === "suspended" && !s?.blockScope) ||
      (reason === "grant_limit" && s?.policy?.tokenPeriod !== "lifetime")) return state;
  const fix = listingMessage(w, reason, s?.blockScope === "seller");
  return fix ? { ...state, fix } : state;
}

/** Shows the best thing any of the Share's models is doing. */
const ORDER = ["ready", "busy", "syncing", "schedule_waiting", "eligible", "cooldown", "health", "paused"];
export function lead(list: Supply[]) {
  const rank = (s: Supply) => {
    const at = ORDER.indexOf(s.reason);
    return at < 0 ? ORDER.length : at;
  };
  const first = [...list].sort((a, b) => Number(!!b.selected) - Number(!!a.selected) || rank(a) - rank(b))[0];
  const waiting = ["eligible", "market_waiting", "model_mismatch", "binding_missing", "verification_required"];
  const ended = first.schedule?.ended;
  if (ended && !first.selected && !first.stopped && first.reason !== "syncing") {
    return { ...first, reason: ended.reason === "expired" ? "grant_expired" : "listing_ended" };
  }
  if (first.authorized && !first.selected && first.schedule?.confirmed && waiting.includes(first.reason)) {
    return { ...first, reason: "no_selected_offer" };
  }
  return first;
}
