"use client";

import Image from "next/image";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { PresenceStats } from "@/components/dashboard/presence-footer";
import { useBarHeight } from "@/components/layout/app-bars";
import { CurrencyChoice, LanguageChoice, RegionSwitcher } from "@/components/layout/preference-controls";

const LINK = "rounded-sm transition-colors hover:text-slate-900 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary";

/**
 * The footer stays in the page flow on phones. Visitors can still reach
 * region, language and currency here without signing in.
 */
export function AppFooter({ showPresence }: { showPresence: boolean }) {
  const { t } = useLocaleText();
  const ref = useBarHeight("--app-footer-h");
  return (
    <footer ref={ref} className="mt-auto bg-background/85 backdrop-blur-md lg:sticky lg:bottom-0 lg:z-30 max-lg:pb-[env(safe-area-inset-bottom)] max-lg:[&_a]:inline-flex max-lg:[&_a]:items-center max-lg:[&_:is(a,button)]:min-h-11 max-lg:[&_:is(a,button)]:min-w-11">
      <div className="mx-auto flex w-[calc(100%-2rem)] max-w-7xl flex-wrap items-center justify-between gap-x-4 gap-y-1.5 py-1.5">
        <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-xs text-slate-500">
          <a
            href="https://tokenswitch.org"
            target="_blank"
            rel="noopener noreferrer"
            className={`inline-flex items-center gap-2 font-semibold text-slate-700 ${LINK}`}
          >
            <Image src="/router-logo.svg" alt="" width={16} height={16} className="h-4 w-4 shrink-0" />
            TokenSwitch
          </a>
          {showPresence ? <PresenceStats /> : null}
          <a href="https://github.com/Xiechengqi/tokenswitch-router" target="_blank" rel="noopener noreferrer" className={LINK}>
            GitHub
          </a>
          <a href="https://x.com/tokenswitch" target="_blank" rel="noopener noreferrer" className={LINK}>
            X
          </a>
        </div>
        <div role="group" aria-label={t("nav.sitePreferences")} className="flex min-w-0 flex-wrap items-center gap-1.5">
          <RegionSwitcher />
          <LanguageChoice />
          <CurrencyChoice />
        </div>
      </div>
    </footer>
  );
}
