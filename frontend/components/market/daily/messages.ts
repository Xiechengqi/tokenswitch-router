/* What went wrong or why something is not possible, in one plain sentence. */
import { limitTiming } from "@/lib/account-forecast";
import { ApiError } from "@/lib/api";
import { modelName } from "@/components/market/token/model-groups";
import { providerCategoryKeyLabel } from "@/lib/provider-presentation";
import type { CustomSource } from "@/lib/types";
import { interpolate, messages, type AppLocale, type MessageKey, type MessageValues } from "@/lib/i18n";
import { formatUnitsCentsDown, formatUnitsCentsUp, walletTopupHref } from "@/lib/market-wallet-money";
import outage from "@/lib/share-daily-outage.json";
import listing from "@/lib/token-listing.json";
import { relativePrice } from "@/lib/market-price";
import { aboutPpm } from "../actual-price";
import { MAX_TOTAL } from "./list-many-model";
import { discountText } from "./share";
import { cost, DAY, duration, HOUR, isPlatformOutage, money, newBuyerQuota, percent, waitingStart, WHOLE, type DailyAccess, type DepartedBuyer, type Ending, type ListingAdvice, type ListingEdit, type Offer, type OfficialLimits, type outageContinuation, type Policy, type RenewalSummary, type ServiceChange, type Subscription, type Words } from "./model";

export function routerPerformance(speed: Offer["speed"], w: Words) {
  if (speed?.successMilli == null || speed.samples < 20) return;
  const rate = speed.successMilli / 10;
  return w(`Router 统计：近 7 天 ${speed.samples} 次请求，成功 ${rate}%`,
    `Router recorded ${speed.samples} requests in the last 7 days with ${rate}% success.`);
}

/** Replaces the general privacy notice, which it contains. */
export function customSourceNotice(source: CustomSource, privacy: string, now: number, day: (ms: number) => string, w: Words, trialUsd?: number) {
  const until = source.verification?.expiresMs ?? 0;
  if (until > now)
    return w(`卖家自己填的接口地址，站长已核验（到 ${day(until)}）。`, `The seller entered this API address. The site owner has checked it (until ${day(until)}). `) + privacy;
  return w(
    "卖家自己填的接口地址，不是官方账号直连，本站无法确认背后是哪家。请求会经过卖家的设备，不要发送密码、密钥或保密资料。",
    "The seller entered this API address. It is not an official account, and this site cannot tell who is behind it. Requests pass through the seller’s device. Do not send passwords, keys or confidential information.",
  ) + (trialUsd ? w(`建议先试用 $${trialUsd}。`, ` Try it with $${trialUsd} first.`) : "");
}

export function ownLimitText(n: number | undefined, personal: boolean, w: Words) {
  if (!n) return;
  return personal
    ? w(`另有 ${n} 次因你自己的额度或并发已满，没有算进来`,
      `${n} more ${n === 1 ? "request was" : "requests were"} excluded because you reached your quota or concurrency limit.`)
    : w(`买家自己的额度用完 ${n} 次，不影响成功率`,
      `Buyers reached their own limits ${n === 1 ? "once" : `${n} times`}. This does not affect the success rate.`);
}

export function serviceFailure({ code, count }: NonNullable<Offer["failures"]>[number], w: Words) {
  return code === "429"
    ? w(`429 上游限流 ${count} 次`, `429 upstream rate limits × ${count}`)
    : w(`5xx 等服务错误 ${count} 次`, `Other service errors including 5xx × ${count}`);
}

export function renewalTopup(short: unknown) {
  if (typeof short === "string" && /^[1-9]\d*$/.test(short)) return walletTopupHref(short, "/share-market/?view=mine");
}

export function renewalSummary(plan: RenewalSummary | null | undefined, w: Words, day: (ms: number) => string) {
  if (!plan) return;
  const total = money(plan.totalUnits);
  const balance = formatUnitsCentsDown(plan.availableUnits);
  const amounts = w(`未来一个月自动扣款 ${total} · 可用余额 ${balance}`, `Automatic charges over the next month ${total} · Available ${balance}`);
  if (plan.pausedCount) {
    const href = renewalTopup(plan.shortfallUnits);
    const gap = formatUnitsCentsUp(plan.shortfallUnits);
    const later = plan.totalUnits === "0" ? "" : w(` · 未来一个月自动扣款 ${total}`, ` · Automatic charges over the next month ${total}`);
    const head = w(`${plan.pausedCount} 份已暂停，等待扣款 ${money(plan.pausedUnits ?? "0")}${later} · 可用余额 ${balance}`,
      `${plan.pausedCount} paused, waiting for ${money(plan.pausedUnits ?? "0")}${later} · Available ${balance}`);
    return href
      ? { text: head + w(`，全部续上还差 ${gap}`, `. You need ${gap} more to renew them all.`), href, action: w(`充值 ${gap}`, `Top up ${gap}`) }
      : { text: head + w("，够用，正在恢复", ", enough to resume") };
  }
  if (plan.firstShortfallMs == null) return { text: amounts + w("，够用", ", enough to renew") };
  const date = day(plan.firstShortfallMs);
  const gap = formatUnitsCentsUp(plan.shortfallUnits);
  return {
    text: amounts + w(` · 余额只够续到 ${date}，还差 ${gap}`, ` · First shortfall on ${date}. You need ${gap} more.`),
    href: renewalTopup(plan.shortfallUnits),
    action: w(`充值 ${gap}`, `Top up ${gap}`),
  };
}

