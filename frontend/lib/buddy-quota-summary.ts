import type { ShareUpstreamProvider } from "@/lib/types";
import { messages, type AppLocale } from "@/lib/i18n";
type Quota = NonNullable<ShareUpstreamProvider["quota"]>;
type QuotaTier = NonNullable<Quota["tiers"]>[number];

type Translate = (key: string, options?: Record<string, unknown>) => string;

const ALIASES = new Map([
  ["CodeBuddy个人版拉新权益包", "buddyRegistrationCredits"],
  ["CodeBuddy个人版国内运营裂变包", "buddyCheckinCredits"],
  ["CodeBuddy个人体验版", "buddyBaseCredits"],
]);

// Share descriptors omit internal package names; the reviewed source survives projection.
const isBuddyPackage = (tier: QuotaTier): boolean => /^codebuddy_package_[1-9]\d*$/.test(tier.name ?? "")
  || (!tier.name && tier.source === "codebuddy_billing_resource_v2");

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
  tier: QuotaTier, expiry: number | null, reset: number | null, at: number | null, now: number, t: Translate,
) {
  const hint = tier.buddyCreditBoundary;
  if (!hint || at === null) {
    return [
      expiry !== null ? t("subscription.buddyExpiryDetail", { time: new Date(expiry).toLocaleString() }) : t("subscription.buddyExpiryUnknown"),
      reset !== null ? t("subscription.buddyResetDetail", { time: new Date(reset).toLocaleString() }) : null,
    ];
  }
  const resetKey = hint.kind === "reset"
    ? (at <= now ? "subscription.buddyPastReset" : "subscription.buddyNextReset")
    : (at <= now ? "subscription.buddyPastEstimate" : "subscription.buddyEstimatedDetail");
  return [
    reset !== null && (hint.kind === "cycle_end" || reset !== at)
      ? t("subscription.buddyCycleDetail", { time: beijing.format(reset) }) : null,
    hint.kind === "cycle_end" ? null : t(resetKey, { time: beijing.format(at) }),
    expiry === null ? t("subscription.buddyGrantUnknown") : t("subscription.buddyGrantDetail", { time: beijing.format(expiry) }),
    t("subscription.buddyBeijing"),
  ];
}

function eventLabel(event: CreditEvent, relative: string, partial: boolean, t: Translate) {
  if (event.kind === "expiry") {
    return t(partial ? "subscription.buddyNextKnownExpiry" : "subscription.buddyNextExpiry", { time: relative });
  }
  const key = event.kind === "reset" ? "subscription.buddyNextReset"
    : event.kind === "cycle_end" ? "subscription.buddyCycleEnd" : "subscription.buddyEstimatedReset";
  const label = t(key, { time: relative });
  return partial ? t("subscription.buddyPartialTime", { time: label }) : label;
}

/** Only a Server-confirmed boundary can compete with an actual grant expiry. */
export function buildBuddyQuotaSummary(
  tiers: QuotaTier[],
  t: Translate,
  now: number,
  partial = false,
): { text: string; details: string; countdown: string | null } {
  const groups: { label: string; used: number | null; limit: number | null; unit: string; fallback: string }[] = [];
  const details = [t("subscription.buddyAmountHelp")];
  let first: CreditEvent | undefined;
  let cyclePending = false;
  let unknownExpiry = partial;
  let pending = false;
  let hasBalance = false;
  let checkinGroup: typeof groups[number] | undefined;

  for (const tier of tiers) {
    const original = tier.label?.trim() || tier.name || "";
    // Exact reviewed CN names only. Unknown products/plans retain vendor labels.
    const alias = isBuddyPackage(tier) ? ALIASES.get(original.replace(/\s+/g, "")) : undefined;
    const label = alias ? t(`subscription.${alias}`) : original;
    const valid = amount(tier);
    const unit = tier.unit?.trim() || "";
    const expiry = time(tier.expiresAt);
    const reset = time(tier.resetsAt);
    const expired = expiry !== null && expiry <= now;
    const amountText = valid ? `${number(tier.used!)}/${number(tier.limit!)}${unit ? ` ${unit}` : ""}` : t("subscription.numericQuotaNotExposed");
    const boundary = tier.buddyCreditBoundary;
    const at = time(boundary?.at);
    const stale = !expired && !!boundary && (at === null || at <= now);
    const observed = (value: string) => stale ? t("subscription.buddyLastObserved", { amount: value }) : value;
    details.push([
      observed(`${original} ${amountText}`),
      valid ? t("subscription.buddyRemaining", { amount: number(tier.limit! - tier.used!), unit }) : null,
      ...boundaryDetails(tier, expiry, reset, at, now, t),
      stale ? t("subscription.buddyCyclePending") : null,
    ].filter(Boolean).join(" · "));

    if (expired) {
      pending = true;
      continue;
    }
    if (stale) {
      cyclePending = true;
    } else if (!valid) {
      unknownExpiry = true;
    } else if (tier.limit > tier.used) {
      hasBalance = true;
      const candidate: CreditEvent | null = boundary && at !== null && (expiry === null || at < expiry)
        ? { at, kind: boundary.kind } : expiry !== null ? { at: expiry, kind: "expiry" } : null;
      if (!candidate) unknownExpiry = true;
      else if (!first || candidate.at < first.at ||
        (candidate.at === first.at && priorities[candidate.kind] < priorities[first.kind])) first = candidate;
    }

    const canMerge = alias === "buddyCheckinCredits" && valid && unit.toLowerCase() === "credits";
    if (canMerge && checkinGroup
      && Number.isFinite(checkinGroup.used! + tier.used!)
      && Number.isFinite(checkinGroup.limit! + tier.limit!)) {
      checkinGroup.used! += tier.used!;
      checkinGroup.limit! += tier.limit!;
    } else {
      const group = {
        label: observed(label), used: valid ? tier.used! : null, limit: valid ? tier.limit! : null,
        unit: canMerge ? "credits" : unit,
        fallback: typeof tier.utilization === "number" && Number.isFinite(tier.utilization) && tier.utilization >= 0 && tier.utilization <= 100
          ? `${tier.utilization > 0 && tier.utilization < 0.1 ? "<0.1" : number(tier.utilization)}%`
          : t("subscription.numericQuotaNotExposed"),
      };
      groups.push(group);
      if (canMerge) checkinGroup = group;
    }
  }

  const parts = groups.map((group) => `${group.label} ${group.used !== null && group.limit !== null
    ? `${number(group.used)}/${number(group.limit)}${group.unit ? ` ${group.unit}` : ""}` : group.fallback}`);
  const relative = first ? countdown(first.at, now) : null;
  if (first && relative) {
    parts.push(eventLabel(first, relative, unknownExpiry, t));
  } else if (hasBalance || unknownExpiry) {
    parts.push(t("subscription.buddyExpiryUnknown"));
  }
  if (pending) parts.push(t("subscription.buddyExpiryPending"));
  if (cyclePending) parts.push(t("subscription.buddyCyclePending"));
  return { text: parts.join(" · "), details: details.join("\n"), countdown: relative };
}

