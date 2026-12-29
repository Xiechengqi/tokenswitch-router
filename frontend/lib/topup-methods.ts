import type { MessageKey } from "./i18n";
import type { MarketPaymentChannel, MarketWalletTopup } from "./market-wallet-api";

export type TopupHealth = {
  availability?: "ok" | "down" | "unstable";
  reason?: string | null;
};

/** Buyers choose how to pay, not which gateway account is behind it. */
export type TopupMethod = "crypto" | "binance_pay" | "alipay";

export function parseTopupMethod(category: unknown): TopupMethod | null {
  return category === "crypto" || category === "binance_pay" || category === "alipay" ? category : null;
}

/**
 * One option per payment method. The Router allows a single active channel per
 * gateway kind; if an older deployment still lists several, the first listed
 * (Owner sort order) represents the method so buyers never see duplicates.
 */
export function topupMethodOptions<T extends { id: string; methodCategory?: unknown }>(
  channels: readonly T[],
): { method: TopupMethod; channel: T }[] {
  const seen = new Set<TopupMethod>();
  const options: { method: TopupMethod; channel: T }[] = [];
  for (const channel of channels) {
    const method = parseTopupMethod(channel.methodCategory);
    if (!method || seen.has(method)) continue;
    seen.add(method);
    options.push({ method, channel });
  }
  return options;
}

type Option = { method: TopupMethod; channel: TopupHealth & { id: string } };

// Preserve a deliberate choice during polling. A remembered preference only
// wins over a healthy option when it is healthy too.
export function selectTopupChannel(options: readonly Option[], current: string, saved: string) {
  const usable = options.filter(({ channel }) => channel.availability !== "down");
  const healthy = usable.filter(({ channel }) => channel.availability !== "unstable");
  const choices = healthy.length ? healthy : usable;
  return (usable.find(({ channel }) => channel.id === current)
    ?? choices.find(({ method }) => method === saved)
    ?? choices[0])?.channel.id ?? "";
}

// Existing orders keep their own payment authorization during channel outages.
export function canContinueTopup(order: Pick<MarketWalletTopup, "status" | "buyerAbandonedAt" | "buyerView">) {
  return order.status === "pending" && !order.buyerAbandonedAt && order.buyerView?.canPay !== false;
}

export function topupHintKey(channel: TopupHealth) {
  if (channel.availability === "down") return channel.reason === "fx_stale" ? "marketWallet.fxUnavailable" : "marketWallet.channelDown";
  return channel.availability === "unstable" ? "marketWallet.channelUnstable" : null;
}

export function emptyTopupKey(options: readonly Option[]) {
  if (!options.length) return "marketWallet.noChannelHelp";
  return options.every(({ channel }) => channel.availability === "down") ? "marketWallet.allChannelsDown" : null;
}

const stopReasons = {
  no_alipay_account: "settings.wallet.stop.noAlipay",
  site_paused: "settings.wallet.stop.sitePaused",
  configuration: "settings.wallet.stop.configuration",
  auth_failed: "settings.wallet.stop.auth",
  secret_unreadable: "settings.wallet.stop.secret",
  identity_mismatch: "settings.wallet.stop.identity",
  price_mismatch: "settings.wallet.stop.price",
  invalid_checkout: "settings.wallet.stop.checkout",
} as const;

type Translate = (key: MessageKey, values?: Record<string, string | number>) => string;

export function channelHealthText(channel: Pick<MarketPaymentChannel, "availability" | "reason" | "stoppedAt" | "enabled">, t: Translate) {
  if (channel.stoppedAt) {
    const at = new Date(channel.stoppedAt);
    const pad = (n: number) => String(n).padStart(2, "0");
    const time = `${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
    const reason = channel.reason && Object.hasOwn(stopReasons, channel.reason)
      ? stopReasons[channel.reason as keyof typeof stopReasons] : "settings.wallet.stop.unknown";
    return t("settings.wallet.channelStopped", { time, reason: t(reason) });
  }
  if (!channel.enabled) return t("settings.marketFinance.channel.rollout.off");
  if (channel.availability === "unstable") return t("settings.wallet.channelUnstable");
  if (channel.availability === "down") return t(channel.reason === "fx_stale" ? "settings.wallet.fxDown"
    : channel.reason === "no_binance_account" ? "settings.wallet.noBinance" : "settings.wallet.channelDown");
  return t("settings.wallet.channelOk");
}

export function unavailableMethodsText(methods: readonly TopupMethod[], t: Translate, locale: string) {
  const names = methods.map((method) => t(`marketWallet.topupMethod.${method}`));
  return t("settings.wallet.methodDown", { method: new Intl.ListFormat(locale).format(names) });
}