/** The short line and the full facts must agree on whether renewal is automatic. */
export function nextPeriod(s: Subscription, w: Words, t: Translate, day: (ms: number) => string) {
  const { nextDailyUsd: daily, nextPeriodDays: days, renewal } = s;
  const date = s.periodEndMs ? day(s.periodEndMs) : "";
  const ends = s.status === "closing" ? w("不再续订", "No renewal")
    : daily === 0 ? w("不续订，到期结束", "Cancelled at period end")
    : renewal?.declined ? w("卖家不再续订，到期结束", "The seller will not renew. The subscription will end.") : "";
  if (ends) return { text: ends, summary: date ? w(`${date}，${ends}`, `${date} · ${ends}`) : ends };

  // Prices lock three days before renewal. A rise needs consent even before it locks.
  const dearer = !!renewal && !renewal.confirmed && renewal.rateMilli > (s.lockedRateMilli ?? renewal.rateMilli);
  const confirmation = renewal?.needsConfirmation ? t("shareMarket.change.waiting")
    : renewal?.termChanged || dearer ? t("shareMarket.term.ask")
    : s.exit?.changes?.length && !renewal?.confirmed ? t("shareMarket.change.later") : "";
  const amount = money(renewal?.amountUnits ?? 0);
  return {
    text: s.whole ? t("shareMarket.term.price", { days, amount }) : t("shareMarket.term.next", { daily, days, amount }),
    hint: confirmation || t("shareMarket.term.renews"),
    summary: !date ? "" : confirmation ? w(`${date}到期，${confirmation}`, `${date} · ${confirmation}`)
      : !renewal ? w(`${date}到期`, `Ends ${date}`)
      : s.status === "renewing" ? w(`${date}到期，待续 ${days} 天 ${amount}`, `Renewal due ${date} · ${days} days for ${amount}`)
      : w(`${date}续 ${days} 天 ${amount}`, `Renews ${date} for ${days} days at ${amount}`),
    shortfall: s.status === "active" && BigInt(renewal?.shortfallUnits ?? 0) > 0n ? w("余额不够", "Insufficient balance") : "",
    dearer,
  };
}

export function renewalPause(s: Subscription, w: Words, at: (ms: number) => string) {
  if (s.status !== "renewing" || !s.renewal) return;
  const { waitingReason, deadlineMs, shortfallUnits } = s.renewal;
  if (waitingReason === "finance_hold" && !s.pending) return {
    title: w("平台正在核对资金，续订会在恢复后自动继续，不用充值", "The platform is checking funds. Renewal will resume automatically. No top-up is needed."),
    detail: w("核对期间不收费，也不计入 24 小时保留期。", "There is no charge during the review. Your 24-hour grace period is on hold."),
  };
  const until = deadlineMs ? at(deadlineMs) : "";
  if (s.outage || waitingReason === "unavailable") return {
    title: w("到期时正好中断，恢复后自动续上", "The Share was down at renewal. It will renew after recovery."),
    detail: w(`保留到 ${until}，暂停期间不收费。`, `Reserved until ${until}. There is no charge during the pause.`),
  };
  const href = renewalTopup(shortfallUnits);
  if (!shortfallUnits || !href || s.pending) return {
    title: w("正在自动恢复订阅", "Your subscription is resuming"),
    detail: w("暂停期间不收费，不用重复充值。", "There is no charge during the pause. No further top-up is needed."),
  };
  const gap = formatUnitsCentsUp(shortfallUnits);
  // Renewals that came due first are paid first, so the gap can exceed this price.
  const shared = BigInt(shortfallUnits) > BigInt(s.renewal.amountUnits);
  return {
    title: shared
      ? w(`余额不够续订，连同先扣款的订阅还差 ${gap}`, `You need ${gap} more to renew, including subscriptions charged first`)
      : w(`余额不够续订，还差 ${gap}`, `You need ${gap} more to renew`),
    detail: w(`请在 ${until} 前补足，补足后自动恢复，逾期将结束订阅。暂停期间不收费。`, `Top up by ${until} to resume automatically or the subscription will end. There is no charge during the pause.`),
    href,
  };
}

function sellerCause(reason: unknown, reset: unknown, w: Words, at: (ms: number) => string) {
  const cause = outage.seller.find((entry) => entry.reasons.includes(String(reason))) ?? outage.seller.at(-1)!;
  const shared = listing[cause.listing as keyof typeof listing];
  const label = w(cause.zh[0], cause.en[0]);
  const fix = shared ? w(shared.zh, shared.en) : w(cause.zh[1], cause.en[1]);
  return { label, fix: typeof reset === "number" ? fix + w(`预计 ${at(reset)} 重置。`, ` Expected reset: ${at(reset)}.`) : fix };
}

export function buyerCause(reason: unknown, w: Words, reset?: unknown, at?: (ms: number) => string) {
  const cause = outage.buyer[reason === "offline" || reason === "quota" || reason === "official" || reason === "platform" ? reason : "account"];
  const label = w(cause.zh, cause.en);
  if ((reason !== "quota" && reason !== "official") || typeof reset !== "number" || !at) return label;
  return label + interpolate(w(outage.quotaRecovery.zh, outage.quotaRecovery.en), { at: at(reset) });
}

type Translate = (key: MessageKey, values?: MessageValues) => string;

function shortWatch(watchedMs: number | undefined, w: Words) {
  if (watchedMs != null && watchedMs < DAY) return duration(Math.floor(watchedMs / HOUR) * HOUR, w);
}

export function uptimeText(uptime: number | null, watchedMs: number | undefined, w: Words, context: "shop" | "switch" = "shop") {
  if (uptime === null) return w("刚上架", "New");
  const rate = percent(uptime);
  const text = context === "switch" ? w(`近 7 天可用 ${rate}`, `${rate} uptime`) : rate;
  const watched = shortWatch(watchedMs, w);
  return watched ? w(`${text} · 观察 ${watched}`, `${text} over ${watched}`) : text;
}

export function weekUptime(uptime: number | null, whole: boolean, t: Translate, w: Words, watchedMs = 7 * DAY) {
  if (uptime === null) return w("刚上架，还没有记录。", "Just listed. No records yet.");
  const watched = shortWatch(watchedMs, w);
  const prefix = watched ? w(`只观察了 ${watched}。`, `Only watched for ${watched}. `) : "";
  const down = ((1000 - uptime) / 1000) * watchedMs;
  // Half an hour can be half of a new listing's entire record.
  const unit = watched && down < HOUR ? 60_000 : HOUR;
  const lost = duration(Math.round(down / unit) * unit, w);
  const summary = down < unit
    ? w("基本没有中断。", "Hardly any downtime.")
    : w(`累计约 ${lost}用不了。`, `Down for about ${lost} in all. `) + (whole
      ? w("中断多久退多久的钱。", "The price of that time is refunded.")
      : w("中断当天没用完的额度，按时长比例退款。", "Unused quota of such days is refunded in proportion."));
  return prefix + summary + w("", " ") + t("shareMarket.uptime.excludesPlatform");
}

export function accessMessage(access: DailyAccess, t: Translate) {
  switch (access.status) {
    case "apply":
      return { text: t("marketAccess.needsApproval"), button: t("marketAccess.askToBuy"), variant: "outline" as const };
    case "requested":
      return { text: t("marketAccess.requested"), button: t("marketAccess.withdraw"), variant: "ghost" as const };
    case "denied":
      return { text: t("marketAccess.denied"), button: null };
  }
}

