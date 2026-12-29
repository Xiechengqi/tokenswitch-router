import type { MessageKey } from "./i18n";
import type { UserNotificationHistoryItem } from "./types";

export const historyStatusKeys = {
  sent: "account.notifications.historySent",
  pending: "account.notifications.historyPending",
  failed: "account.notifications.historyFailed",
  unconfirmed: "account.notifications.historyUnconfirmed",
  suppressed: "account.notifications.historySuppressed",
} as const satisfies Record<UserNotificationHistoryItem["status"], MessageKey>;

export function historyReasonKey({ status, failureCode }: Pick<UserNotificationHistoryItem, "status" | "failureCode">): MessageKey | null {
  switch (failureCode) {
    case "email_bounced": return "account.notifications.historyReason.emailBounced";
    case "email_rejected": return "account.notifications.historyReason.emailRejected";
    case "send_failed": return "account.notifications.historyReason.sendFailed";
    case "unconfirmed": return "account.notifications.historyReason.unconfirmed";
    case "outdated": return "account.notifications.historyReason.outdated";
    case "merged": return "account.notifications.historyReason.merged";
    case "recipient_changed": return "account.notifications.historyReason.recipientChanged";
    case "channel_unavailable":
    case "email_sender_missing":
    case "email_provider_unavailable":
    case "telegram_bot_unavailable":
    case "bark_provider_disabled":
    case "bark_provider_unavailable":
      return "account.notifications.historyReason.channelUnavailable";
    case "rate_limit": return "account.notifications.historyReason.rateLimit";
    case "provider_backoff": return "account.notifications.historyReason.backoff";
    case "config": return "account.notifications.historyReason.config";
    case "endpoint_unreachable": return "account.notifications.historyReason.unreachable";
    case "channel_changed": return "account.notifications.historyReason.channelChanged";
    case "invalid_share_client_credential": return "account.notifications.historyReason.invalidCredential";
  }
  if (status === "suppressed") return "account.notifications.historyReason.notSent";
  if (status === "unconfirmed" && !failureCode) return "account.notifications.historyReason.unconfirmed";
  return failureCode || status === "failed" ? "account.notifications.historyReason.failed" : null;
}
