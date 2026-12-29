export const FINANCE_VIEWS = ["overview", "receipts", "cases", "accounts", "disputes", "vouchers", "voucher-sellers", "client-terminations"] as const;
export type FinanceView = typeof FINANCE_VIEWS[number];
/** Views only the Router owner (canManageFinance) may open. */
export const OWNER_FINANCE_VIEWS: readonly FinanceView[] = ["voucher-sellers", "client-terminations"];

export function financeDeskHref(view: FinanceView, orderId?: string) {
  const query = new URLSearchParams({ section: "finance", view });
  if (view === "vouchers" && orderId) query.set("voucherOrder", orderId);
  if (view === "cases" && orderId) query.set("topup", orderId);
  return `/operations/?${query}`;
}

export function financeDeskLocation(params: URLSearchParams): {
  view: FinanceView; orderId: string | null; caseCode?: string; criticalOnly?: boolean;
} {
  const voucher = params.get("voucherOrder");
  if (voucher && /^[a-f0-9]{48}$/.test(voucher)) return { view: "vouchers", orderId: voucher };
  const requested = params.get("view");
  const view = FINANCE_VIEWS.find(item => item === requested) ?? "overview";
  const topup = params.get("topup");
  if (view === "cases" && !topup) {
    const code = params.get("code");
    return { view, orderId: null,
      ...(code && /^[a-z0-9_]{1,128}$/.test(code) ? { caseCode: code } : {}),
      ...(params.get("severity") === "critical" ? { criticalOnly: true } : {}),
    };
  }
  return { view, orderId: view === "cases" && topup && /^[a-zA-Z0-9_-]{1,128}$/.test(topup) ? topup : null };
}

export function perpayOrderHref(orderId: string) {
  return "/settings/?section=payment_channels&perpayOrder=" + encodeURIComponent(orderId) + "#perpay";
}