export function changeText(changes: ServiceChange[], t: Translate, locale: AppLocale, seller = false) {
  const category = (key: string) => providerCategoryKeyLabel(key, locale) ?? key;
  return changes.map((change) => {
    const { before, after } = change;
    switch (change.kind) {
      case "answered":
        return t(seller ? "shareMarket.change.answeredSeller" : "shareMarket.change.answered", {
          before: modelName(before), after: modelName(after), count: change.count,
        });
      case "provider":
        return after === "relay" ? t("shareMarket.change.relay") : t("shareMarket.change.provider", { before: category(before), after: category(after) });
      case "plan":
        return t("shareMarket.change.plan", { before, after });
      case "model":
        return before
          ? t(seller ? "shareMarket.change.fixed" : "shareMarket.change.model", { before: modelName(before), after: modelName(after) })
          : t("shareMarket.change.choice", { after: modelName(after) });
      case "removed":
        return t("shareMarket.change.removed", { before: before.split(", ").map(modelName).join(locale === "zh-CN" ? "、" : ", ") });
    }
  }).join(locale === "zh-CN" ? "" : " ");
}

export function listingAdvice(advice: ListingAdvice, whole: boolean, t: Translate, w: Words) {
  const { idleDays: days, everSold, rank, peers, reasons } = advice;
  const title = t(everSold ? "shareMarket.idle.since" : "shareMarket.idle.unsold", { days });
  const rows = reasons.map((r): { text: string; action?: string; prefill?: ListingEdit } => {
    switch (r.kind) {
      case "unsteady":
        return { text: t("shareMarket.idle.unsteady", { uptime: percent(r.uptimeMilli) }) };
      case "usage":
        return { text: t("shareMarket.idle.usage", { price: whole
          ? t("shareMarket.idle.rent", { price: money(cost(WHOLE, r.actualRateMilli)) })
          : relativePrice(aboutPpm(r.actualRateMilli * 1000), w, "list") }) };
      case "minimum":
        return { text: t("shareMarket.idle.minimum", { min: r.minDailyUsd, median: r.medianDailyUsd }),
          action: t("shareMarket.idle.changeMinimum"), prefill: { minDailyUsd: r.medianDailyUsd } };
      case "noTrial":
        return { text: t("shareMarket.idle.noTrial"), action: t("shareMarket.idle.enableTrial"), prefill: { trialEnabled: true } };
      case "price": {
        const rate = r.cheapestRateMilli;
        const price = whole ? t("shareMarket.idle.rent", { price: money(cost(WHOLE, rate)) }) : discountText(rate, w);
        const facts = t("shareMarket.idle.rank", { rank, count: peers + 1, price });
        const gain = t(whole ? "shareMarket.idle.rented" : "shareMarket.idle.sold", { gain: money(r.monthlyGainUnits) });
        const loss = r.renewingBuyers ? renewalLossText(r.renewingBuyers, r.renewalLossUnits, t) : "";
        const text = [facts, gain, loss, r.worth ? "" : t("shareMarket.idle.notWorth")].filter(Boolean).join(w("", " "));
        return r.worth ? { text, action: t("shareMarket.idle.changePrice"), prefill: { rateMilli: rate } } : { text };
      }
    }
  });
  // Without peers nothing was compared, so the price cannot be called fine.
  return { title, rows, empty: t(peers ? "shareMarket.idle.share" : "shareMarket.idle.alone") };
}

export function renewalLossText(count: number, loss: bigint | string, t: Translate) {
  return t(count === 1 ? "shareMarket.idle.lossOne" : "shareMarket.idle.loss", { count, loss: money(loss) });
}

function hasOutage(o: Offer): o is Offer & { outageReason: string; outageSinceMs: number } {
  return o.outage && !!o.outageReason && o.outageSinceMs != null;
}

export function listingRetention(o: Offer, w: Words, at: (ms: number) => string) {
  if (o.closeReason === "client_gone") return departedReason({ reason: o.closeReason }, w);
  if (o.restoreByMs == null) return;
  const date = at(o.restoreByMs);
  return w(`离线中，${date} 前恢复就保留挂售和买家`,
    `Offline. Reconnect before ${date} to keep your listing and subscribers.`);
}

export function sellingOutage(o: Offer, now: number, w: Words, at: (ms: number) => string) {
  const retention = listingRetention(o, w, at);
  if (retention) return { title: retention, fix: "" };
  if (!hasOutage(o)) return;
  const { label, fix } = sellerCause(o.outageReason, o.outageResetMs, w, at);
  const elapsed = duration(now - o.outageSinceMs, w);
  const count = o.affectedBuyers ?? o.buyers;
  const impact = count === 0 ? w(outage.listingNoBuyers.zh, outage.listingNoBuyers.en)
    : w(`影响 ${count} 位买家`, `Buyers affected: ${count}`);
  return {
    title: w(`${label} · 已停 ${elapsed} · ${impact}`, `${label} · Down for ${elapsed} · ${impact}`),
    fix,
  };
}

export function startWaitNotice(s: Subscription, now: number, w: Words, at: (ms: number) => string) {
  const p = waitingStart(s, now);
  if (!p) return;
  const amount = money(p.amountUnits);
  const deadline = at((p.firstDay + 1) * DAY);
  const platform = isPlatformOutage(s.outageReason);
  const until = platform ? "" : w(
    `最晚等到 ${deadline}，没恢复就全额退回。`, `If service hasn’t resumed by ${deadline}, you’ll get a full refund. `);
  return {
    tone: "warn" as const,
    text: platform ? w("等待平台恢复", "Waiting for the platform to resume") : w("等待卖家恢复", "Waiting for the seller to restore service"),
    title: w(`恢复后自动开始，算满 ${s.periodDays} 天`, `Your full ${s.periodDays} days start automatically when service resumes`),
    detail: until + w(`${amount} 已冻结，没有扣款。`, `${amount} is reserved. You haven’t been charged.`),
    action: w("不等了，退回", "Cancel and release funds"),
    confirm: w(`退回 ${amount}？`, `Release ${amount}?`),
    description: w(`订阅将结束，${amount} 全额退回钱包。恢复后不会再自动开通。`,
      `The subscription will end and ${amount} will be available in your wallet again. It won’t start when service resumes.`),
  };
}

