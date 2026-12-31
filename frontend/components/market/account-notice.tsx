"use client";

import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { signInTarget } from "./personal-link";

type Destination = NonNullable<ReturnType<typeof signInTarget>> | "cards" | "chat";
type Notice = { signIn: Destination; missing?: never } | { missing: string; signIn?: never };

export function AccountNotice({ signIn, missing, children }: Notice & { children?: React.ReactNode }) {
  const { locale, t } = useLocaleText();
  const zh = locale === "zh-CN";
  const message = () => {
    switch (signIn) {
      case "subscriptions": return zh ? "登录后即可查看你的订阅。" : "Sign in to see your subscriptions.";
      case "listings": return zh ? "登录后即可查看你的挂售和买家。" : "Sign in to see your listings and buyers.";
      case "keys": return zh ? "登录后即可查看你的 API Key。" : "Sign in to see your API keys.";
      case "usage": return zh ? "登录后即可查看你的用量和订单。" : "Sign in to see your usage and orders.";
      case "settlement": return zh ? "登录后即可查看这次退租。" : "Sign in to see this rental's settlement.";
      case "rentals": return t("clientMarket.mine.signIn");
      case "account": return t("account.signInRequiredAll");
      case "chat": return t("chat.replySignIn");
      case "cards": return zh ? "登录后即可查看你的订单和卡密。" : "Sign in to see your orders and cards.";
      case "hours": return zh ? "请用这张 Share 的所有者账号登录，继续设置接单时段。" : "Sign in as the Share owner to set selling hours.";
      default: return missing;
    }
  };
  return (
    <div className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-300 bg-slate-50 px-4 py-3 text-sm text-slate-700">
      <span role="status" className="min-w-0">{message()}</span>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {children}
        <Button size="sm" variant="primary" className="h-9 focus-visible:outline-offset-[-2px]"
          onPress={() => window.dispatchEvent(new CustomEvent(signIn ? "router-open-login" : "router-open-accounts"))}>
          {signIn === "hours" ? (zh ? "登录并继续" : "Sign in to continue") : t(signIn ? "auth.title" : "accounts.choose")}
        </Button>
      </div>
    </div>
  );
}
