import { forecastText } from "./account-forecast";
import { accessRequestHref, sellerClaimHref, shareTerminationHref } from "./market-todos";
import { workspaceHref } from "./client-workspace";
import { financeDeskHref, perpayOrderHref } from "@/lib/finance-navigation";
import { formatMinorUsd, formatWalletUnits, suggestedTokenTopupUnits, walletTopupCheckoutHref, walletTopupHref } from "./market-wallet-money";
import { authFetch } from "@/lib/auth";
import { parseJson } from "@/lib/api";
import { interpolate, messages, type MessageKey } from "@/lib/i18n";
import { formatTokenAmount, formatTokenMillions } from "./token-units";
import { faceLabel, money } from "./voucher-text";
import { money as dailyMoney } from "@/components/market/daily/model";
import { validId as dailyId } from "@/components/market/daily/route";
import voucherNotices from "./voucher-order-notices.json";
import { clientMarketMineHref, clientMarketTenantHref, marketAlertHref, PROVIDER_INCOME_HREF, shareDailyHref, shareMarketHref, shareMarketTenantHref, voucherMarketHref, WALLET_SELL_HREF } from "./dashboard-nav";
import { clientTerminationHref } from "@/lib/client-termination";
import { DASHBOARD_ACCOUNT_NOTIFICATIONS_PATH, DASHBOARD_ACCOUNT_SECURITY_PATH, shareCardHref, shareLimitsHref } from "./dashboard-nav";

export type UserNotification = {
  id: string;
  category: "wallet" | "service" | "client" | "system";
  eventKind: string;
  objectKind: string;
  objectId: string;
  payload: Record<string, unknown>;
  readAt: string | null;
  ended?: boolean;
  createdAt: string;
};
export type NotificationFeed = {
  items: UserNotification[];
  nextCursor: string | null;
  unread: number;
  readThrough: string | null;
};

/** A malformed event must not take down the shared navigation. */
export function notificationFeed(value: unknown): NotificationFeed {
  if (!value || typeof value !== "object") throw new Error("Invalid notification feed");
  const page = value as Record<string, unknown>;
  if (!Array.isArray(page.items) || !Number.isSafeInteger(page.unread) || (page.unread as number) < 0) {
    throw new Error("Invalid notification feed");
  }
  const items = page.items.filter((item): item is UserNotification => !!item && typeof item === "object"
    && typeof item.id === "string" && ["wallet", "service", "client", "system"].includes(item.category)
    && typeof item.eventKind === "string" && typeof item.objectKind === "string" && typeof item.objectId === "string"
    && typeof item.createdAt === "string" && Number.isFinite(Date.parse(item.createdAt))
    && (item.readAt === null || typeof item.readAt === "string")
    && !!item.payload && typeof item.payload === "object" && !Array.isArray(item.payload))
    .map(item => ({ ...item, ended: item.ended === true }));
  return { items, unread: page.unread as number,
    nextCursor: typeof page.nextCursor === "string" ? page.nextCursor : null,
    readThrough: typeof page.readThrough === "string" ? page.readThrough : null };
}

export async function getNotifications(cursor?: string) {
  return notificationFeed(await parseJson<unknown>(await authFetch(
    `/v1/notifications${cursor ? `?cursor=${encodeURIComponent(cursor)}` : ""}`, { cache: "no-store" },
  )));
}

export function isNotificationUnread(item: UserNotification) {
  return item.readAt === null && item.ended !== true;
}

export function shouldLoadMoreForUnread(items: readonly UserNotification[], nextCursor: string | null, unread: number) {
  return !!nextCursor && unread > 0 && !items.some(isNotificationUnread);
}

export function canMarkNotificationRead(item: UserNotification, pending: ReadonlySet<string>) {
  return isNotificationUnread(item) && !pending.has(item.id);
}

export function notificationAmount(item: UserNotification) {
  if (item.eventKind === "client_termination_settled" || item.eventKind === "client_termination_claim") return null;
  const { payload } = item;
  if (typeof payload.amountMinor === "number" && Number.isSafeInteger(payload.amountMinor)) return formatMinorUsd(payload.amountMinor);
  if (typeof payload.amountUnits === "string" && /^-?\d+$/.test(payload.amountUnits)) return formatWalletUnits(payload.amountUnits);
  return null;
}

/** A cursor can overlap a refreshed row. Keep its place and take the new state. */
export function appendNotificationPage(current: NotificationFeed, page: NotificationFeed): NotificationFeed {
  const rows = new Map(current.items.map(item => [item.id, item]));
  for (const item of page.items) rows.set(item.id, item);
  return { ...current, items: Array.from(rows.values()), nextCursor: page.nextCursor, unread: page.unread };
}

/** Between snapshots a loaded row can end, or another event can arrive. */
export function notificationCountMismatch(items: UserNotification[], nextCursor: string | null, unread: number) {
  const loaded = items.filter(isNotificationUnread).length;
  return nextCursor ? loaded > unread : loaded !== unread;
}

/** After concurrent reads, keep the loaded tail if the fresh first page still joins it. */
export function reconcileNotificationPage(current: NotificationFeed, page: NotificationFeed): NotificationFeed {
  const last = page.items.at(-1)?.id;
  const end = page.nextCursor ? current.items.findIndex(item => item.id === last) : -1;
  if (end < 0) return page;
  // readAt and ended both come from the fresh snapshot for every overlapping ID.
  const refreshed = new Set(page.items.map(row => row.id));
  const older = current.items.slice(end + 1).filter(item => !refreshed.has(item.id));
  const items = page.items.concat(older);
  if (notificationCountMismatch(items, current.nextCursor, page.unread)) return page;
  return { ...page, items, nextCursor: current.nextCursor };
}

