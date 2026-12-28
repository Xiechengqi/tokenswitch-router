"use client";

import * as React from "react";
import Link from "next/link";
import Image from "next/image";
import { useRouter } from "next/navigation";
import { Button } from "@heroui/react";
import { ArrowLeftRight } from "lucide-react";
import { LoadingText } from "@/components/common/loading-text";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { LanguageToggle } from "@/components/layout/preference-controls";
import { markets, publicPages } from "@/lib/public-pages";
import { useAuth } from "./auth-provider";
import { AccountsDialog } from "./browser-accounts";
import { useBrowserAccounts } from "./use-browser-accounts";
import { LoginForm } from "./login-dialog";

export function LoginPage() {
  const { loading, session, passwordSettingsOpen } = useAuth();
  const { t, locale } = useLocaleText();
  const accounts = useBrowserAccounts(!loading && !session?.authenticated);
  const [choose, setChoose] = React.useState(false);
  const [email, setEmail] = React.useState("");
  const router = useRouter();
  const zh = locale === "zh-CN";
  const page = publicPages["/login/"];

  // Only the dedicated Client handoff accepts a destination. This public
  // entry never reads credentials, identities or redirects from the URL.
  React.useEffect(() => {
    if (session?.authenticated && !passwordSettingsOpen) router.replace("/");
  }, [session?.authenticated, passwordSettingsOpen, router]);

  return (
    <main className="mx-auto flex min-h-dvh w-full max-w-md flex-col justify-center gap-5 px-4 py-8">
      <div className="flex items-center justify-between">
        <Link href="/" className="flex h-11 items-center gap-2 rounded-md font-display text-lg focus-visible:outline-2 focus-visible:outline-ring">
          <Image src="/router-logo.svg" width={32} height={32} alt="" priority />
          TokenSwitch
        </Link>
        <LanguageToggle />
      </div>
      <section className="grid gap-5 rounded-2xl border border-border bg-card p-6 shadow-sm sm:p-8">
        <div className="grid gap-2">
          <h1 className="text-2xl font-semibold tracking-tight">{zh ? "登录 TokenSwitch" : "Sign in to TokenSwitch"}</h1>
          <p className="text-sm leading-6 text-slate-600">{zh ? page.zhDescription : page.description}</p>
        </div>
        {loading || session?.authenticated ? (
          <>
            <p role="status" className="text-sm text-slate-600 [@media(scripting:none)]:hidden"><LoadingText /></p>
            <noscript>Enable JavaScript to sign in to TokenSwitch.</noscript>
          </>
        ) : (
          <>
            <LoginForm inline initialEmail={email} />
            {accounts.list.accounts.length > 0 && (
              <Button variant="outline" className="min-h-11" onPress={() => setChoose(true)}>
                <ArrowLeftRight aria-hidden className="size-4" />{t("accounts.choose")}
              </Button>
            )}
            <AccountsDialog controls={accounts} open={choose} close={() => setChoose(false)}
              shouldConfirmAll={false} signIn={(address = "") => { setChoose(false); setEmail(address); }} />
          </>
        )}
      </section>
      <nav className="flex flex-wrap justify-center gap-x-5" aria-label={zh ? "市场" : "Markets"}>
        {markets.map(path => <Link href={path} key={path} className="inline-flex min-h-11 items-center rounded text-sm font-medium text-slate-600 hover:text-accent hover:underline focus-visible:outline-2 focus-visible:outline-ring">
          {zh ? publicPages[path].zhName : publicPages[path].name}
        </Link>)}
      </nav>
    </main>
  );
}
