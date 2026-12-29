import { CORE_SHARE_APPS, type CoreShareApp } from "@/lib/share-app";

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