/** Optimistic change, confirmation or rollback of one row, preserving other in-flight reads. */
export function updateNotificationRead(feed: NotificationFeed, id: string, readAt: string | null, unread?: number): NotificationFeed {
  const item = feed.items.find(row => row.id === id);
  if (!item) return feed;
  const delta = Number(isNotificationUnread({ ...item, readAt })) - Number(isNotificationUnread(item));
  return {
    ...feed,
    items: feed.items.map(row => row.id === id ? { ...row, readAt } : row),
    unread: unread ?? Math.max(0, feed.unread + delta),
  };
}

export async function markNotificationRead(id: string, through?: string, keepalive = false) {
  const result = await parseJson<{ unread: number; readAt: string }>(await authFetch(
    `/v1/notifications/${encodeURIComponent(id)}/read`, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ through }), keepalive,
    },
  ));
  if (!Number.isSafeInteger(result?.unread) || result.unread < 0 || !result.readAt) throw new Error("Invalid notification receipt");
  return result;
}

/** Settings name a type; the bell's own titles may hold values from one notice. */
export function notificationTypeKey(kind: string): MessageKey {
  const key = `marketNotifications.kind.${kind}`;
  return key in messages.en ? (key as MessageKey) : notificationKindKey(kind);
}

function ownShareLimit({ objectKind, eventKind, payload: { shares } }: UserNotification) {
  return objectKind === "share_access" && (eventKind === "share_quota_low" || eventKind === "share_quota_exhausted")
    && Array.isArray(shares) && shares.length === 1 && shares[0]?.own === true;
}

// Outgoing Share notices also reject IP addresses in place of a Share ID.
function isIpLiteral(id: string) {
  if (id.includes(":")) return /^[\da-f:.]+$/i.test(id) && URL.canParse(`https://[${id}]/`);
  const octets = id.split(".");
  return octets.length === 4 && octets.every(s => /^(0|[1-9]\d{0,2})$/.test(s) && Number(s) <= 255);
}

/** Password notices are stored as "service", but are not about a rental. */
export function notificationCategoryKey(item: UserNotification): MessageKey {
  if (item.eventKind === "chat_reply") return "notificationCenter.kind.chat_reply";
  if (ownShareLimit(item)) return "notificationCenter.category.ownLimit";
  if (item.objectKind === "share_access") return "notificationCenter.category.shareAccess";
  return `notificationCenter.category.${item.eventKind === "login_password_changed" || item.eventKind === "login_new_device" ? "security" : item.category}`;
}

export function notificationKindKey(kind: string): MessageKey {
  const key = `notificationCenter.kind.${kind}`;
  if (key in messages.en) return key as MessageKey;
  const marketKey = `marketNotifications.kind.${kind}`;
  return (marketKey in messages.en ? marketKey : "notificationCenter.other") as MessageKey;
}

const orderCopy: Record<string, Record<string, { zh: string[]; en: string[] }>> = voucherNotices;

export function voucherOrderNotice(p: Record<string, unknown>, locale: string) {
  const lang = locale.startsWith("zh") ? "zh" : "en";
  const deposited = p.action === "delivered" && p.role === "buyer" &&
    typeof p.creditedMinor === "number" && p.creditedMinor > 0;
  const action = typeof p.action === "string" ? orderCopy[deposited ? "deposited" : p.action] : undefined;
  // A seller receipt requires an explicit seller delivery. Older rows don't say who delivered.
  const role = p.action === "delivered" && p.role === "seller" ? p.deliveredBy : p.role;
  const lines = action?.[typeof role === "string" ? role : ""]?.[lang] ?? action?.default?.[lang];
  if (!lines) return null;
  const { quantity, faceMinor, payMinor, currency, dueAt } = p;
  const facts: Record<string, string> = {};
  if (typeof p.minutes === "number" && Number.isSafeInteger(p.minutes) && p.minutes > 0)
    facts.minutes = String(p.minutes);
  if (typeof quantity === "number" && Number.isSafeInteger(quantity) && quantity > 0 &&
      typeof faceMinor === "number" && Number.isSafeInteger(faceMinor) && faceMinor > 0) {
    const face = faceLabel(faceMinor);
    facts.cards = lang === "zh" ? `${quantity} 张 ${face} 卡密`
      : `${quantity} × ${face} ${quantity === 1 ? "voucher" : "vouchers"}`;
  }
  if (typeof payMinor === "number" && Number.isSafeInteger(payMinor) && payMinor > 0 && (currency === "USD" || currency === "CNY")) {
    facts.pay = money(payMinor, currency);
  }
  if (typeof dueAt === "string" && Number.isFinite(Date.parse(dueAt))) {
    facts.dueAt = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(dueAt));
  }
  const [title, ...clauses] = lines;
  return {
    title: interpolate(title, { dueAt: facts.dueAt ?? "到期时" }),
    summary: clauses.map(line => interpolate(line, facts)).filter(line => !line.includes("{")).join(lang === "en" ? ". " : p.action === "disputed" || p.action === "reversed" ? "。" : "，"),
  };
}

export function isChannelNotice({ eventKind }: UserNotification) {
  return eventKind === "email_unreachable" || eventKind === "telegram_unreachable";
}

type AccessShare = Record<string, unknown>;

function grantAmount(s: AccessShare, field: "limit" | "used", locale: string) {
  const value = s[field];
  if (typeof value !== "string" || !/^(0|[1-9]\d{0,38})$/.test(value)) return "";
  if (s.unit === "tokens") {
    const n = Number(value);
    if (!Number.isSafeInteger(n)) return value + " tokens";
    return (field === "limit" ? formatTokenMillions : formatTokenAmount)(n, locale) + " tokens";
  }
  if (s.unit !== "picos") return "";
  // Keep exact limits. Cut usage at cents before any floating-point conversion.
  const digits = value.padStart(13, "0");
  const fraction = field === "used" ? digits.slice(-12, -10) : digits.slice(-12).replace(/0+$/, "");
  return "$" + digits.slice(0, -12) + (fraction ? "." + fraction : "");
}

