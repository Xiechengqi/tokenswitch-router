"use client";

import Link from "next/link";
import { ArrowRight, Coins, Network, Share2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { publicPages, markets, type PublicPath } from "@/lib/public-pages";

const choices = {
  "/token-market/": { Icon: Coins, en: "Pay per token for model API calls", zh: "按 Token 用量调用模型 API" },
  "/share-market/": { Icon: Share2, en: "Rent a seat with a recurring quota", zh: "租用按周期分配额度的共享席位" },
  "/client-market/": { Icon: Network, en: "Rent a client for your subscriptions", zh: "用独立 Client 托管自己的订阅" },
};

const focus = "focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

export function PublicIntro({ path }: { path: PublicPath }) {
  const { session } = useAuth();
  const { locale } = useLocaleText();
  const zh = locale === "zh-CN";
  const page = publicPages[path];
  const title = zh ? page.zhName : page.name;
  if (session?.authenticated) return <h1 className="sr-only">{title}</h1>;

  const inset = path === "/share-market/" || path === "/vouchers/";
  return (
    <div className={inset ? "grid min-w-0 gap-3 px-3" : "grid min-w-0 gap-3"}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <div className="grid gap-1">
          <h1 className="text-xl font-semibold tracking-tight text-foreground">{title}</h1>
          <p className="text-sm leading-5 text-slate-600">{zh ? page.zhDescription : page.description}</p>
        </div>
        {path !== "/" && (
          <nav aria-label={zh ? "其他市场" : "Related markets"} className="flex flex-wrap gap-x-4">
            {markets.filter(href => href !== path).map(href => (
              <Link href={href} key={href} className={`inline-flex h-9 items-center gap-1 rounded text-sm font-medium text-accent hover:underline ${focus}`}>
                {zh ? publicPages[href].zhName : publicPages[href].name}
                <ArrowRight aria-hidden className="size-3.5" />
              </Link>
            ))}
          </nav>
        )}
      </div>
      {path === "/" && (
        <nav aria-label={zh ? "选择市场" : "Choose a market"} className="grid gap-3 md:grid-cols-3">
          {markets.map(href => {
            const { Icon, en, zh: chinese } = choices[href];
            return (
              <Link key={href} href={href} className={`group flex items-center gap-3 rounded-xl border border-border bg-card px-4 py-3 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 ${focus}`}>
                <Icon aria-hidden className="size-5 shrink-0 text-slate-600" />
                <span className="grid flex-1 gap-0.5">
                  <span className="text-sm font-semibold text-foreground">{zh ? publicPages[href].zhName : publicPages[href].name}</span>
                  <span className="text-xs leading-5 text-slate-600">{zh ? chinese : en}</span>
                </span>
                <ArrowRight aria-hidden className="size-4 shrink-0 text-slate-500 group-hover:text-accent" />
              </Link>
            );
          })}
        </nav>
      )}
    </div>
  );
}
