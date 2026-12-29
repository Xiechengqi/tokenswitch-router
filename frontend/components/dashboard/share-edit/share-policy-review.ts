import { CORE_SHARE_APPS, type CoreShareApp } from "@/lib/share-app";
import type { AppLocale } from "@/lib/i18n";
import { formatTokenAmount, formatTokenMillions } from "@/lib/token-units";
import type { ShareSettingsPatch, ShareView } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { isPermanentExpiryDate, isUnlimitedExpiry, isUnlimitedTokenLimit, type TFn } from "../share-dashboard-utils";

export type PolicyNotice = { title: string; lines: string[]; details: string[] };
export type PolicyReview = (closing: CoreShareApp[]) => Promise<PolicyNotice | undefined>;
type EnabledApps = Record<CoreShareApp, boolean>;

export function policyReviewPlan(
  editors: Iterable<{ dirty: boolean; review?: PolicyReview }>,
  before: EnabledApps,
  after: EnabledApps,
) {
  const closing = CORE_SHARE_APPS.filter((app) => before[app] && !after[app]);
  const reviewers = Array.from(editors).flatMap(({ dirty, review }) =>
    review && (dirty || closing.length) ? [review] : [],
  );
  return { closing, reviewers };
}

// Two model names of up to 256 bytes must fit in one line.
const MAX_LINE = 1000;

function plainLine(value: unknown): value is string {
  return typeof value === "string" && value.length <= MAX_LINE && !!value.trim() && !/[\r\n\u2028\u2029]/.test(value);
}

export function readPolicyNotice(value: unknown): PolicyNotice | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return;
  const { title, lines, details } = value as Partial<PolicyNotice>;
  if (!plainLine(title) || !Array.isArray(lines) || !lines.length || !Array.isArray(details) ||
    lines.length + details.length > 20 || ![...lines, ...details].every(plainLine)) return;
  return { title, lines, details };
}

export function mergePolicyNotices(replies: (PolicyNotice | undefined)[]): PolicyNotice | undefined {
  const notices = replies.filter((reply) => reply !== undefined);
  if (!notices.length) return;
  return {
    title: notices[0].title,
    lines: notices.flatMap((notice) => notice.lines),
    details: [...new Set(notices.flatMap((notice) => notice.details))],
  };
}

export function shareLimitNotice(
  share: Pick<ShareView, "shareId" | "shareStatus" | "affectedBuyers" | "tokensUsed" | "tokenLimit" | "expiresAt">,
  patch: ShareSettingsPatch,
  locale: AppLocale,
  t: TFn,
): PolicyNotice | undefined {
  const count = share.affectedBuyers;
  if (!share.shareId || share.shareStatus !== "active" || !count) return;
  const { tokenLimit, expiresAt } = patch;
  const lines: string[] = [];
  if (tokenLimit != null && tokenLimit > 0 && (isUnlimitedTokenLimit(share.tokenLimit) || tokenLimit < share.tokenLimit)) {
    const values = { limit: formatTokenMillions(tokenLimit, locale), used: formatTokenAmount(share.tokensUsed, locale) };
    lines.push(tokenLimit <= share.tokensUsed
      ? t("dashboard.shareEdit.stopNow", values)
      : t("dashboard.shareEdit.remaining", { ...values, left: formatTokenAmount(tokenLimit - share.tokensUsed, locale) }));
  }
  if (expiresAt && !isPermanentExpiryDate(expiresAt) && !isUnlimitedExpiry(expiresAt) &&
      Date.parse(expiresAt) < Date.parse(share.expiresAt)) {
    lines.push(t("dashboard.shareEdit.expiry", { date: formatDateTime(expiresAt, locale) }));
  }
  if (!lines.length) return;
  return {
    title: t(count === 1 ? "dashboard.shareEdit.buyer" : "dashboard.shareEdit.buyers", { count }),
    lines, details: [t("dashboard.shareEdit.resume")],
  };
}

export async function saveAfterPolicyReview(
  review: Promise<PolicyNotice | undefined> | undefined,
  limits: PolicyNotice | undefined,
  confirm: (notice: PolicyNotice) => Promise<boolean>,
  stillCurrent: () => boolean,
  save: () => Promise<void>,
) {
  const notice = mergePolicyNotices([await review, limits]);
  if (!stillCurrent()) return;
  // The Router has the current count even when the Client's snapshot is older.
  if (notice && limits) notice.title = limits.title;
  if (notice && (!await confirm(notice) || !stillCurrent())) return;
  await save();
}