function shareAccessNotice({ eventKind, payload }: UserNotification, locale: string, at: (ms: number) => string) {
  const { shares } = payload;
  if (!Array.isArray(shares) || !shares.length || !shares.every(s => s && typeof s === "object" && !Array.isArray(s))) return null;
  const zh = locale.startsWith("zh");
  const copy = messages[zh ? "zh-CN" : "en"];
  const name = (s: AccessShare) => typeof s.name === "string" && /^[a-zA-Z0-9-]{1,63}$/.test(s.name) ? s.name : "Share";
  const date = (ms: unknown) => typeof ms === "number" && Number.isFinite(new Date(ms).getTime()) ? at(ms) : "";
  const first = shares[0];
  const group = shares.length > 1;
  const values = { share: name(first), count: shares.length };
  if (eventKind === "share_free_ended") {
    if (typeof first.marketAvailable !== "boolean") return null;
    const title = interpolate(copy[group ? "notificationCenter.access.freeEndedGroup" : "notificationCenter.access.freeEnded"], values);
    const intro = copy[first.marketAvailable ? "notificationCenter.access.otherShares" : "notificationCenter.access.setAlert"];
    return { title, summary: group ? [intro, ...shares.map(name)].join("\n") : intro };
  }
  if (eventKind === "share_free_listed") {
    const title = interpolate(copy[group ? "notificationCenter.access.freeListedGroup" : "notificationCenter.access.freeListed"], values);
    if (payload.rentalsPaused === true) {
      const paused = zh ? "现在暂停了新的租用。" : "New rentals are paused right now.";
      return { title, summary: group ? [paused, ...shares.map(name)].join("\n") : paused };
    }
    const rows = [];
    for (const s of shares) {
      if (typeof s.dailyUnits !== "string" || !/^[1-9]\d{0,14}$/.test(s.dailyUnits)) return null;
      const price = interpolate(copy["notificationCenter.access.fromPrice"], { price: dailyMoney(s.dailyUnits) });
      const trial = s.trial === true ? (zh ? "" : " ") + copy["notificationCenter.access.trial"] : "";
      rows.push((group ? name(s) + (zh ? "，" : ". ") : "") + price + trial);
    }
    return { title, summary: rows.join("\n") };
  }
  if (eventKind === "share_access_granted") {
    const title = interpolate(copy[group ? "notificationCenter.access.grantedGroup" : "notificationCenter.access.granted"], values);
    const intro = copy[group ? "notificationCenter.access.groupBody" : "notificationCenter.access.grantBody"];
    const rows = shares.map((s: AccessShare) => {
      const limit = grantAmount(s, "limit", locale);
      const period = typeof s.period === "string" ? copy[`notificationCenter.access.period.${s.period}` as MessageKey] : "";
      const time = date(s.expiresAtMs);
      const details = [
        limit && period && interpolate(copy["notificationCenter.access.allowance"], { limit, period }),
        time && interpolate(copy["notificationCenter.access.valid"], { time }),
      ].filter(Boolean).join(zh ? "" : " ");
      return group ? name(s) + (details ? (zh ? "。" : ". ") + details : "") : details;
    });
    return { title, summary: [intro, ...rows].filter(Boolean).join(group ? "\n" : zh ? "" : " ") };
  }
  if (eventKind === "share_access_ended") {
    const key = group ? "notificationCenter.access.endedGroup" : first.expired === true ? "notificationCenter.access.expired" : "notificationCenter.access.ended";
    const intro = copy[group || first.expired === true ? "notificationCenter.access.expiryBody" : "notificationCenter.access.endBody"];
    const rows = group ? shares.map((s: AccessShare) => interpolate(
      copy[s.expired === true ? "notificationCenter.access.expiredRow" : "notificationCenter.access.offRow"], { share: name(s) })) : [];
    return { title: interpolate(copy[key], values), summary: [intro, ...rows].join("\n") };
  }
  const low = eventKind === "share_quota_low";
  if (group || (!low && eventKind !== "share_quota_exhausted")) return null;
  const used = grantAmount(first, "used", locale);
  const limit = grantAmount(first, "limit", locale);
  const time = date(first.resetsAtMs);
  if (!limit || (low && !used)) return null;
  if (first.own === true) {
    const title = interpolate(copy[low ? "notificationCenter.access.ownLow" : "notificationCenter.access.ownFull"], values);
    const body = low ? (time ? "notificationCenter.access.ownLowBody" : "notificationCenter.access.ownLowTotal")
      : (time ? "notificationCenter.access.ownFullBody" : "notificationCenter.access.ownFullTotal");
    const parts = [interpolate(copy[body], { used, limit, time })];
    if ("accountWindow" in first) {
      const reading = date(first.observedMs);
      const left = first.remainingPercent;
      const window = first.accountWindow === "seven_day" ? "notificationCenter.access.accountWeekly"
        : first.accountWindow === "30_day" ? "notificationCenter.access.accountMonthly" : null;
      if (window && reading && Number.isInteger(left) && left >= 1 && left <= 100) {
        parts.push(interpolate(copy[window], { left, at: reading }),
          copy[low || first.accountReady !== true ? "notificationCenter.access.raise" : "notificationCenter.access.resume"],
          copy["notificationCenter.access.accountUsage"]);
      } else {
        parts.push(copy["notificationCenter.access.accountUnknown"]);
      }
    }
    return { title, summary: parts.join(zh ? "" : " ") };
  }
  const body = low ? (time ? "notificationCenter.access.lowBody" : "notificationCenter.access.lowTotal")
    : (time ? "notificationCenter.access.fullBody" : "notificationCenter.access.fullTotal");
  return { title: interpolate(copy[low ? "notificationCenter.access.low" : "notificationCenter.access.full"], values),
    summary: interpolate(copy[body], { used, limit, time }) };
}

