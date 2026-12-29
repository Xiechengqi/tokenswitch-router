import { ApiError } from "@/lib/api";
import type { MessageKey, MessageValues } from "@/lib/i18n";

// The password dialogs load on every page, so this stays apart from the much
// larger money-errors.

export function retrySeconds(cause: unknown) {
  const seconds = (cause as { details?: { retryAfterSeconds?: unknown } } | null)?.details?.retryAfterSeconds
    ?? (cause instanceof ApiError ? cause.retryAfterSeconds : undefined);
  return typeof seconds === "number" && Number.isFinite(seconds) && seconds > 0 ? Math.ceil(seconds) : 0;
}

/** Text for PASSWORD_RATE_LIMITED, with the wait when the server gives it. */
export function passwordLimitText(cause: unknown, t: (key: MessageKey, values?: MessageValues) => string) {
  const minutes = Math.ceil(retrySeconds(cause) / 60);
  if (!minutes) return t("moneyError.passwordLater");
  return t(minutes === 1 ? "moneyError.passwordMinute" : "moneyError.password", { minutes });
}
