"use client";

import * as React from "react";
import Link from "next/link";
import { Check } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { WALLET_SELL_HREF } from "@/lib/dashboard-nav";

export function SellBalanceLink({ children }: { children?: React.ReactNode }) {
  const { locale } = useLocaleText();
  return (
    <Link href={WALLET_SELL_HREF} className="inline-block text-xs font-medium text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">
      {children ?? (locale === "zh-CN" ? "怎么变现" : "How to sell your balance")}
    </Link>
  );
}

export function SellerSteps({ current, steps }: {
  current: number;
  steps: { title: React.ReactNode; content?: React.ReactNode }[];
}) {
  const zh = useLocaleText().locale === "zh-CN";
  const id = React.useId();
  return (
    <section aria-labelledby={id} className="grid min-w-0 gap-3 rounded-xl border border-input bg-white p-4 text-sm shadow-sm [&_.button]:!outline-offset-[-2px]">
      <h3 id={id} className="text-xs font-semibold uppercase tracking-wide text-slate-500">{zh ? "开始挂售" : "Start selling"}</h3>
      <ol className="grid min-w-0 gap-4" aria-live="polite">
        {steps.map(({ title, content }, index) => (
          <li key={index} aria-current={index === current ? "step" : undefined} className="flex min-w-0 items-start gap-2.5">
            <span className="grid size-6 shrink-0 place-items-center rounded-full bg-slate-100 text-xs font-semibold text-slate-700">
              {index < current ? <Check className="size-4 text-emerald-700" aria-label={zh ? "已完成" : "Done"} /> : index + 1}
            </span>
            <div className="grid min-w-0 flex-1 gap-2">
              <p className={index === current ? "font-semibold leading-6 text-slate-900" : "leading-6 text-slate-600"}>{title}</p>
              {content}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}