/** The Router renders notices from the same snapshot as Telegram. */
export function localizedNotice(item: UserNotification, locale: string, at = (ms: number) => new Date(ms).toLocaleString(locale)) {
  if (item.objectKind === "share_access") return shareAccessNotice(item, locale, at);
  const { eventKind, category, payload } = item;
  if (isChannelNotice(item)) {
    const copy = messages[locale.startsWith("zh") ? "zh-CN" : "en"];
    const { code } = payload;
    const summary = eventKind === "telegram_unreachable"
      ? copy[payload.emailFallback === false ? "notificationCenter.telegramRebind" : "notificationCenter.telegramFallback"]
      : code === "bounced" || code === "suppressed" || code === "complained"
        ? copy[`account.notifications.emailIssue.${code}`]
        : null;
    return { title: copy[notificationKindKey(eventKind)], summary };
  }
  if (eventKind === "chat_reply") {
    const { name, clientLabel, count } = payload;
    if (typeof name !== "string" || !name.trim() || /[@\p{Cc}]/u.test(name)
      || typeof count !== "number" || !Number.isSafeInteger(count) || count < 1) return null;
    const client = typeof clientLabel === "string" && !/[@\p{Cc}]|:\/\//u.test(clientLabel) ? clientLabel.trim() : "";
    const copy = messages[locale.startsWith("zh") ? "zh-CN" : "en"];
    const title = client
      ? copy[count === 1 ? "notificationCenter.chatReply.one" : "notificationCenter.chatReply.many"]
      : copy[count === 1 ? "notificationCenter.chatReply.oneUnnamed" : "notificationCenter.chatReply.manyUnnamed"];
    return { title: interpolate(title, { name, client, n: count }), summary: null };
  }
  if (eventKind === "client_console_down" || eventKind === "client_console_back") {
    const { clients } = payload;
    if (!Array.isArray(clients) || !clients.length) return null;
    const copy = messages[locale.startsWith("zh") ? "zh-CN" : "en"];
    const down = eventKind === "client_console_down";
    if (clients.length > 1) {
      const title = copy[down ? "notificationCenter.consolesDown" : "notificationCenter.consolesBack"];
      return { title: interpolate(title, { count: clients.length }), summary: down ? copy["notificationCenter.consolesHelp"] : null };
    }
    const client = clients[0]?.clientLabel;
    if (typeof client !== "string" || !/^[a-zA-Z0-9_-]{1,63}$/.test(client)) return null;
    const title = copy[down ? "notificationCenter.consoleDown" : "notificationCenter.consoleBack"];
    return { title: interpolate(title, { client }), summary: down ? copy["notificationCenter.consoleHelp"] : null };
  }
  if (eventKind === "share_account_failed" || eventKind === "share_account_ok") {
    const { accounts } = payload;
    if (!Array.isArray(accounts) || !accounts.length) return null;
    const copy = messages[locale.startsWith("zh") ? "zh-CN" : "en"];
    const account = accounts[0]?.name;
    const count = accounts.length;
    const failed = eventKind === "share_account_failed";
    if (count > 1) {
      const title = copy[failed ? "notificationCenter.accountsFailed" : "notificationCenter.accountsOk"];
      return { title: interpolate(title, { count }), summary: null };
    }
    if (typeof account !== "string" || !account.trim() || /[@\r\n]/.test(account)) return null;
    const title = copy[failed ? "notificationCenter.accountFailed" : "notificationCenter.accountOk"];
    return { title: interpolate(title, { account }), summary: null };
  }
  if (eventKind === "share_account_low" || eventKind === "share_account_used_up") {
    const { shares, window, usedPercent, plan, resetsAtMs, runsOutMs } = payload;
    const low = eventKind === "share_account_low";
    if (!Array.isArray(shares) || !shares.length || typeof usedPercent !== "number"
      || (window !== "seven_day" && window !== "30_day")
      || typeof resetsAtMs !== "number" || !Number.isFinite(new Date(resetsAtMs).getTime())
      || (low ? typeof runsOutMs !== "number" || !Number.isFinite(new Date(runsOutMs).getTime()) : runsOutMs !== null)) return null;
    const zh = locale.startsWith("zh");
    const title = messages[zh ? "zh-CN" : "en"][notificationKindKey(eventKind)];
    const timing = forecastText({ window, resetsAtMs, runsOutMs: typeof runsOutMs === "number" ? runsOutMs : null }, locale);
    const names = shares.map(s => s?.name).filter(name => typeof name === "string" && !name.includes("@")).join(", ");
    const percent = Math.floor(usedPercent * 10) / 10;
    const detail = zh ? `已用 ${percent}%。${timing}。百分比是整个账号的，包括在别处的用量。${low ? "只是按这几天的平均速度推算，实际可能更早或更晚。" : ""}`
      : `${percent}% used. ${timing} This includes usage elsewhere on the same account.${low ? " The quota may run out earlier or later." : ""}`;
    return { title, summary: [typeof plan === "string" && !plan.includes("@") && plan, names, detail].filter(Boolean).join(" · ") };
  }
  if (eventKind === "voucher_order_updated") return voucherOrderNotice(payload, locale);
  if (eventKind === "topup_reversed" && !payload.titleZh) return null;
  const overflowLimit = (eventKind === "token_key_limit_low" || eventKind === "token_key_limit_used")
    && typeof payload.subscriptionId === "string" && payload.subscriptionId;
  const presence = (eventKind === "client_offline" || eventKind === "client_recovered")
    && typeof payload.summaryEn === "string" && typeof payload.summaryZh === "string";
  // A renewal asked for before the custom source check ran out names its deadline.
  if (category !== "system" && !presence && !overflowLimit && typeof payload.validUntilMs !== "number" && !(eventKind === "topup_closed_unpaid" && payload.channel === "perpay")
    && !(eventKind === "voucher_seller_changed" && typeof payload.rate === "string")
    && !["market_access_approved", "client_lease_down", "client_lease_back", "client_lease_exit_free",
    "client_lease_changed", "client_lease_restored", "client_price_increase", "client_price_changed", "client_price_decision",
    "client_lease_expiring", "client_termination_settled", "client_termination_claim", "renewal_upcoming_shortfall",
    "contract_suspended", "contract_terminating_soon", "contract_resumed",
    "share_daily_claim", "token_claim", "secret_exposed", "login_password_changed", "login_new_device", "usage_high", "token_price_blocked", "token_price_up", "token_offer_changed", "token_source_expiring",
    "share_pool_reached", "share_pool_bound", "share_pool_failed", "share_termination_updated",
    "share_daily_sold", "share_daily_started", "share_daily_failed", "share_daily_ended", "share_daily_declined", "share_daily_exit_available", "share_daily_self_use", "share_daily_private_use",
    "token_restricted", "token_released", "token_dismissed", "token_refunded", "token_matured", "token_unlist_failed",
    "topup_review_required", "topup_payment_not_found", "topup_credited_received", "topup_refunded", "topup_duplicate_payment", "topup_reversed",
    "finance_hold", "market_maintenance", "market_sold", "seller_income_week", "share_daily_down", "share_daily_back", "share_daily_refunded", "share_daily_changed", "share_daily_listing_idle", "share_daily_ending", "share_listing_expiring", "share_daily_order_failed", "share_daily_order_waiting", "share_daily_renewal",
    "share_daily_renewal_short", "share_daily_paused", "share_daily_quota_low", "share_daily_quota_used"].includes(eventKind)) return null;
  const zh = locale.startsWith("zh");
  const title = zh && typeof payload.titleZh === "string" && payload.titleZh
    ? payload.titleZh
    : typeof payload.title === "string" ? payload.title : null;
  const summary = zh ? payload.summaryZh : payload.summaryEn;
  const country = payload.country;
  if (eventKind === "login_new_device" && typeof summary === "string" && typeof country === "string" && /^[A-Z]{2}$/.test(country)) {
    const name = new Intl.DisplayNames([locale], { type: "region" }).of(country) ?? country;
    return { title, summary: summary.replace(zh ? `（${country}）` : `(${country})`, zh ? `（${name}）` : `(${name})`) };
  }
  if (eventKind === "share_listing_expiring" && typeof summary === "string") {
    return { title, summary: summary.replace(/(\d{4}-\d\d-\d\d) (\d\d:\d\d) UTC/g, (stamp, date, time) => {
      const ms = Date.parse(`${date}T${time}:00Z`);
      return Number.isFinite(ms) ? at(ms) : stamp;
    }) };
  }
  return { title, summary: typeof summary === "string" ? summary : null };
}

