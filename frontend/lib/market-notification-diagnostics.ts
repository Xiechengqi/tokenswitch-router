export type MarketDelivery = {
  id: string; eventId: string; recipientId: string; channel: string; purpose: string;
  submissionStatus: string; providerStatus: string | null; providerMessageId: string | null;
  attempts: number; createdAt: string; firstAttemptAt: string | null; acceptedAt: string | null;
  providerStatusAt: string | null; providerCheckedAt: string | null; suppressionReason: string | null;
  submissionError: string | null; providerError: string | null; objectId: string; eventKind: string; targetMasked: string;
};
type EmailHealth = {
  failingSince: string | null;
  consecutiveFailures: number;
  lastAcceptedAt: string | null;
  reason: "credentials" | "domain" | "quota" | "unreachable" | null;
};
export type MarketNotificationDiagnostics = {
  items: MarketDelivery[]; nextCursor: string | null; webhookConfigured: boolean;
  limits: { pauseCooldownSecs: number; pauseDailyLimit: number; userHourlyLimit: number; emailDailyLimit: number; maxAgeSecs: number };
  overview: {
    emailHealth: EmailHealth;
    events: Record<string, number>; submissions: Record<string, number>; provider: Record<string, number>; suppressions: Record<string, number>;
    pause: { eventCreatedAt: string | null; acceptedAt: string | null; pending: number };
    tracking: { lastPollAt: string | null; lastWebhookAt: string | null; pollErrorCode: string | null; pollBackoffUntil: string | null };
  };
};

/** Submission success is never labelled as delivery success. */
export function deliveryState(item: Pick<MarketDelivery, "channel" | "submissionStatus" | "providerStatus">): string {
  if (item.channel === "email" && item.submissionStatus === "sent") return item.providerStatus || "untracked";
  return item.submissionStatus === "sent" ? "accepted" : item.submissionStatus;
}
export function providerFailureCount(counts: Record<string, number>): number {
  return (counts.failed || 0) + (counts.bounced || 0) + (counts.complained || 0) + (counts.suppressed || 0);
}
export function deliveryFailureCount({ submissions, provider }: Pick<MarketNotificationDiagnostics["overview"], "submissions" | "provider">): number {
  return (submissions.failed || 0) + providerFailureCount(provider);
}

const emailWarnings = {
  en: {
    credentials: "The sending key is invalid or lacks permission. Replace the Resend API key.",
    domain: "The sender address is invalid or the domain is unverified. Check the address and verify the domain in Resend.",
    quota: "The email quota is exhausted. Upgrade the Resend plan or wait for the quota to reset.",
    unreachable: "The email service is unavailable. Check the server network and the Resend status page.",
  },
  "zh-CN": {
    credentials: "发信密钥无效或权限不足。请更换 Resend 密钥。",
    domain: "发件地址无效或域名未验证。请核对发件地址，在 Resend 验证发件域名。",
    quota: "发信额度已用完。请升级 Resend 套餐或等待额度重置。",
    unreachable: "邮件服务暂时不可用。请检查服务器网络和 Resend 状态页。",
  },
} as const;

export function emailHealthWarning(health: EmailHealth | undefined, locale: keyof typeof emailWarnings): string | null {
  if (!health?.failingSince || !health.reason || health.consecutiveFailures < 1) return null;
  const advice = emailWarnings[locale][health.reason];
  return locale === "zh-CN"
    ? `平台邮件发送失败。${advice}修好后，在通知设置里发一封测试邮件确认。`
    : `Platform email failed. ${advice} After fixing it, send a test email from Notification settings.`;
}

export const deliveryLabels = {
  en: { accepted: "Gateway accepted", delayed: "Delivery delayed", delivered: "Delivered to mail server", failed: "Failed", bounced: "Bounced", complained: "Spam complaint", suppressed: "Suppressed", queued: "Queued", claimed: "In flight", uncertain: "Acceptance uncertain", blocked_config: "Not configured", untracked: "Delivery not tracked" },
  "zh-CN": { accepted: "网关已接收", delayed: "投递延迟", delivered: "已交付收件服务器", failed: "失败", bounced: "退信", complained: "垃圾邮件投诉", suppressed: "已抑制", queued: "排队中", claimed: "提交中", uncertain: "接受结果不明", blocked_config: "未配置渠道", untracked: "未追踪投递" },
} as const;