export function orderWaitingNotice({ orderWaiting }: Pick<Offer, "orderWaiting">, w: Words, at: (ms: number) => string) {
  if (!orderWaiting?.count) return;
  const { count, amountUnits, deadlineMs } = orderWaiting;
  const amount = money(amountUnits);
  const orders = count === 1 ? "paid order is" : "paid orders are";
  const waiting = w(`${count} 笔已付款的订单在等，共 ${amount}`, `${count} ${orders} waiting, totaling ${amount}`);
  return deadlineMs == null ? waiting : waiting + w(`，最晚 ${at(deadlineMs)} 前恢复`, `. Restore service by ${at(deadlineMs)}.`);
}

export function closeListingDescription({ buyers, whole, orderWaiting }: Pick<Offer, "buyers" | "whole" | "orderWaiting">, w: Words) {
  const count = orderWaiting?.count ?? 0;
  const remaining = whole && count > 0 ? 0 : buyers - count;
  const lines = [w("不再接新订单。", "No new orders.")];
  if (remaining > 0) {
    const keep = count > 0 && remaining === 1 ? "1 buyer keeps" : `${remaining} buyers keep`;
    lines.push(w(`${whole ? "租客用到到期为止" : `${remaining} 个买家用到各自到期为止`}，之后不续订。`,
      `${keep} it until their period ends and it does not renew.`));
  }
  if (orderWaiting && count > 0) {
    const amount = money(orderWaiting.amountUnits);
    const plural = count === 1 ? "" : "s";
    lines.push(w(`${count} 笔在等的订单会取消，${amount} 退给买家。`,
      `${count} waiting order${plural} will be cancelled and ${amount} returned to the buyer${plural}.`));
  }
  lines.push(w("下架后不能恢复，只能重新上架。", buyers ? "This cannot be undone." : "This cannot be undone; you can list it again."));
  return lines.join(w("", " "));
}

function recentFailure({ orderFailure }: Pick<Offer, "orderFailure">, now: number) {
  return orderFailure && orderFailure.atMs >= now - 7 * DAY ? orderFailure : undefined;
}

export function orderFailureNotice(offer: Pick<Offer, "orderFailure">, now: number, w: Words, day: (ms: number) => string) {
  const orderFailure = recentFailure(offer, now);
  if (!orderFailure) return;
  const date = day(orderFailure.atMs);
  const amount = money(orderFailure.amountUnits);
  const reason = orderFailure.reason === "client_refused"
    ? w("Client 拒绝了开通", "The Client refused activation")
    : orderFailure.reason === "start_unavailable"
      ? w("Share 24 小时没有恢复", "The Share did not recover within 24 hours")
      : w("Client 10 分钟没有回应", "The Client did not respond for 10 minutes");
  return w(`${date} 有一笔订单没开通：${reason}，${amount} 已退给买家。`,
    `An order could not be activated on ${date}. ${reason}. The buyer was refunded ${amount}.`);
}

/** Buyers have paid past the day the account or the Share ends. */
export function endingNotice({ ending }: Pick<Offer, "ending">, now: number, w: Words, day: (ms: number) => string) {
  if (!ending || ending.buyers < 1 || ending.atMs < now - 3 * DAY) return;
  const { kind, buyers } = ending;
  const [date, last] = [day(ending.atMs), day(ending.lastEndMs)];
  const tone = ending.atMs - now > 3 * DAY ? "neutral" as const : "warn" as const;
  if (ending.atMs <= now) {
    return kind === "share" ? undefined : { tone, text: w(`账号套餐显示 ${date} 已到期。已经续费的话，在 Client 刷新账号额度。`,
      `The account plan shows as ended on ${date}. If you have renewed it, refresh the account quota in the Client.`) };
  }
  const covered = `${buyers} paying ${buyers === 1 ? "buyer is" : "buyers are"} covered until ${last}`;
  return { tone, text: kind === "share"
    ? w(`这个 Share ${date} 到期，${buyers} 位付费买家用到 ${last}。要继续卖，请先延长到期时间。`,
      `This Share ends on ${date}, and ${covered}. Extend it first to keep selling.`)
    : w(`账号套餐 ${date} 到期，${buyers} 位付费买家用到 ${last}。没开自动续费的话，请在那之前续上。`,
      `The account plan ends on ${date}, and ${covered}. If it doesn’t renew automatically, renew it before then.`) };
}

export function leftoverNotice(offer: Offer, quota: ReturnType<typeof newBuyerQuota>, w: Words) {
  const { leftoverReason, availableDailyUsd: left, minDailyUsd: min, siteMinDailyUsd } = quota;
  if (!leftoverReason || offer.status === "closed") return;
  const buyers = offer.soldParts.length;
  if (leftoverReason === "buyers_full") {
    return { title: w(`已有 ${buyers} 个买家，到了本站上限。剩下的 $${left}/天只能卖给现在的买家。`,
      `This Share has ${buyers} ${buyers === 1 ? "buyer" : "buyers"}, the site limit. Only they can take the remaining $${left} a day.`) };
  }
  const title = w(`剩下的 $${left}/天不到最低 $${min}/天，新买家买不了。`,
    `The remaining $${left} a day is below the $${min} minimum, so new buyers can’t take it.`)
    + (buyers ? w("现在的买家可以加购。", " Current buyers can add it.") : "");
  if (siteMinDailyUsd == null) return { title };
  if (left >= siteMinDailyUsd) {
    return { title, action: w(`最低改成 $${left}/天`, `Lower the minimum to $${left}`), prefill: { minDailyUsd: left } };
  }
  const { load, capacity, totalDailyUsd } = offer;
  const add = min - left;
  const total = totalDailyUsd + add;
  if (total > MAX_TOTAL || load?.advice?.kind === "full" || load?.advice?.kind === "over" ||
      (capacity && (load?.account.listedDailyUsd ?? totalDailyUsd) + add > capacity.dailyUsd)) return { title };
  // An older listing may predate a higher site minimum. Saving checks both fields.
  const prefill = offer.minDailyUsd < min ? { totalDailyUsd: total, minDailyUsd: min } : { totalDailyUsd: total };
  return { title, action: w(`总量加到 $${total}/天`, `Raise the total to $${total}`), prefill };
}