function clientDrawerHref(id: string) {
  const encoded = encodeURIComponent(id);
  return `/?focusKind=client&focusId=${encoded}&drawerKind=client&drawerId=${encoded}`;
}

export function clientNotificationActions(item: UserNotification): { label: MessageKey; href: string }[] | null {
  if (item.ended) return null;
  if (item.eventKind === "chat_reply") {
    const id = item.payload.installationId;
    const href = typeof id === "string" && id.trim() && !/[@\p{Cc}]/u.test(id)
      ? "/?chat=" + encodeURIComponent(id) : "/";
    return [{ label: "notificationCenter.chatReply.view", href }];
  }
  if (item.eventKind === "client_console_down" || item.eventKind === "client_console_back") {
    const { clients } = item.payload;
    return Array.isArray(clients) && clients.length === 1
      ? [{ label: "notificationCenter.viewClient", href: clientDrawerHref(item.objectId) }]
      : [{ label: "notificationCenter.viewMyClients", href: "/?tab=mine&view=client" }];
  }
  return clientLeaseActions(item);
}

export function clientLeaseActions({ eventKind, payload, ended }: UserNotification): { label: MessageKey; href: string }[] | null {
  if (ended || typeof payload.leaseId !== "string" || !payload.leaseId) return null;
  const href = clientMarketTenantHref(`lease:${payload.leaseId}`);
  const canShop = !("rentalsPaused" in payload) || payload.rentalsPaused === false;
  const shop = canShop ? [{ label: "workspace.move.shop", href: "/client-market/?view=catalog&scope=all" } as const] : [];
  if (eventKind === "client_lease_expiring" || eventKind === "client_price_increase") {
    if (payload.term === "idle") return [{ label: "clientMarket.idle.keep", href }];
    const backup = { label: "clientMarket.expiry.backup", href: href + "&leaseAction=backup" } as const;
    if (payload.term === "price" || eventKind === "client_price_increase") return [
      { label: "clientMarket.price.review", href: href + "&leaseAction=renew" }, backup, ...shop,
    ];
    if (payload.term !== "monthly" && payload.term !== "trial") return [backup, ...shop];
    return [{
      label: payload.term === "trial" ? "clientMarket.afterTrial.continueTitle" : "clientMarket.expiry.renew",
      href: href + "&leaseAction=renew",
    }, backup, ...shop];
  }
  const manage = { label: "clientRentals.manage", href } as const;
  if (eventKind === "client_price_changed") return [manage];
  if (eventKind === "client_price_decision" || eventKind === "client_lease_changed" || eventKind === "client_lease_restored") {
    if (payload.role === "provider") return [{
      label: "notificationCenter.viewListings",
      href: clientMarketMineHref(typeof payload.listingId === "string" ? payload.listingId : undefined),
    }];
    if (eventKind === "client_lease_restored") return [manage];
  }
  if (eventKind === "client_lease_exit_free" || eventKind === "client_lease_changed") {
    return [{ label: "online.end", href: href + "&leaseAction=end" }, ...shop];
  }
  if (["client_lease_down", "client_lease_back", "renewal_upcoming_shortfall",
    "contract_suspended", "contract_terminating_soon", "contract_resumed"].includes(eventKind)) return [manage];
  if (eventKind === "client_termination_settled" && payload.role === "buyer") {
    return canShop ? [manage, { label: "clientMarket.expiry.rentAgain", href: "/client-market/?view=catalog&scope=all" }] : [manage];
  }
  return null;
}