function buddyTranslator(locale: AppLocale): Translate {
  return (key, options) => {
    const template = messages[locale][(key === "subscription.numericQuotaNotExposed" ? "quota.buddy.numericNotExposed" : key.replace("subscription.", "quota.buddy.")) as keyof typeof messages[typeof locale]];
    return String(template).replace(/\{\{(\w+)\}\}/g, (_, name: string) => String(options?.[name] ?? ""));
  };
}

export function buddyQuotaPresentation(tiers: QuotaTier[], locale: AppLocale, now = Date.now(), partial = false) {
  return buildBuddyQuotaSummary(tiers, buddyTranslator(locale), now, partial);
}

/** Share and market projections can omit package names. Sum one WorkBuddy account by unit. */
export function workBuddyQuotaPresentation(quota: Quota, locale: AppLocale, now = Date.now()) {
  const t = buddyTranslator(locale);
  let partial = Boolean(quota.unobservedTiers?.length);
  let spent = false;
  let expired = false;
  let unknownExpiry = false;
  let earliest = Infinity;
  let used = 0;
  let limit = 0;
  let remaining = 0;
  for (const tier of quota.tiers ?? []) {
    if (tier.scope && tier.scope !== "account") continue;
    if (!/^credits?$/i.test(tier.unit?.trim() ?? "") || !amount(tier)) {
      partial = true;
      continue;
    }
    if (tier.used === tier.limit) {
      spent = true;
      continue;
    }
    const at = time(tier.expiresAt);
    if (at !== null && at <= now) {
      expired = true;
      continue;
    }
    if (at === null) unknownExpiry = true;
    else earliest = Math.min(earliest, at);
    used += tier.used;
    limit += tier.limit;
    remaining += tier.limit - tier.used;
  }

  if (limit === 0 || !Number.isFinite(limit)) {
    let text = t("subscription.workBuddyCreditsUnavailable");
    if (limit === 0 && !partial) {
      if (expired) text = t("subscription.buddyExpiryPending");
      else if (spent) text = t("subscription.workBuddyNoCredits");
    }
    return { text, details: text, countdown: null };
  }

  const formatted = { used: number(used), limit: number(limit) };
  const remainingText = number(remaining);
  const balance = t("subscription.buddyRemaining", {
    amount: remainingText === "0" ? "<0.01" : remainingText, unit: "credits",
  });
  const usage = formatted.used === formatted.limit ? balance
    : t(partial ? "subscription.workBuddyPartialUsage" : "subscription.workBuddyCreditUsage", formatted);
  const expiry = partial || unknownExpiry ? "subscription.buddyNextKnownExpiry" : "subscription.buddyNextExpiry";
  const relative = Number.isFinite(earliest) ? countdown(earliest, now) : null;
  const absolute = Number.isFinite(earliest) ? new Date(earliest).toLocaleString() : null;
  const deadline = (value: string | null) => value
    ? t(expiry, { time: value }) : t("subscription.buddyExpiryUnknown");
  return {
    text: [usage, deadline(relative)].join(" · "),
    details: [usage, usage !== balance && balance, deadline(absolute)].filter(Boolean).join("\n"),
    countdown: relative,
  };
}
