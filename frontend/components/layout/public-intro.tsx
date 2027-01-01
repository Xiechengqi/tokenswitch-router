"use client";

import Link from "next/link";
import { ArrowRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { publicPages, markets, type PublicPath } from "@/lib/public-pages";

const focus = "focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

export function PublicIntro({ path, hideDescription }: { path: PublicPath; hideDescription?: boolean }) {
  const { session } = useAuth();
  const { locale } = useLocaleText();
  const zh = locale === "zh-CN";
  const page = publicPages[path];
  const title = zh ? page.zhName : page.name;
  if (session?.authenticated) return <h1 className="sr-only">{title}</h1>;

  const inset = path === "/share-market/";
  return (
    <div className={inset ? "grid min-w-0 gap-3 px-3" : "grid min-w-0 gap-3"}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <div className="grid gap-1">
          <h1 className="text-xl font-semibold tracking-tight text-foreground">{title}</h1>
          {!hideDescription && <p className="text-sm leading-5 text-slate-600">{zh ? page.zhDescription : page.description}</p>}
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
    </div>
  );
}