/** Priority on the seller's collapsed row, highest first. */
export function sellingAttention(o: Offer, now: number, w: Words, policy?: Policy) {
  const issues = [
    hasOutage(o) && sellerCause(o.outageReason, null, w, String).label,
    !!o.orderWaiting?.count && w("有订单等 Client 接上", "Orders awaiting Client"),
    recentFailure(o, now) && w("订单没开通，已退款", "Failed order refunded"),
    o.contentImpact && w("内容变了，影响买家", "Changes affect buyers"),
    endingNotice(o, now, w, String)?.tone === "warn" && (o.ending?.kind === "share"
      ? w("Share 快到期了，请延期", "Extend the Share soon")
      : w("请确认账号已续费", "Check plan renewal")),
    o.load?.advice?.kind === "full" && (o.capacity && o.load.account.soldDailyUsd > o.capacity.dailyUsd
      ? w("已售超过估算，先别多卖", "Sold above capacity estimate")
      : w("快到上限，先别多卖", "Near capacity")),
    o.steady === false && o.uptimeMilli != null && w(`近 7 天可用 ${percent(o.uptimeMilli)}`, `7-day uptime ${percent(o.uptimeMilli)}`),
    o.status === "active" && leftoverNotice(o, newBuyerQuota(o, policy), w)?.prefill &&
      w(`剩 $${o.availableDailyUsd}/天，新买家买不了`, `$${o.availableDailyUsd} a day left, below the minimum`),
  ];
  const rank = issues.findIndex(Boolean);
  if (rank < 0) return;
  const count = issues.filter(Boolean).length;
  return { rank, danger: rank === 0, text: issues[rank] + (count > 1 ? w(`等 ${count} 件`, ` +${count - 1}`) : "") };
}

/** Under the Share picker, when it ends within the 30 days a buyer may pay for. */
export function endingHint(ending: Ending | null | undefined, now: number, w: Words, day: (ms: number) => string) {
  if (!ending || ending.atMs <= now || ending.atMs - now > 30 * DAY) return;
  const date = day(ending.atMs);
  return ending.kind === "share"
    ? w(`这个 Share ${date} 到期，之后停用的时间会退给买家。`, `This Share ends on ${date}. Buyers are refunded for any downtime after that.`)
    : w(`账号套餐 ${date} 到期。没续上的话，之后停用的时间会退给买家。`, `The account plan ends on ${date}. If it isn’t renewed, buyers are refunded for the downtime.`);
}

export function continuationMessage(s: Subscription, state: Exclude<ReturnType<typeof outageContinuation>, "prompt" | undefined>,
  t: Translate, w: Words, at: (ms: number) => string) {
  const kind = s.overflow?.accountUnavailable ? "unavailable" : s.overflow?.accountLimited ? "account" : "offline";
  const values = { spent: money(s.overflow?.spentUnits ?? 0), limit: s.overflow?.limitUsd ?? 0 };
  const title = state === "running" ? t(`shareMarket.overflow.${kind}Spending`, values)
    : state === "off" ? t(`shareMarket.overflow.${kind}Stop`)
    : t(`shareMarket.overflow.${kind}Halt`, { ...values, reason: t(`shareMarket.overflow.halt.${state}`) });
  const reset = kind === "account" && s.outageResetMs ? w(`预计 ${at(s.outageResetMs)} 恢复。`, `Service should resume at ${at(s.outageResetMs)}. `) : "";
  const detail = kind !== "offline" ? reset + w("停用期间按时长退款。", "You'll be refunded for downtime.") : "";
  if (state === "market_closed" || state === "buyer_paused") {
    const why = t(`shareMarket.overflow.why.${state}`);
    return { title, detail: detail ? detail + w("", " ") + why : why };
  }
  return { title, detail };
}

export function subscriptionOutage(s: Subscription, w: Words, at?: (ms: number) => string) {
  if (s.kind !== "paid" || s.status !== "active" || !s.outage || s.exit?.allowed || !s.outageReason) return;
  return {
    title: s.outageReason === "platform"
      ? w("平台服务中断", "Platform service interrupted")
      : w("卖家那边出了问题，你的设置没错", "The issue is on the seller's side. Your settings are fine."),
    detail: buyerCause(s.outageReason, w, s.outageResetMs, at) + w("。停服期间按时长自动退款，当天结束后结算。", ". Downtime refunds are automatic and settle at the end of each UTC day."),
    action: w("先用 Token 市场", "Use the Token Market"),
  };
}

export function outageMessage(kind: string, p: Record<string, unknown>, w: Words,
  at = (ms: number) => new Date(ms).toLocaleString(w("zh-CN", "en")),
  snapshot?: { title: string | null; summary: string | null } | null,
): { title: string; detail: string } | undefined {
  if (kind !== "share_daily_down" && kind !== "share_daily_back") return;
  // The Router knows the whole group's durations and separate reset times.
  // Older groups can still show the affected Shares and each distinct remedy.
  if (Array.isArray(p.items) && p.items.length) {
    if (snapshot?.summary?.trim()) return { title: snapshot.title ?? "", detail: snapshot.summary };
    const lines = new Map<string, string[]>();
    for (const item of p.items) {
      if (!item || typeof item !== "object") continue;
      const row = outageMessage(kind, { ...item, role: p.role, items: undefined }, w, at)!;
      const titles = lines.get(row.detail) ?? [];
      titles.push(row.title);
      lines.set(row.detail, titles);
    }
    if (lines.size) return {
      title: snapshot?.title ?? "",
      detail: Array.from(lines, ([detail, titles]) => [...titles, detail].join("\n")).join("\n"),
    };
  }
  const back = kind === "share_daily_back";
  const seller = p.role === "provider";
  const overflow = !seller && !back && typeof p.overflowLimitUsd === "number";
  const limited = overflow && p.reason === "quota";
  const offline = overflow && p.reason === "offline";
  const account = overflow && p.reason === "account";
  const template = seller ? (back ? outage.providerBack : outage.providerDown) : back ? outage.buyerBack
    : account ? outage.buyerAccount : limited ? outage.buyerLimit : offline ? outage.buyerOffline : outage.buyerDown;
  const action = Number(p.overflowLimitUsd) > 0
    ? (account ? outage.continueAccount : limited ? outage.continueLimit : outage.continue)
    : (offline ? outage.enable : outage.enableLimit);
  const cause = sellerCause(p.reason, p.outageResetMs, w, at);
  const detail = seller && !back && p.affectedBuyers === 0
    ? w(outage.providerNoBuyers.zh, outage.providerNoBuyers.en) : w(template.zh[1], template.en[1]);
  const fill = (text: string) => interpolate(text, {
    share: typeof p.share === "string" ? p.share : "Share",
    reason: seller ? cause.label : buyerCause(limited ? "official" : p.reason, w, back ? null : p.outageResetMs, at),
    action: account || offline || limited ? interpolate(w(action.zh, action.en), { limit: Number(p.overflowLimitUsd) }) : cause.fix,
    count: Number(p.affectedBuyers ?? 0),
    duration: duration(Number(p.downMs ?? 0), w),
  });
  return { title: fill(w(template.zh[0], template.en[0])), detail: fill(detail) };
}

