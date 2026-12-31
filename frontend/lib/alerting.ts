import { messages } from "./i18n";

const ALERT_CHANNEL_LABELS: Record<string, string> = {
  telegram: "Telegram",
  bark: "Bark",
};

export function alertChannelLabel(channel: string) {
  return ALERT_CHANNEL_LABELS[channel] || channel;
}

export function retiredAlertLabel(kind: unknown, reason: unknown) {
  if (kind === "llm_target_failing" && reason === "no_requests") return "metrics.llm.closed";
  if (kind === "llm_replies_held" && reason === "no_long_replies") return "metrics.llm.closed";
  if ((kind === "router_peer_down" || kind === "client_entry_failing") && reason === "watch_removed") return "metrics.peer.removed";
  return reason === "rule_replaced" ? "metrics.llm.ruleReplaced" : null;
}

export type OwnerAlertEmail = {
  enabled: boolean;
  configured: boolean;
  down: boolean;
  count: number;
  first: string | null;
  issues: readonly string[];
};

/** Whether at least one administrator can receive the fallback email. */
export function ownerAlertEmailWorks(mail?: OwnerAlertEmail | null) {
  return !!mail && mail.enabled && mail.configured && !mail.down && mail.count > mail.issues.length;
}

function maskedAddress(address: string) {
  const parts = address.split("@");
  return parts.length === 2 && parts[0] && parts[1] ? `${parts[0][0]}***@${parts[1]}` : "***";
}

export function ownerAlertEmailHint(mail: OwnerAlertEmail, locale: "en" | "zh-CN", pushReady: boolean) {
  const zh = locale === "zh-CN";
  if (!mail.enabled) return { warning: true, text: zh ? "运维告警已关闭，不会发邮件。" : "Operator alerts are off. No alert emails will be sent." };
  if (!mail.configured) {
    const text = pushReady
      ? (zh ? "Telegram 和 Bark 没送到时，严重告警只能进站看到。请配置邮件。" : "If Telegram and Bark fail, urgent alerts are only visible on the site. Set up email.")
      : (zh ? "严重告警只能进站看到。请开启 Telegram 或 Bark，或先配置邮件。" : "Urgent alerts are only visible on the site. Turn on Telegram or Bark, or set up email.");
    return { warning: true, text };
  }
  if (mail.down) return {
    warning: true,
    text: messages[locale][pushReady ? "settings.alertChannels.emailDownWithPush" : "settings.alertChannels.emailDown"],
  };
  if (!mail.first || !mail.count) return {
    warning: true,
    text: zh ? "还没有管理员用自己的邮箱登录过，告警邮件没有收件人。" : "No administrator has signed in with their own email yet, so alert emails have no recipient.",
  };
  if (mail.issues.length) {
    const addresses = mail.issues.map(maskedAddress).join(zh ? "、" : ", ");
    return { warning: true, text: zh ? `${addresses} 最近收不到邮件。请检查邮箱或开启 Telegram 或 Bark。` : `Recent emails to ${addresses} did not arrive. Check the mailbox or turn on Telegram or Bark.` };
  }
  const first = maskedAddress(mail.first);
  const to = mail.count === 1 ? first : zh ? `${first} 等 ${mail.count} 人` : `${first} and ${mail.count - 1} ${mail.count === 2 ? "other" : "others"}`;
  return {
    warning: false,
    text: zh
      ? `Telegram 和 Bark 没送到时，严重告警和等你处理的款项会在约 10 分钟后发到 ${to}。`
      : `If Telegram and Bark do not deliver, urgent alerts and payments awaiting your decision will be emailed to ${to} after about 10 minutes.`,
  };
}