export function hasQuotaFit({ eventKind, objectKind, payload, ended }: UserNotification) {
  const fit = payload.fit;
  return !ended && objectKind === "share_daily" && eventKind === "share_daily_renewal" && payload.role === "buyer" &&
    !!fit && typeof fit === "object" && "dailyUsd" in fit && typeof fit.dailyUsd === "number" && fit.dailyUsd > 0;
}

export function shareTrialAction({ eventKind, objectKind, payload }: UserNotification) {
  if (objectKind !== "share_daily" || eventKind !== "share_daily_ended" || payload.trial !== true) return null;
  if (payload.rentalsPaused === true) {
    return { href: "/share-market/", zh: "打开 Share 市场", en: "Open Share market" };
  }
  const { offerId, minDailyUsd } = payload;
  if (typeof offerId !== "string" || !/^[ -~]{1,320}$/.test(offerId) ||
      typeof minDailyUsd !== "number" || !Number.isSafeInteger(minDailyUsd) || minDailyUsd <= 0) {
    return { href: "/share-market/", zh: "看看其他 Share", en: "Browse Shares" };
  }
  const params = new URLSearchParams({ offer: offerId, dailyUsd: String(minDailyUsd) });
  return { href: `/share-market/?${params}`, zh: "查看并购买", en: "View and buy" };
}

export function groupedMarketAction({ eventKind, payload, ended }: UserNotification) {
  if (ended || !Array.isArray(payload.items)) return null;
  if (eventKind === "token_restricted") return { zh: "查看订单", en: "View orders" };
  if (eventKind !== "share_daily_ended" && eventKind !== "share_daily_exit_available") return null;
  return payload.role === "provider"
    ? { zh: "查看挂售", en: "View listings" }
    : { zh: "查看订阅", en: "View subscriptions" };
}

export function shareAccessActionKey(item: UserNotification): MessageKey {
  if (item.objectKind !== "share_access") return "notificationCenter.view";
  if (ownShareLimit(item)) return "notificationCenter.access.adjust";
  if (item.eventKind === "share_free_ended") return "notificationCenter.access.market";
  if (item.eventKind === "share_free_listed") return "notificationCenter.access.view";
  if (item.eventKind === "share_access_ended") return "notificationCenter.access.dashboard";
  return item.eventKind === "share_access_granted" ? "notificationCenter.access.open" : "notificationCenter.access.usage";
}