/** Why the Share cannot be used or sold. The server's word for it is stable. */
export function shareReason(
  reason: string | null | undefined, w: Words, reset?: string, creditsUsedUp = false,
  audience: "buyer" | "seller" = "buyer",
) {
  switch (reason) {
    case "quota_blocked":
      if (creditsUsedUp && !reset && audience === "seller") {
        return w("账号的额度用完了，补充额度后会自动恢复", "The account has no credits left. It recovers on its own once credits are added");
      }
      if (creditsUsedUp) return reset
        ? w(`账号的额度用完了，${reset} 重置`, `The account has no credits left. They reset at ${reset}`)
        : w("账号的额度用完了，暂时不能买", "The account has no credits left, so this cannot be bought right now");
      return reset
        ? w(`账号的官方限额用完，${reset} 重置`, `The account has reached its official limit. It resets at ${reset}`)
        : w("账号的官方限额用完，等上游重置", "The account has reached its official limit. Wait for it to reset");
    case "share_offline":
      return w("暂时离线", "Offline right now");
    case "router_entry":
      return w("网站入口暂时连不上，请稍后再试", "The site is temporarily unreachable. Please try again later.");
    case "outage":
    case "model_unavailable":
      return w("正在中断，恢复后可买", "Down right now");
    case "runtime_stale":
      return w("正在同步状态，稍后再试", "Syncing its status");
    case "share_inactive":
    case "share_expired":
    case "share_expiry_invalid":
    case "share_missing":
    case "share_changed":
      return w("这个 Share 已停用或变更", "This Share is inactive or has changed");
    case "share_tokens_exhausted":
      return w("这个 Share 的总用量已用完", "This Share has used up its own token limit");
    case "client_upgrade_required":
    case "share_contract_upgrade_required":
    case "contract_incompatible":
      return w("需要先升级 Client", "The Client must be updated first");
    case "pricing_unavailable":
      return w("Client 还没有同步平台价格，稍后再试", "The Client has not synced platform prices yet");
    case "no_priced_model":
      return w("它的模型都没有平台价格，算不出用量", "None of its models has a platform price");
    case "free_access":
      return w("已对所有人免费开放，先关闭免费访问", "It is open to everyone for free; turn that off first");
    case "seat_listing":
      return w("还有旧车位在租或在售，先下架", "It still has seats listed or rented");
    case "account_rented":
      return w("同一个账号已经整个租出", "Its account is rented out as a whole");
    case "account_in_use":
      return w("整租要独占账号，先停掉它的额度商品、Token 市场挂售和现有买家", "Renting it out needs the whole account: stop its quota listings, Token Market listings and buyers first");
    case "client_lease":
      return w("所在的 Client 已出租", "Its Client is rented out");
    case "required_app_disabled":
      return w("没有开启对应的 Agent", "The matching agent is turned off");
    case "not_for_you":
      return w("车主没有对你开放", "The seller has not opened it to you");
    default:
      return w("暂时不能用", "Not available right now");
  }
}

export const windowName = (name: string, w: Words) =>
  name === "five_hour" ? w(" 5 小时", "5-hour") : name === "seven_day" ? w("每周", "weekly") : w("每月", "monthly");

export type LimitContext = "daily" | "trial" | "whole" | "seller";

export function limitWarning(
  limits: OfficialLimits | null | undefined,
  w: Words,
  clock: { day(ms: number): string; at(ms: number): string },
  context?: LimitContext,
  resetMs?: number | null,
) {
  if (!limits || limits.state === "ok") return;
  let line: string;
  if (limits.state === "full") {
    const reset = resetMs ?? Math.max(0, ...limits.windows.map(v => v.usedMilli >= 1000 ? v.resetsAtMs ?? 0 : 0));
    line = shareReason("quota_blocked", w, reset ? clock.at(reset) : undefined);
  } else {
    const window = limits.windows[0];
    if (!window || window.resetsAtMs == null) return;
    const name = windowName(window.name, w);
    const used = `${window.usedMilli / 10}%`;
    const reset = clock.at(window.resetsAtMs);
    const end = limits.runsOutMs == null ? null : clock.day(limits.runsOutMs);
    const [zh, en] = limitTiming(end, reset);
    line = w(`官方${name}限额已用 ${used}，${zh}`, `${used} of the official ${name} limit used. ${en}`);
  }
  if (context === "seller") return line + w("。买家在商店里也能看到。", ". Buyers can see this in the shop too.");
  if (context === "whole") return line + w("。用完要等重置，不算中断，不退款。", ". Once the limit is reached, wait for the reset. This time does not count as downtime and is not refunded.");
  if (context === "trial") return line + w("。用完后试用会停下，24 小时照常计时。", ". Once the limit is reached the trial stops, and its 24 hours keep running.");
  if (context === "daily") return line + w("。用完后要等重置才能用，停用的时间自动退款。", ". Once the limit is reached, wait for the reset. Downtime is refunded automatically.");
  return line;
}

/** What an administrator reads next to a recorded outage. */
export function outageReason(reason: string, w: Words) {
  if (reason.startsWith("router_")) return sellerCause(reason, null, w, String).label;
  switch (reason) {
    case "requests_failing":
      return w("买家请求连续失败", "Buyers' requests kept failing");
    case "share_offline":
      return w("Client 离线", "The Client was offline");
    case "model_unavailable":
      return w("模型检测连续失败", "Model checks keep failing");
    default:
      return w("探测失败", "Checks failed") + ` (${reason})`;
  }
}

