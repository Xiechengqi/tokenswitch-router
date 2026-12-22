import type { ShareUpstreamProvider } from "@/lib/types";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n";
type Quota = NonNullable<ShareUpstreamProvider["quota"]>;
type QuotaTier = NonNullable<Quota["tiers"]>[number];

type Translate = (key: Extract<MessageKey, `quota.buddy.${string}`>, options?: Record<string, unknown>) => string;

const numberFormat = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2, useGrouping: false });
function number(value: number): string {
  return numberFormat.format(value);
}

function amount(tier: QuotaTier): tier is QuotaTier & { used: number; limit: number } {
  return typeof tier.used === "number" && Number.isFinite(tier.used) && tier.used >= 0
    && typeof tier.limit === "number" && Number.isFinite(tier.limit) && tier.limit >= tier.used;
}

function time(value: string | null | undefined): number | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function countdown(at: number, now: number): string {
  const minutes = Math.max(1, Math.floor((at - now) / 60_000));
  const hours = Math.floor(minutes / 60);
  if (hours >= 24) return `${Math.floor(hours / 24)}d${hours % 24}h`;
  return hours > 0 ? `${hours}h${minutes % 60}m` : `${minutes}m`;
}

type EventKind = "expiry" | NonNullable<QuotaTier["buddyCreditBoundary"]>["kind"];
type CreditEvent = { kind: EventKind; at: number };
const priorities = { expiry: 0, reset: 1, cycle_end: 1, estimated_reset: 2 };
const beijing = new Intl.DateTimeFormat("sv-SE", {
  timeZone: "Asia/Shanghai", year: "numeric", month: "2-digit", day: "2-digit",
  hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
});

function boundaryDetails(
  hint: NonNullable<QuotaTier["buddyCreditBoundary"]>, expiry: number | null, reset: number | null,
  at: number, now: number, t: Translate,
) {
  const resetKey = hint.kind === "reset"
    ? (at <= now ? "quota.buddy.buddyPastReset" : "quota.buddy.buddyNextReset")
    : (at <= now ? "quota.buddy.buddyPastEstimate" : "quota.buddy.buddyEstimatedDetail");
  return [
    reset !== null && (hint.kind === "cycle_end" || reset !== at)
      ? t("quota.buddy.buddyCycleDetail", { time: beijing.format(reset) }) : null,
    hint.kind === "cycle_end" ? null : t(resetKey, { time: beijing.format(at) }),
    expiry === null ? t("quota.buddy.buddyGrantUnknown") : t("quota.buddy.buddyGrantDetail", { time: beijing.format(expiry) }),
    t("quota.buddy.buddyBeijing"),
  ];
}

function eventLabel(event: CreditEvent, time: string, partial: boolean, t: Translate) {
  if (event.kind === "expiry") {
    return t(partial ? "quota.buddy.buddyNextKnownExpiry" : "quota.buddy.buddyNextExpiry", { time });
  }
  const key = event.kind === "reset" ? "quota.buddy.buddyNextReset"
    : event.kind === "cycle_end" ? "quota.buddy.buddyCycleEnd" : "quota.buddy.buddyEstimatedReset";
  const label = t(key, { time });
  return partial ? t("quota.buddy.buddyPartialTime", { time: label }) : label;
}

function buddyTranslator(locale: AppLocale): Translate {
  return (key, options) => {
    const template = messages[locale][key];
    return template.replace(/\{\{(\w+)\}\}/g, (_, name: string) => String(options?.[name] ?? ""));
  };
}

export function buddyAccountQuota(quota: Quota, locale: AppLocale, now = Date.now()) {
  return buddyQuotaPresentation(quota.tiers ?? [], locale, now, Boolean(quota.unobservedTiers?.length));
}

/** Sum one account snapshot, even when a Share projection omits package names.
 * Only a Server-confirmed CodeBuddy boundary can supersede a grant expiry. */
export function buddyQuotaPresentation(tiers: QuotaTier[], locale: AppLocale, now = Date.now(), partial = false) {
  const t = buddyTranslator(locale);
  const cycles: string[] = [];
  let first: CreditEvent | undefined;
  let cyclePending = false;
  let spent = false;
  let expired = false;
  let unknownExpiry = false;
  let used = 0;
  let limit = 0;
  let remaining = 0;
  for (const tier of tiers) {
    if (tier.scope && tier.scope !== "account") continue;
    if (!/^credits?$/i.test(tier.unit?.trim() ?? "") || !amount(tier)) {
      partial = true;
      continue;
    }
    if (tier.used === tier.limit) {
      spent = true;
      continue;
    }
    const expiry = time(tier.expiresAt);
    if (expiry !== null && expiry <= now) {
      expired = true;
      continue;
    }
    const hint = tier.buddyCreditBoundary;
    const at = time(hint?.at);
    if (hint) {
      if (at !== null) {
        const label = tier.label?.trim() || tier.name || "";
        cycles.push([
          at <= now ? t("quota.buddy.buddyLastObserved", { amount: label }) : label,
          ...boundaryDetails(hint, expiry, time(tier.resetsAt), at, now, t),
        ].filter(Boolean).join(" · "));
      }
      // Never roll an old balance into the next billing period.
      if (at === null || at <= now) {
        cyclePending = true;
        continue;
      }
    }
    const candidate: CreditEvent | null = hint && at !== null && (expiry === null || at < expiry)
      ? { at, kind: hint.kind } : expiry !== null ? { at: expiry, kind: "expiry" } : null;
    if (!candidate) unknownExpiry = true;
    else if (!first || candidate.at < first.at ||
      (candidate.at === first.at && priorities[candidate.kind] < priorities[first.kind])) first = candidate;
    used += tier.used;
    limit += tier.limit;
    remaining += tier.limit - tier.used;
  }

  const pending = cyclePending ? t("quota.buddy.buddyCyclePending") : "";
  if (limit === 0 || !Number.isFinite(limit)) {
    let text = t("quota.buddy.workBuddyCreditsUnavailable");
    if (limit === 0 && !partial) {
      if (pending) text = pending;
      else if (expired) text = t("quota.buddy.buddyExpiryPending");
      else if (spent) text = t("quota.buddy.workBuddyNoCredits");
    }
    return { text, details: [text, ...cycles].join("\n"), countdown: null };
  }

  const formatted = { used: number(used), limit: number(limit) };
  const remainingText = number(remaining);
  const balance = t("quota.buddy.buddyRemaining", {
    amount: remainingText === "0" ? "<0.01" : remainingText, unit: "credits",
  });
  const incomplete = partial || cyclePending;
  const usage = formatted.used === formatted.limit ? balance
    : t(incomplete ? "quota.buddy.workBuddyPartialUsage" : "quota.buddy.workBuddyCreditUsage", formatted);
  const relative = first ? countdown(first.at, now) : null;
  const deadline = first && relative ? eventLabel(first, relative, incomplete || unknownExpiry, t)
    : t("quota.buddy.buddyExpiryUnknown");
  const absolute = first?.kind === "expiry"
    ? eventLabel(first, new Date(first.at).toLocaleString(), incomplete || unknownExpiry, t)
    : first ? null : deadline;
  return {
    text: [usage, deadline, pending].filter(Boolean).join(" · "),
    details: [usage, usage !== balance && balance, absolute, ...cycles, pending].filter(Boolean).join("\n"),
    countdown: relative,
  };
}
