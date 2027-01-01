export type SubscriptionWindow = {
  days: number;
  usedMicros: number;
  budgetMicros?: number;
  /** Something was used that has no price: `usedMicros` is a minimum. */
  partial?: boolean;
  /** Unix seconds. Set when the records do not reach back far enough. */
  since?: number;
};

export type SubscriptionUsage = {
  apps: string[];
  providerType: string;
  planLabel?: string;
  cycleDays?: number;
  cycleMicros?: number;
  windows: SubscriptionWindow[];
  unpricedModels?: string[];
  asOf: number;
};

export type SubscriptionTier = {
  providerType: string;
  planKey: string;
  planLabel: string;
  recognized: boolean;
  shares: number;
  budget?: { planLabel: string; cycleDays: number; usdMicros: number; updatedMs: number };
  measuredDailyMicros: number[];
};

export type SubscriptionBudgets = { canEdit: boolean; tiers: SubscriptionTier[] };

export type SubscriptionBudgetEdit = {
  providerType: string;
  planKey: string;
  planLabel: string;
  cycleDays: number;
  /** Absent removes the value. */
  usdMicros?: number;
  version?: number;
};

const MICROS = 1_000_000;
const MAX_USD_MICROS = 1_000_000 * MICROS;

/** Dollars that fit a narrow card: cents only while they matter. */
export function compactUsd(micros: number, locale?: string) {
  const usd = micros / MICROS;
  if (micros > 0 && usd < 0.01) return "<$0.01";
  const format = (value: number, digits: number) =>
    new Intl.NumberFormat(locale, { minimumFractionDigits: 0, maximumFractionDigits: digits }).format(value);
  if (usd >= 9_999.5) return `$${format(usd / 1000, 1)}K`;
  return usd >= 100 ? `$${format(usd, 0)}` : `$${new Intl.NumberFormat(locale, { minimumFractionDigits: usd === 0 ? 0 : 2, maximumFractionDigits: 2 }).format(usd)}`;
}

export function exactUsd(micros: number, locale?: string) {
  const usd = micros / MICROS;
  return `$${new Intl.NumberFormat(locale, { minimumFractionDigits: Number.isInteger(usd) ? 0 : 2, maximumFractionDigits: 2 }).format(usd)}`;
}

/** Never rounds up to 100% and never shows used quota as 0%. */
export function percentText(used: number, total: number) {
  if (used <= 0 || total <= 0) return "0%";
  const percent = (used / total) * 100;
  if (percent < 1) return "<1%";
  return `${percent < 100 ? Math.min(99, Math.round(percent)) : Math.round(percent)}%`;
}

/**
 * Shares of the track, in percent. Past the total, the whole track is what was
 * used and `limit` marks where 100% lies, so the overrun keeps its true size.
 */
export function meterShape(used: number, total: number) {
  if (used <= total) return { within: total > 0 ? (Math.max(0, used) / total) * 100 : 0, over: 0 };
  const limit = (total / used) * 100;
  return { within: limit, over: 100 - limit };
}

/** Nothing to compare with and nothing used: not worth the space. */
export function visibleUsage(usage?: SubscriptionUsage[]) {
  return (usage ?? []).filter((item) =>
    item.windows.some((window) => window.budgetMicros != null || window.usedMicros > 0 || window.partial));
}

/** Prefer the highest share of a known total. Without totals, compare amounts. */
export function subscriptionUsageSummary(usage?: SubscriptionUsage[], locale?: string) {
  const windows = visibleUsage(usage).map(({ windows }) => windows.find(w => w.days === 7) ?? windows[0]);
  if (!windows.length) return;
  const budgeted = windows.filter(w => w.budgetMicros);
  const score = (w: SubscriptionWindow) => w.budgetMicros ? w.usedMicros / w.budgetMicros : w.usedMicros;
  const { days, usedMicros, budgetMicros, partial } = (budgeted.length ? budgeted : windows)
    .reduce((a, b) => score(a) >= score(b) ? a : b);
  const value = budgetMicros ? percentText(usedMicros, budgetMicros) : compactUsd(usedMicros, locale);
  return { days, value: (partial ? "≥" : "") + value, over: !!budgetMicros && usedMicros > budgetMicros };
}

/** Whole micros, `undefined` for an empty field, `null` when it is no amount. */
export function parseBudgetUsd(text: string): number | null | undefined {
  const value = text.trim().replace(/^\$/, "").replaceAll(",", "");
  if (!value) return undefined;
  if (!/^\d{1,7}(\.\d{1,2})?$/.test(value)) return null;
  const micros = Math.round(Number(value) * MICROS);
  return micros > 0 && micros <= MAX_USD_MICROS ? micros : null;
}

export function budgetInput(micros?: number) {
  return micros == null ? "" : String(micros / MICROS);
}

export function budgetOver(micros: number, cycleDays: number, days: number) {
  return Math.round((micros * days) / cycleDays);
}

export function median(sorted: number[]) {
  if (!sorted.length) return undefined;
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : Math.round((sorted[middle - 1] + sorted[middle]) / 2);
}

const PROVIDERS: Record<string, string> = {
  codex_oauth: "OpenAI",
  claude_oauth: "Claude",
  grok_oauth: "Grok",
  gemini_cli: "Gemini",
  github_copilot: "GitHub Copilot",
  codebuddy_oauth: "CodeBuddy",
  workbuddy_oauth: "WorkBuddy",
};

export function subscriptionProviderName(type: string) {
  return PROVIDERS[type] ?? type.replace(/_oauth$/, "").split("_").filter(Boolean)
    .map((word) => word[0].toUpperCase() + word.slice(1)).join(" ");
}