/** Only the event snapshot can explain an early exit, never today's Share. */
export function departedReason(
  { reason, cause, downMs, window, platform, platformMs }: Pick<DepartedBuyer, "reason" | "cause" | "downMs" | "window" | "platform" | "platformMs">,
  w: Words,
) {
  const ended = w("已结束", "Ended");
  switch (reason) {
    case "cancelled": return w("买家关了续订", "Buyer turned off renewal");
    case "seller_declined": return w("你选了到期不续", "You declined renewal");
    case "offer_closed":
    case "share_deleted": return w("挂售已下架", "Listing closed");
    case "client_gone": return w("Client 连续 7 天没有上线，挂售已下架", "Your Client was offline for 7 consecutive days. The listing was removed.");
    case "content_not_confirmed": return w("没确认服务变更", "Service changes not confirmed");
    case "price_not_confirmed": return w("没确认新价格", "New price not confirmed");
    case "balance": return w("余额不够续订", "Insufficient balance to renew");
    case "unavailable": return w("续订时 Share 一直不可用", "Share stayed unavailable during renewal");
    case "owner_changed": return w("Share 已更换卖家", "Share changed sellers");
    case "client_retired":
    case "client_subdomain_takeover": return w("原设备已停止提供这个 Share", "Original device stopped serving this Share");
    case "trial_over": return w("试用到期", "Trial expired");
    case "trial_spent": return w("试用额度已用完", "Trial quota used up");
    case "trial_failed": return w("试用没开通", "Trial did not start");
    case "purchased": return w("已转为付费订阅", "Converted to a paid subscription");
    case "start_cancelled": return w("买家取消了等待", "Buyer cancelled before activation");
    case "start_unavailable": return w("开通时 Share 一直不可用", "Share stayed unavailable at activation");
    case "client_silent": return w("你的 Client 没有响应", "Your Client did not respond");
    case "client_refused": return w("你的 Client 没有接受", "Your Client declined the order");
    case "period_over": return w("本期已结束", "Period ended");
    case "plan_changed": return w("续订方案变了", "Renewal plan changed");
    case "exit": break;
    default: return ended;
  }
  const early = w("提前退出", "Left early");
  const prefix = early + w("：", " · ");
  switch (cause) {
    case undefined:
    case null: return early;
    case "outage": {
      if (!downMs || !window) return early;
      const time = duration(downMs, w);
      if (platform) return prefix + w(`平台停机 ${time}`, `platform down for ${time}`);
      const down = window === "week" ? w(`7 天内共中断 ${time}`, `down for ${time} in 7 days`)
        : w(`连续中断 ${time}`, `down for ${time} in a row`);
      if (!platformMs) return prefix + down;
      const part = duration(platformMs, w);
      return prefix + down + w(`，其中平台停机 ${part}`, `, including ${part} of platform downtime`);
    }
    case "private_use": return prefix + w("租期内你自己也在用", "you also used the Share during the rental");
    case "downgraded":
    case "plan": return prefix + w("套餐变了", "plan changed");
    case "provider": return prefix + w("供应商变了", "provider changed");
    case "model": return prefix + w("固定模型变了", "fixed model changed");
    case "removed": return prefix + w("用过的模型不能选了", "a previously used model became unavailable");
    case "answered": return prefix + w("上游报告的回答模型与挂售不符", "upstream reported a different model from the one listed");
    default: return ended;
  }
}

export function endReason(reason: string | null, w: Words, trial = false) {
  switch (reason) {
    case "cancelled":
      return w("你取消了续订", "You cancelled");
    case "seller_declined":
      return w("车主不再续订", "The seller did not renew");
    case "offer_closed":
      return w("车主下架了", "The seller closed the listing");
    case "client_gone":
      return trial ? w("卖家的 Client 连续 7 天没有上线，试用已结束，没有扣款", "The seller’s Client was offline for 7 consecutive days. Your trial ended at no charge.")
        : w("卖家的 Client 连续 7 天没有上线，订阅已结束，剩余的钱已退回", "The seller’s Client was offline for 7 consecutive days. Your subscription ended and the remaining balance was refunded.");
    case "content_not_confirmed":
      return w("未确认新的服务内容，到期结束", "The subscription ended because the new service was not confirmed");
    case "price_not_confirmed":
      return w("没有确认新的价格或天数", "The new price or length was not confirmed");
    case "balance":
      return w("余额不足，没有续上", "The balance was too low to renew");
    case "unavailable":
      return w("一直不可用，没有续上", "It stayed down");
    case "exit":
      return w("你提前退出了", "You left early");
    case "trial_over":
      return w("试用时间到了", "The trial time is over");
    case "trial_spent":
      return w("试用额度用完了", "The trial quota is used up");
    case "purchased":
      return w("已转为正式订阅", "Became a subscription");
    case "start_cancelled":
      return w("你取消了等待，款项已全额退回", "You cancelled before activation. The full amount was released.");
    case "start_unavailable":
      return w("等了 24 小时，卖家的 Share 一直不可用，没有扣款", "The seller’s Share was unavailable for 24 hours. You weren’t charged.");
    case "client_silent":
      return w("车主的 Client 没有响应，没有扣款", "The seller's Client did not answer; nothing was charged");
    case "client_refused":
      return w("车主的 Client 没有接受，没有扣款", "The seller’s Client declined the order. You were not charged.");
    case "trial_failed":
      return w("没有开通，试用次数已还给你", "It did not start; you can try again");
    default:
      return w("已结束", "Ended");
  }
}