/** Only open market alerts can supply a dashboard path. Never follow a payload URL. */
export function notificationHref(item: UserNotification): string {
  if (item.ended && (item.objectKind === "client_lease" || typeof item.payload.leaseId === "string")) {
    if (item.eventKind === "client_lease_changed" && item.payload.role === "provider") {
      return clientMarketMineHref(typeof item.payload.listingId === "string" ? item.payload.listingId : undefined);
    }
    const lease = typeof item.payload.leaseId === "string" && item.payload.leaseId || item.objectId;
    return clientMarketTenantHref(`lease:${lease}`);
  }
  if (item.objectKind === "share_access") {
    const { shares } = item.payload;
    if (item.eventKind === "share_free_ended") return shareMarketHref();
    if (item.eventKind === "share_free_listed") {
      if (item.payload.rentalsPaused === true) return shareMarketHref();
      const offer = Array.isArray(shares) && shares.length === 1 && dailyId(shares[0]?.offerId);
      return shareMarketHref() + (offer ? "?offer=" + encodeURIComponent(offer) : "");
    }
    const id = Array.isArray(shares) && shares.length === 1 && shares[0]?.id;
    if (item.eventKind === "share_access_ended" || typeof id !== "string" || !/^[!-~]+$/.test(id) || id.includes("@")) return "/?tab=mine";
    if (ownShareLimit(item)) {
      if (id.length > 320 || isIpLiteral(id)) return "/?tab=mine";
      return shareLimitsHref(id);
    }
    return "/?focusKind=share&focusId=" + encodeURIComponent(id);
  }
  if (item.eventKind === "share_account_failed" || item.eventKind === "share_account_ok") {
    const { accounts } = item.payload;
    const id = Array.isArray(accounts) && accounts[0]?.shares?.[0]?.id;
    return typeof id === "string" && id ? "/?focusKind=share&focusId=" + encodeURIComponent(id) : "/";
  }
  if (item.eventKind === "share_account_low" || item.eventKind === "share_account_used_up") {
    const shares = item.payload.shares;
    const id = Array.isArray(shares) && shares[0]?.id;
    return typeof id === "string" && id && !id.includes("@") ? shareCardHref(id) : "/";
  }
  if (isChannelNotice(item)) return DASHBOARD_ACCOUNT_NOTIFICATIONS_PATH + "?tab=channels";
  if (item.category === "system" && item.objectKind === "incident"
    && (item.payload.kind === "database_backup_stale" || item.payload.kind === "database_backup_offsite_stale")) return "/operations/?section=service";
  if (item.category === "system" && item.objectKind === "incident"
    && (item.payload.kind === "router_entry_unreachable" || item.payload.kind === "router_peer_down" || item.payload.kind === "router_database_stuck")) return "/metrics/?tab=router";
  if (["topup_review_required", "topup_payment_not_found", "topup_credited_received", "topup_refunded", "topup_duplicate_payment", "topup_reversed"].includes(item.eventKind)
    || (item.eventKind === "topup_closed_unpaid" && item.payload.channel === "perpay")) {
    return walletTopupCheckoutHref(item.objectId);
  }
  if (item.category === "system" && item.objectKind === "incident" && item.eventKind === "operator_alert_firing"
    && item.payload.state !== "resolved" && typeof item.payload.kind === "string" && item.payload.kind.startsWith("market_")) {
    const { actionPath, kind, orderId, gatewayKind } = item.payload;
    if (typeof actionPath === "string" && /^\/[a-zA-Z0-9_-][a-zA-Z0-9_/?=&#-]*$/.test(actionPath)) return actionPath;
    // Older bell snapshots only have the payment reference.
    if (actionPath === undefined && typeof orderId === "string") {
      if (kind === "market_binance_possible_refund") return financeDeskHref("cases", orderId);
      if (kind === "market_topup_payment_reported") return gatewayKind === "perpay" ? perpayOrderHref(orderId)
        : `${financeDeskHref("cases")}&topup=${encodeURIComponent(orderId)}#market-finance-topup-recovery`;
    }
  }
  if (item.eventKind === "market_maintenance" && Array.isArray(item.payload.items)) {
    const product = item.payload.items[0];
    if (typeof product?.id === "string") {
      if (product.kind === "lease") return clientMarketTenantHref("lease:" + product.id);
      if (product.kind === "seat") return shareMarketTenantHref(product.id);
      return shareDailyHref("mine", product.id);
    }
  }
  const actions = clientNotificationActions(item);
  if (actions) return actions[0].href;
  if (item.eventKind === "seller_income_week") return PROVIDER_INCOME_HREF;
  if (item.eventKind === "market_sold" && item.objectKind === "client_lease") {
    return clientMarketMineHref(typeof item.payload.installationId === "string" ? item.payload.installationId : undefined);
  }
  if (item.eventKind === "earnings_converted") return WALLET_SELL_HREF;
  if (item.objectKind === "share_termination" || item.eventKind === "share_termination_updated") {
    return shareTerminationHref(typeof item.payload.terminationId === "string" ? item.payload.terminationId : item.objectId);
  }
  if (["token_claim", "share_daily_claim"].includes(item.eventKind) && item.payload.role === "provider") {
    if (item.ended) {
      if (item.eventKind === "token_claim") return `/token-market/?view=selling&order=${encodeURIComponent(item.objectId)}`;
      const shareId = typeof item.payload.shareId === "string" ? item.payload.shareId : undefined;
      return shareMarketHref({ workspace: "selling", shareId }) + `&buyer=${encodeURIComponent(item.objectId)}`;
    }
    if (item.payload.stage === "manual") return PROVIDER_INCOME_HREF;
    if (["opened", "reminder"].includes(String(item.payload.stage)) && typeof item.payload.claimId === "string") {
      const market = item.eventKind === "token_claim" ? "token" : "share";
      return sellerClaimHref(market, item.payload.claimId);
    }
  }
  if (item.objectKind === "token_order") {
    const view = item.payload.role === "provider" ? "selling" : "usage";
    if (item.eventKind === "token_restricted" && Array.isArray(item.payload.items)) return `/token-market/?view=${view}`;
    return `/token-market/?view=${view}&order=${encodeURIComponent(item.objectId)}`;
  }
  // A removed listing without a paid subscriber may be the first item.
  if (item.eventKind === "share_daily_ended" && item.objectKind === "token_listing" && Array.isArray(item.payload.items)) {
    return shareDailyHref("selling");
  }
  if (item.objectKind === "share_daily") {
    const trial = shareTrialAction(item);
    if (trial) return trial.href;
    if (item.eventKind === "share_listing_expiring") {
      const { items } = item.payload;
      const one = Array.isArray(items) && items.length === 1 ? items[0] : null;
      return shareMarketHref({ workspace: "selling", shareId: one?.listings === 1 && typeof one.shareId === "string" ? one.shareId : undefined });
    }
    if (item.eventKind === "share_daily_listing_idle" || item.eventKind === "share_daily_ending" || item.eventKind === "share_daily_order_failed" || item.eventKind === "share_daily_order_waiting") return shareMarketHref({ workspace: "selling", shareId: item.objectId });
    if (Array.isArray(item.payload.items)) return shareDailyHref(item.payload.role === "provider" ? "selling" : "mine");
    if (item.payload.role === "provider" && (item.eventKind === "share_daily_down" || item.eventKind === "share_daily_back" || item.eventKind === "share_daily_changed")) {
      return shareMarketHref({ workspace: "selling", shareId: item.objectId });
    }
    const { shareId } = item.payload;
    if (item.payload.role === "provider" && typeof shareId === "string" && shareId &&
        ["share_daily_sold", "share_daily_ended", "share_daily_claim"].includes(item.eventKind)) {
      const listing = shareMarketHref({ workspace: "selling", shareId });
      if (item.eventKind === "share_daily_ended" && item.payload.reason === "client_gone" && !item.payload.subscriptionId) return listing;
      return listing + `&buyer=${encodeURIComponent(item.objectId)}`;
    }
    const href = shareDailyHref(item.payload.role === "provider" ? "selling" : "mine", item.objectId);
    if (item.ended) return href;
    if (hasQuotaFit(item)) return `${href}&adjust=fit`;
    if (item.eventKind === "share_daily_down" && typeof item.payload.overflowLimitUsd === "number") return `${href}&adjust=overflow`;
    if (Number(item.payload.overflowLimitUsd) > 0) return href;
    return item.payload.canAdd === true && (item.eventKind === "share_daily_quota_low" || item.eventKind === "share_daily_quota_used")
      ? `${href}&adjust=1` : href;
  }
  if (item.objectKind === "share_pool") return "/share-market/?view=pools";
  if (item.objectKind === "market_access_request") {
    const product = typeof item.payload.productKind === "string" ? item.payload.productKind : "";
    const targetId = typeof item.payload.targetId === "string" ? item.payload.targetId : "";
    const targetLabel = typeof item.payload.targetLabel === "string" ? item.payload.targetLabel : "";
    if (item.eventKind === "market_access_requested") {
      return product === "client_host" ? "/client-market/?view=selling" : accessRequestHref(item.objectId);
    }
    const id = encodeURIComponent(targetId);
    if (product === "client_host") return `/client-market/?focus=${id}`;
    if (item.payload.targetKind === "share_daily_pool") return `/share-market/?view=pools&pool=${id}`;
    if (item.payload.targetKind === "share_daily_offer") {
      const amount = item.payload.whole === true ? "whole=1" : `dailyUsd=${Number(item.payload.dailyUsd)}`;
      return `/share-market/?offer=${id}&${amount}`;
    }
    return `/share-market/?focus=${encodeURIComponent(targetLabel)}`;
  }
  if (item.objectKind === "token_balance") {
    if (item.ended || item.payload.tokenActions === false) return "/account/wallet/";
    const available = typeof item.payload.availableUnits === "string" ? item.payload.availableUnits : "0";
    const perDay = typeof item.payload.perDayUnits === "string" ? item.payload.perDayUnits : "0";
    return walletTopupHref(suggestedTokenTopupUnits(available, perDay), "/token-market/?view=keys");
  }
  if (item.eventKind === "usage_high") {
    if (item.payload.tokenMarket === true) return "/token-market/?view=selling";
    if (item.payload.role === "buyer" && typeof item.payload.subscriptionId === "string") {
      return shareDailyHref("mine", item.payload.subscriptionId) + "&adjust=usage";
    }
    return shareMarketHref({ workspace: "selling", shareId: String(item.payload.shareId ?? "") });
  }
  if (item.eventKind === "login_password_changed") return DASHBOARD_ACCOUNT_SECURITY_PATH;
  if (item.eventKind === "login_new_device") return DASHBOARD_ACCOUNT_SECURITY_PATH + "#devices";
  if (item.eventKind === "secret_exposed") {
    if (item.payload.tokenMarket === true) return "/token-market/?view=keys";
    return item.payload.shareKey === true ? "/account/security/#api-token-title" : "/account/security/#secret-protection";
  }
  if (item.eventKind === "token_offer_changed" || item.eventKind === "token_source_expiring") return "/token-market/?view=selling";
  if (item.objectKind === "token_price" || item.objectKind === "token_key") {
    const price = item.objectKind === "token_price";
    if (price && item.payload.official) return "/token-market/";
    const sub = item.payload.subscriptionId;
    if (item.ended || item.payload.tokenActions === false) return typeof sub === "string" && sub ? shareDailyHref("mine", sub) : "/token-market/?view=keys";
    return typeof sub === "string" && sub
      ? `${shareDailyHref("mine", sub)}&adjust=overflow`
      : `/token-market/?view=keys&edit=${encodeURIComponent(item.objectId)}${price ? "&focus=price" : ""}`;
  }
  if (item.objectKind === "token_listing") return `/token-market/?view=selling&share=${encodeURIComponent(item.objectId)}`;
  if (item.objectKind === "token_source_request") {
    const share = typeof item.payload.shareId === "string" ? item.payload.shareId : "";
    return "/token-market/?view=selling" + (share ? `&share=${encodeURIComponent(share)}` : "");
  }
  if (item.eventKind === "market_alert_matched") {
    const market = typeof item.payload.market === "string" ? item.payload.market : "";
    const criteria = item.payload.criteria && typeof item.payload.criteria === "object" && !Array.isArray(item.payload.criteria)
      ? item.payload.criteria as Record<string, unknown>
      : {};
    return marketAlertHref(market, criteria);
  }
  if (item.objectKind === "share_subscription") {
    return `/share-market/?scope=mine&subscriptionId=${encodeURIComponent(item.objectId)}`;
  }
  if (item.objectKind === "client_termination" || item.eventKind.startsWith("client_termination_")) {
    return clientTerminationHref(typeof item.payload.terminationId === "string" ? item.payload.terminationId : item.objectId);
  }
  if (item.eventKind === "client_workspace_ready") return workspaceHref(item.objectId);
  if (item.objectKind === "client_lease" || item.eventKind === "client_workspace_access" || item.eventKind === "client_workspace_management") {
    return clientMarketTenantHref(item.objectId);
  }
  if (item.category === "system") return item.objectKind === "incident" && item.objectId ? "/metrics/?tab=alerts&incident=" + encodeURIComponent(item.objectId) : "/metrics/?tab=alerts";
  if (item.category === "client") return clientDrawerHref(item.objectId);
  if (item.eventKind === "voucher_order_updated" && typeof item.payload.orderId === "string") return item.payload.role === "handler" ? financeDeskHref("vouchers",item.payload.orderId) : voucherMarketHref({ view: item.payload.role === "seller" ? "selling" : "mine", order: item.payload.orderId });
  if (item.eventKind === "voucher_seller_changed") return voucherMarketHref({ view: "selling" });
  if (item.eventKind === "voucher_card_redeemed") return voucherMarketHref({ view: "mine" });
  return "/account/wallet/";
}

type NotificationGroup = { id: string; items: UserNotification[]; expanded: boolean };

/** The newest row of a run stays the same when older pages extend it. */
export function groupNotifications(items: UserNotification[], expanded: ReadonlySet<string>) {
  const groups: NotificationGroup[] = [];
  for (const item of items) {
    const last = groups.at(-1);
    if (item.ended && last?.items[0].ended) {
      last.items.push(item);
      last.expanded = expanded.has(last.id);
    } else {
      groups.push({ id: item.id, items: [item], expanded: false });
    }
  }
  return groups;
}

export function pastNotificationSummary(titles: string[], locale: string) {
  const counts = new Map<string, number>();
  for (const title of titles) counts.set(title, (counts.get(title) ?? 0) + 1);
  return Array.from(counts, ([title, count]) => `${title} ×${count}`).join(locale === "zh-CN" ? "、" : ", ");
}