export function explain(reason: unknown, w: Words): string {
  if (!(reason instanceof ApiError))
    return reason instanceof Error && reason.name === "AuthError"
      ? w("登录已过期，请重新登录", "Please sign in again")
      : w("网络不通，稍后再试", "The network failed. Try again.");
  const { details = {}, code } = reason;
  const dollars = (key: string) => "$" + String(details[key] ?? "");
  switch (code) {
    case "MARKET_RENTALS_PAUSED":
      return messages[w("zh-CN", "en") as AppLocale]["market.rentalsPaused"];
    case "DAILY_SALES_DISABLED":
      return w("销售还没有开启", "Sales are not open yet");
    case "DAILY_PERIOD_INVALID":
    case "DAILY_QUOTE_STALE":
    case "DAILY_REVISION_CHANGED":
      return w("内容刚刚变了，请再看一眼后重试", "Something just changed. Check it and try again.");
    case "DAILY_CHANGE_PENDING":
      return w("上一次改动还在等车主的 Client 确认，稍后再试", "An earlier change is still waiting for the seller's Client");
    case "DAILY_OFFER_CLOSED":
      return w("车主已经暂停或下架", "The seller has paused or closed this listing");
    case "DAILY_OWN_SHARE":
      return w("不能买自己的 Share", "You cannot buy your own Share");
    case "DAILY_NOT_FOR_THIS_BUYER":
      return w("车主没有对你开放", "The seller has not opened it to you");
    case "DAILY_ALREADY_HAS_ACCESS":
      return w("你已经能用这个 Share，不用再买", "You already have access to this Share");
    case "DAILY_ALREADY_SUBSCRIBED":
      return w("你已经订阅了它，请在“我的订阅”里加额度", "You already subscribe to it; add quota under My subscriptions");
    case "DAILY_QUOTA_INVALID":
      return w("额度要是 $5 的倍数，并且不低于最低购买", "The quota must be a multiple of $5 and not below the minimum");
    case "DAILY_MODE_FIXED":
      return w("整租和按额度卖不能互相改，请下架后重新上架", "A listing cannot switch between whole and by quota; close it and list again");
    case "DAILY_CAPACITY_CHANGED":
      if (details.availableDailyUsd === 0) return w("已经被别人买走", "Somebody else has just bought it");
      return w(`只剩 ${dollars("availableDailyUsd")}/天，请改小一点`, `Only ${dollars("availableDailyUsd")} a day is left`);
    case "DAILY_REMAINDER_TOO_SMALL":
      return w("这样买会剩下一小块没人能买，请换个额度", "This would leave a rest nobody can buy; pick another amount");
    case "DAILY_BUYERS_FULL":
      return w("买家已满", "It has all the buyers it can take");
    case "DAILY_NOT_ACTIVE":
      return w("订阅现在不能改", "The subscription cannot be changed right now");
    case "DAILY_TRIAL_USED":
      return w("你已经试用过这个 Share", "You have already tried this Share");
    case "DAILY_TRIAL_OFF":
      return w("车主没有开放试用", "The seller offers no trial");
    case "DAILY_TRIAL_BUSY":
      return w("试用的人太多，稍后再来", "Trials are taken for now; come back later");
    case "DAILY_DECLINE_TOO_LATE":
      return w("离到期不足 72 小时，这一次会照常续订", "Less than 72 hours are left; this renewal goes ahead");
    case "DAILY_NOT_WAITING":
      return w("订单不在等待开通中，请刷新订阅。", "This order isn’t waiting to start. Refresh your subscription.");
    case "DAILY_EXIT_NOT_ALLOWED":
      return w("当前不符合提前退出条件，请刷新订阅。", "Early exit is unavailable. Refresh your subscription.");
    case "DAILY_POOL_CLOSED":
      return w("这个拼团已经结束", "This group is over");
    case "DAILY_POOL_JOINED":
      return w("你已经参加了。要改额度，先退出再重新参团", "You are already in. To change the amount, leave and join again");
    case "DAILY_POOL_REACHED":
      return w("已经成团，车主正在上线，现在不能退出。没按时上线会全额解冻", "The target is met and the seller is getting ready, so nobody can leave now. If the Share does not arrive, everything is released");
    case "DAILY_POOL_NOT_REACHED":
      return w("还没成团", "The target is not met yet");
    case "DAILY_POOL_WRONG_PLAN":
      return w(`这个 Share 不是 ${String(details.plan ?? "")}`, `This Share does not run on ${String(details.plan ?? "")}`);
    case "DAILY_POOL_SHARE_IN_USE":
      return w("这个 Share 还有人在用（订阅没结束，或参团买家已在授权名单里），请换一个，或先移除授权", "Somebody still has access to this Share. Use another one or remove that access first");
    case "DAILY_POOL_TERMS_INVALID":
      return w("请检查成团额度和截止时间", "Check the target and the closing time");
    case "DAILY_POOL_MINIMUM_TOO_SMALL":
      return w(`最多 ${details.maxBuyers} 个买家，每人最少要 ${dollars("minDailyUsd")} 才保证能成团`, `With ${details.maxBuyers} buyers at most, each needs at least ${dollars("minDailyUsd")} to be sure to reach the target`);
    case "DAILY_POOL_BLOCKED":
      return w("上次成团后没有上线，7 天内不能再发起", "An earlier group was not delivered; you can start one again after 7 days");
    case "DAILY_POOL_LIMIT":
      return w("最多同时发起 3 个拼团，先结束一个", "Three groups at a time; finish one first");
    case "DAILY_NO_PRICED_MODEL":
      return shareReason("no_priced_model", w);
    case "DAILY_OFFER_EXISTS":
      return w("这个 Share 已经在售", "This Share is already on sale");
    case "DAILY_SHARE_NOT_SELLABLE":
    case "DAILY_SHARE_UNAVAILABLE":
      return shareReason(String(details.reason ?? ""), w);
    case "DAILY_TERMS_INVALID":
      return w("请检查填的额度和价格", "Check the amounts and the price");
    case "DAILY_POLICY_INVALID":
      return w("有一项超出允许范围", "A setting is outside its allowed range");
    case "DAILY_CLAIM_EXISTS":
      return w("这一天已经申诉过了", "This day was already disputed");
    case "DAILY_CLAIMS_FULL":
      return w("还有申诉没处理完，等有结果再提交", "Wait until your open claims are decided");
    case "DAILY_CLAIM_REASON":
      return w("请写清楚问题，至少 5 个字", "Describe the problem in at least 5 characters");
    case "DAILY_CLAIM_DECIDED":
      return w("这条申诉已经处理过了", "This claim was already decided");
    case "MARKET_WALLET_REQUIRED":
      return w(
        `余额还差 ${money(String(details.shortfallUnits ?? 0))}`,
        `The balance is ${money(String(details.shortfallUnits ?? 0))} short`,
      );
    case "MARKET_FINANCE_HOLD":
      return w("账目正在核对，这一步暂时不能做。余额不变，API 照常使用。", "This step is paused while we check the records. Your balance is unchanged and API calls keep working.");
  }
  if (code?.startsWith("DAILY_CLAIM")) return w("这一天不能申诉了", "This day can no longer be disputed");
  if (reason.status === 401) return w("请先登录", "Please sign in");
  if (reason.status === 404) return w("找不到，可能已经删除", "Not found; it may have been removed");
  if (reason.status >= 500) return w("服务暂时不可用，稍后再试", "The service is unavailable. Try again later.");
  return reason.message;
}
