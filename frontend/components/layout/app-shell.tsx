"use client";

import Image from "next/image";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { Button, Dropdown, Header, Toast, toast } from "@heroui/react";
import { Activity, ArrowLeftRight, Coins, House, UserPlus, Languages, Lock, LogOut, Network, ServerCog, Settings, Share2, Ticket, Trophy, Waypoints } from "lucide-react";
import * as React from "react";
import type { AccountsDialog as AccountsDialogComponent } from "@/components/auth/browser-accounts";
import { useBrowserAccounts, type AccountControls } from "@/components/auth/use-browser-accounts";
import { useLoginContextKey } from "@/lib/use-login-context";
import type { LoginDialog as LoginDialogComponent } from "@/components/auth/login-dialog";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ACCOUNT_NAV_ITEMS, pendingBadgeLabel } from "@/components/dashboard/account-nav-items";
import type { NotificationsBell as NotificationsBellComponent } from "@/components/dashboard/notifications-bell";
import { AppFooter } from "@/components/layout/app-footer";
import { topbarPosition, useBarHeight } from "@/components/layout/app-bars";
import { NavbarWalletBalance } from "@/components/layout/navbar-wallet-balance";
import { LanguageToggle } from "@/components/layout/preference-controls";
import { MarketWalletBalanceProvider } from "@/components/market/market-wallet-balance-provider";
import { BROWSER_ACCOUNT_LIMIT, refreshAccessToken } from "@/lib/auth";
import type { ShareRentalReminders as ShareRentalRemindersComponent } from "@/components/dashboard/share-rental-reminders";
import { DashboardDataProvider } from "@/components/dashboard/dashboard-data";
import type { AnnouncementDialog as AnnouncementDialogComponent } from "@/components/announcement/announcement-dialog";
import {
  DASHBOARD_ACCOUNT_PROVIDER_SETTINGS_PATH,
  DASHBOARD_CLIENTS_PATH,
  DASHBOARD_TOKEN_MARKET_PATH,
  DASHBOARD_SHARE_MARKET_PATH,
  DASHBOARD_CLIENT_MARKET_PATH,
  DASHBOARD_VOUCHERS_PATH,
  DASHBOARD_GATEWAY_PATH,
  DASHBOARD_PROVIDERS_PATH,
  allowDashboardNavigation,
  writeStoredAccountNavHref,
  type DashboardShellActive,
} from "@/lib/dashboard-nav";
import { useMarketAccessInboxSummary } from "@/lib/use-market-access-inbox-summary";
import { cn } from "@/lib/utils";
import { lazyModule } from "@/components/common/lazy-module";
import "./app-shell.css";

type AccountsDialogProps = React.ComponentProps<typeof AccountsDialogComponent>;
type LoginDialogProps = React.ComponentProps<typeof LoginDialogComponent>;

const [LazyAccountsDialog] = lazyModule<AccountsDialogProps>(async () =>
  (await import("@/components/auth/browser-accounts")).AccountsDialog);
const [LazyLoginDialog, preloadLoginDialog] = lazyModule<LoginDialogProps>(async () =>
  (await import("@/components/auth/login-dialog")).LoginDialog);
const [LazyNotificationsBell] = lazyModule<object>(async () => (await import("@/components/dashboard/notifications-bell")).NotificationsBell, { quiet: true, regions: ["account", "market"] });
const [LazyShareRentalReminders] = lazyModule<object>(async () => (await import("@/components/dashboard/share-rental-reminders")).ShareRentalReminders, { quiet: true });
const [LazyAnnouncementDialog] = lazyModule<object>(async () => (await import("@/components/announcement/announcement-dialog")).AnnouncementDialog, { quiet: true });

function sameRouterDomainClientRedirect(raw: string | null) {
  if (!raw || typeof window === "undefined") return null;
  try {
    const target = new URL(raw);
    const current = window.location;
    if (!["http:", "https:"].includes(target.protocol)) return null;
    if (target.hostname === current.hostname) return null;
    if (!target.hostname.endsWith(`.${current.hostname}`)) return null;
    return target.toString();
  } catch {
    return null;
  }
}

type DashboardNavKey = "clients" | "token-market" | "share-market" | "client-market" | "vouchers" | "providers" | "gateway";

/** Pages that show the section tabs. Account pages keep them, with none selected. */
const DASHBOARD_NAV_PAGES: readonly DashboardShellActive[] = ["clients", "token-market", "share-market", "client-market", "vouchers", "providers", "gateway", "account"];

function DashboardNav({ active, authed }: { active: DashboardShellActive; authed: boolean }) {
  const { t } = useLocaleText();
  const items: { id: DashboardNavKey; href: string; icon: typeof House; label: string }[] = [
    { id: "clients", href: DASHBOARD_CLIENTS_PATH, icon: House, label: t("nav.clientsTab") },
    { id: "token-market", href: DASHBOARD_TOKEN_MARKET_PATH, icon: Coins, label: t("nav.tokenMarketTab") },
    { id: "share-market", href: DASHBOARD_SHARE_MARKET_PATH, icon: Share2, label: t("nav.shareMarketTab") },
    { id: "client-market", href: DASHBOARD_CLIENT_MARKET_PATH, icon: Network, label: t("nav.clientMarketTab") },
    { id: "vouchers", href: DASHBOARD_VOUCHERS_PATH, icon: Ticket, label: t("nav.vouchersTab") },
    { id: "providers", href: DASHBOARD_PROVIDERS_PATH, icon: Trophy, label: t("nav.providersTab") },
    // The gateway is personal: an endpoint and key only a signed-in user has.
    ...(authed ? [{ id: "gateway" as const, href: DASHBOARD_GATEWAY_PATH, icon: Waypoints, label: t("nav.gatewayTab") }] : []),
  ];

  return (
    <nav aria-label={t("nav.dashboardSections")} className="mx-auto flex w-max items-center gap-0.5">
      {items.map((item) => {
        const selected = active === item.id;
        const Icon = item.icon;
        return (
          <Link
            key={item.id}
            href={item.href}
            aria-current={selected ? "page" : undefined}
            className={cn(
              "inline-flex h-11 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 text-sm transition-colors active:bg-slate-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary",
              selected
                ? "font-semibold text-foreground"
                : "font-medium text-slate-500 hover:text-slate-700",
            )}
          >
            <Icon
              className={cn(
                "h-4 w-4 shrink-0",
                selected ? "text-accent" : "text-slate-500",
              )}
              aria-hidden
            />
            <span className="whitespace-nowrap">{item.label}</span>
          </Link>
        );
      })}
    </nav>
  );
}

const MENU_HEADER = "px-2 pb-1 pt-2 text-xs font-semibold uppercase tracking-wide text-slate-500";

function AvatarInitial({ email }: { email: string }) {
  return (
    <span className="grid size-8 place-items-center rounded-full bg-slate-100 text-sm font-semibold text-slate-600 ring-1 ring-inset ring-slate-200" aria-hidden>
      {email.trim()[0]?.toUpperCase()}
    </span>
  );
}

/**
 * Avatar menu: the account sections, then preferences, administration and
 * sign-out. It replaces the account tab, so the top bar keeps only what is
 * used often (notifications and balance).
 */
function AccountMenu({
  email,
  disabled,
  pendingAccessRequests,
  controls,
  signIn,
  manage,
}: {
  controls: AccountControls;
  signIn: (email?: string) => void;
  manage: (all?: boolean) => void;
  email: string;
  disabled: boolean;
  pendingAccessRequests: number;
}) {
  const { session, logout, openPasswordSettings } = useAuth();
  const { t, locale, setLocale, displayCurrency, setDisplayCurrency, fxRateFresh, fxRateLabel } = useLocaleText();
  const router = useRouter();
  const pathname = usePathname() || "";
  const accounts = controls.list.accounts;
  const current = accounts.find(account => account.active && account.id === session?.user?.id);
  const others = accounts.filter(account => account !== current);
  const pendingLabel = pendingAccessRequests > 0 ? t("nav.userMenuPending", { count: pendingAccessRequests }) : "";
  const openAdmin = (path: string) => window.open(path, "_blank", "noopener,noreferrer");
  const currencyTitle = fxRateFresh ? t("common.currencyRate", { rate: fxRateLabel }) : t("common.currencyUnavailable");

  return (
    <Dropdown onOpenChange={open => { if (open) void controls.refresh(); }}>
      <Dropdown.Trigger
        aria-label={[t("nav.userMenu"), email, pendingLabel].filter(Boolean).join(" · ")}
        isDisabled={disabled || controls.busy}
        className="relative inline-flex size-11 shrink-0 items-center justify-center rounded-full outline-none transition-colors hover:bg-slate-100 active:bg-slate-200 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      >
        <AvatarInitial email={email || "?"} />
        {pendingAccessRequests > 0 ? (
          <span className="absolute right-1.5 top-1.5 size-2.5 rounded-full bg-rose-500 ring-2 ring-background" aria-hidden />
        ) : null}
      </Dropdown.Trigger>
      <Dropdown.Popover placement="bottom end" className="w-72 max-w-[calc(100vw-2rem)]">
        <Dropdown.Menu aria-label={t("nav.userMenu")}>
          <Dropdown.Section>
            <Header className="truncate px-2 pb-1 pt-2 text-xs font-medium text-slate-500" title={email}>{email}</Header>
            {others.slice(0, 3).map(account => (
              <Dropdown.Item key={account.id} id={"switch-" + account.id} textValue={account.email}
                onAction={() => controls.choose(account, signIn)}>
                <span aria-hidden className="grid size-6 shrink-0 place-items-center rounded-full bg-slate-100 text-xs font-semibold text-slate-700">
                  {account.email[0]?.toUpperCase()}
                </span>
                <span className="min-w-0 flex-1 truncate" title={account.email}>{account.email}</span>
                {account.expired && <span className="text-xs text-slate-600">{t("accounts.expired")}</span>}
              </Dropdown.Item>
            ))}
            <Dropdown.Item id="add-account" onAction={() => accounts.length >= BROWSER_ACCOUNT_LIMIT ? manage() : signIn()}>
              <UserPlus className="size-4 shrink-0" aria-hidden />{t("accounts.add")}
            </Dropdown.Item>
            {accounts.length > 0 && (
              <Dropdown.Item id="manage-accounts" onAction={() => manage()}>
                <ArrowLeftRight className="size-4 shrink-0" aria-hidden />{t("accounts.manage")}
              </Dropdown.Item>
            )}
          </Dropdown.Section>
          <Dropdown.Section>
            {ACCOUNT_NAV_ITEMS.map((item) => {
              const Icon = item.icon;
              const pending = item.href === DASHBOARD_ACCOUNT_PROVIDER_SETTINGS_PATH ? pendingAccessRequests : 0;
              const current = pathname.startsWith(item.href.replace(/\/$/, ""));
              return (
                <Dropdown.Item
                  key={item.href}
                  id={item.href}
                  textValue={t(item.labelKey)}
                  className={cn(current && "font-semibold text-foreground")}
                  onAction={() => {
                    if (!allowDashboardNavigation(item.href)) return;
                    writeStoredAccountNavHref(item.href);
                    router.push(item.href);
                  }}
                >
                  <Icon className="h-4 w-4 shrink-0" aria-hidden />
                  <span className="min-w-0 flex-1 truncate">{t(item.labelKey)}</span>
                  {pending > 0 ? (
                    <span className="inline-flex min-w-5 items-center justify-center rounded-full bg-rose-100 px-1.5 text-[10px] font-semibold text-rose-700">
                      {pendingBadgeLabel(pending)}
                    </span>
                  ) : null}
                </Dropdown.Item>
              );
            })}
            {session?.password ? (
              <Dropdown.Item id="login-password" onAction={openPasswordSettings}>
                <Lock className="h-4 w-4 shrink-0" aria-hidden />
                {t(session.password.hasPassword ? "auth.password.changeTitle" : "auth.password.setTitle")}
              </Dropdown.Item>
            ) : null}
          </Dropdown.Section>
          <Dropdown.Section>
            <Header className={MENU_HEADER}>{t("nav.preferences")}</Header>
            <Dropdown.SubmenuTrigger>
              <Dropdown.Item id="language" textValue={t("common.language")}>
                <Languages className="h-4 w-4 shrink-0" aria-hidden />
                <span className="flex-1">{t("common.language")}</span>
                <span className="text-xs text-slate-500">{locale === "en" ? "English" : "中文"}</span>
                <Dropdown.SubmenuIndicator />
              </Dropdown.Item>
              <Dropdown.Popover className="min-w-[9rem]">
                <Dropdown.Menu
                  aria-label={t("common.language")}
                  selectionMode="single"
                  disallowEmptySelection
                  selectedKeys={[locale]}
                  onSelectionChange={(keys) => {
                    if (keys === "all") return;
                    const [key] = keys;
                    if (key === "en" || key === "zh-CN") setLocale(key);
                  }}
                >
                  <Dropdown.Item id="zh-CN" textValue="中文" lang="zh-CN">中文<Dropdown.ItemIndicator /></Dropdown.Item>
                  <Dropdown.Item id="en" textValue="English" lang="en">English<Dropdown.ItemIndicator /></Dropdown.Item>
                </Dropdown.Menu>
              </Dropdown.Popover>
            </Dropdown.SubmenuTrigger>
            <Dropdown.SubmenuTrigger>
              <Dropdown.Item id="currency" textValue={t("common.currency")}>
                <Coins className="h-4 w-4 shrink-0" aria-hidden />
                <span className="flex-1">{t("common.currency")}</span>
                <span className="text-xs tabular-nums text-slate-500">{displayCurrency}</span>
                <Dropdown.SubmenuIndicator />
              </Dropdown.Item>
              {/* Wide enough for the CNY rate note to wrap in two lines, not five. */}
              <Dropdown.Popover className="w-72 max-w-[calc(100vw-2rem)]">
                <Dropdown.Menu
                  aria-label={t("common.currency")}
                  selectionMode="single"
                  disallowEmptySelection
                  selectedKeys={[displayCurrency]}
                  disabledKeys={!fxRateFresh && displayCurrency !== "CNY" ? ["CNY"] : []}
                  onSelectionChange={(keys) => {
                    if (keys === "all") return;
                    const [key] = keys;
                    if (key === "USD" || key === "CNY") setDisplayCurrency(key);
                  }}
                >
                  <Dropdown.Item id="USD" textValue="USD">USD<Dropdown.ItemIndicator /></Dropdown.Item>
                  <Dropdown.Item id="CNY" textValue="CNY">
                    <span className="flex min-w-0 flex-1 flex-col">
                      CNY
                      <span className="text-[11px] leading-4 text-slate-500">{currencyTitle}</span>
                    </span>
                    <Dropdown.ItemIndicator />
                  </Dropdown.Item>
                </Dropdown.Menu>
              </Dropdown.Popover>
            </Dropdown.SubmenuTrigger>
          </Dropdown.Section>
          {session?.isAdmin ? (
            <Dropdown.Section>
              <Header className={MENU_HEADER}>{t("nav.administration")}</Header>
              <Dropdown.Item id="operations" onAction={() => openAdmin("/operations/")}>
                <ServerCog className="h-4 w-4 shrink-0" aria-hidden />
                {t("nav.operations")}
              </Dropdown.Item>
              <Dropdown.Item id="metrics" onAction={() => openAdmin("/metrics/")}>
                <Activity className="h-4 w-4 shrink-0" aria-hidden />
                {t("nav.metrics")}
              </Dropdown.Item>
              <Dropdown.Item id="settings" onAction={() => openAdmin("/settings/")}>
                <Settings className="h-4 w-4 shrink-0" aria-hidden />
                {t("nav.settings")}
              </Dropdown.Item>
            </Dropdown.Section>
          ) : null}
          <Dropdown.Section>
            <Dropdown.Item id="logout" className="text-destructive"
              onAction={() => void controls.run(async () => {
                if (!controls.mayLeave()) return;
                if (current) {
                  if (await controls.forget(current)) manage();
                } else await logout();
              })}>
              <LogOut className="h-4 w-4 shrink-0" aria-hidden />
              {t(others.length ? "accounts.logout" : "nav.logout")}
            </Dropdown.Item>
            {others.length > 0 && (
              <Dropdown.Item id="logout-all" onAction={() => manage(true)} className="text-destructive">
                <LogOut className="h-4 w-4 shrink-0" aria-hidden />
                {t("accounts.all")}
              </Dropdown.Item>
            )}
          </Dropdown.Section>
        </Dropdown.Menu>
      </Dropdown.Popover>
    </Dropdown>
  );
}

function Topbar({ active }: { active: DashboardShellActive }) {
  const headerRef = useBarHeight("--app-header-h");
  const navBar = React.useRef<HTMLDivElement>(null);
  const { session, loading, pendingEmail, passwordSettingsOpen } = useAuth();
  const { t, locale } = useLocaleText();
  const controls = useBrowserAccounts(!loading);
  const [accountsOpen, setAccountsOpen] = React.useState<"choose" | "all" | null>(null);
  const [accountsMounted, setAccountsMounted] = React.useState(false);
  const [initialEmail, setInitialEmail] = React.useState("");
  const [loginOpen, setLoginOpen] = React.useState(false);
  const [loginMounted, setLoginMounted] = React.useState(false);
  const [loginResetPassword, setLoginResetPassword] = React.useState(false);
  const { setError, refresh } = controls;
  const manage = React.useCallback((all = false) => {
    setError("");
    setAccountsMounted(true);
    setAccountsOpen(all ? "all" : "choose");
  }, [setError]);
  const signIn = (email = "") => {
    setLoginMounted(true);
    if (session?.authenticated && !controls.mayLeave()) return;
    setAccountsOpen(null);
    setInitialEmail(email);
    setLoginResetPassword(false);
    setLoginOpen(true);
  };
  React.useEffect(() => {
    if (loginOpen) setLoginMounted(true);
  }, [loginOpen]);

  const [clientRedirect, setClientRedirect] = React.useState<string | null>(null);
  const redirectStartedRef = React.useRef(false);
  const authed = !!session?.authenticated;
  const displayEmail = session?.user?.email || "";
  const showDashboardNav = DASHBOARD_NAV_PAGES.includes(active);

  React.useLayoutEffect(() => {
    const bar = navBar.current;
    const tab = bar?.querySelector('[aria-current="page"]');
    if (!bar || !tab || bar.scrollWidth <= bar.clientWidth) return;
    const bounds = bar.getBoundingClientRect();
    const current = tab.getBoundingClientRect();
    // scrollIntoView could also move the page underneath the sticky header.
    if (current.left < bounds.left || current.right > bounds.right)
      bar.scrollLeft += (current.left + current.right - bounds.left - bounds.right) / 2;
  }, [active, authed, locale]);

  React.useEffect(() => {
    if (!authed) return;
    const open = () => {
      void refresh();
      manage();
    };
    window.addEventListener("router-open-accounts", open);
    return () => window.removeEventListener("router-open-accounts", open);
  }, [authed, manage, refresh]);

  const inbox = useMarketAccessInboxSummary(authed ? session?.user?.id || session?.user?.email : null);
  const pendingAccessRequests = authed ? inbox.pendingRequests : 0;

  React.useEffect(() => {
    if (!accountsOpen && controls.error) {
      toast.danger(controls.error);
      controls.setError("");
    }
  }, [accountsOpen, controls.error, controls.setError]);

  React.useEffect(() => {
    setClientRedirect(sameRouterDomainClientRedirect(new URLSearchParams(window.location.search).get("clientRedirect")));
  }, []);

  React.useEffect(() => {
    if (!clientRedirect || loading || authed) return;
    setLoginOpen(true);
  }, [authed, clientRedirect, loading]);

  // P18: ShareConnectDialog 在未登录态点击「登录」时派发 router-open-login，
  // 由 Topbar 统一接住打开 LoginDialog。和 router-auth-changed 同模式（见
  // AuthProvider）。
  React.useEffect(() => {
    const handler = (event: Event) => {
      setInitialEmail("");
      setLoginResetPassword(!!(event as CustomEvent<{ resetPassword?: boolean }>).detail?.resetPassword);
      setLoginOpen(true);
    };
    window.addEventListener("router-open-login", handler);
    return () => window.removeEventListener("router-open-login", handler);
  }, []);

  React.useEffect(() => {
    window.dispatchEvent(new CustomEvent("router-login-dialog-changed", { detail: { open: loginOpen } }));
  }, [loginOpen]);

  React.useEffect(() => {
    if (!clientRedirect || loading || !authed || loginOpen || passwordSettingsOpen || redirectStartedRef.current) return;
    redirectStartedRef.current = true;
    refreshAccessToken()
      .catch(() => false)
      .finally(() => {
        window.location.replace(clientRedirect);
      });
  }, [authed, clientRedirect, loading, loginOpen, passwordSettingsOpen]);

  return (
    <>
      {/*
        Topbar: brand | section tabs | chat, notifications, balance and avatar.
        The outer columns share the leftover width equally, so the tabs sit in
        the true center on xl. Below xl the tabs take their own scrolling row.
        Region, language and currency live in the footer (and the avatar menu).
      */}
      <div ref={headerRef} className={cn("sticky z-40 bg-background/85 backdrop-blur-md", topbarPosition(showDashboardNav))}>
        <header className={cn("mx-auto w-[calc(100%-2rem)] max-w-7xl", showDashboardNav ? "app-header-tabs pt-3 pb-2 xl:py-3.5" : "py-3.5")}>
        <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-4 sm:gap-x-3 xl:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)]">
          <Link
            href="/"
            className="flex h-11 min-w-11 items-center gap-2 justify-self-start rounded-md pr-1 active:bg-slate-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-primary"
            aria-label="TokenSwitch"
          >
            <Image src="/router-logo.svg" alt="" width={32} height={32} className="h-8 w-8 shrink-0" priority />
            <span className="font-display hidden truncate text-lg text-foreground sm:inline" aria-hidden>TokenSwitch</span>
          </Link>

          {showDashboardNav ? (
            <div ref={navBar} className="col-span-2 row-start-2 min-w-0 max-w-full overflow-x-auto [-ms-overflow-style:none] [scrollbar-width:none] xl:col-span-1 xl:col-start-2 xl:row-start-1 [&::-webkit-scrollbar]:hidden">
              <DashboardNav active={active} authed={authed} />
            </div>
          ) : null}

          <div className="col-start-2 row-start-1 flex min-w-0 flex-nowrap items-center justify-end gap-0.5 justify-self-end sm:gap-1.5 xl:col-start-3 xl:max-w-full">
            {showDashboardNav ? <div id="client-chat-slot" className="contents" /> : null}
            {authed ? <LazyNotificationsBell key={session?.user?.id || displayEmail} /> : null}
            <NavbarWalletBalance />
            {authed ? (
              <AccountMenu controls={controls} signIn={signIn} manage={manage} email={displayEmail} disabled={loading} pendingAccessRequests={pendingAccessRequests} />
            ) : pendingEmail !== null ? (
              pendingEmail && <span className="grid size-11 shrink-0 place-items-center" role="status" aria-label={t("common.loading")}>
                <AvatarInitial email={pendingEmail} />
              </span>
            ) : (
              <>
                <LanguageToggle />
                <a
                  href="/login/"
                  aria-disabled={loading}
                  className="inline-flex h-11 shrink-0 items-center rounded-lg px-2.5 text-sm font-medium text-slate-600 hover:bg-slate-100 hover:text-slate-900 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring"
                  onMouseEnter={preloadLoginDialog}
                  onFocus={preloadLoginDialog}
                  onClick={(event) => {
                    if (event.button || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
                    event.preventDefault();
                    if (loading) return;
                    if (controls.list.accounts.length) manage();
                    else signIn();
                  }}
                >
                  {t("nav.login")}
                </a>
              </>
            )}
          </div>
        </div>
        </header>
      </div>

      {accountsMounted ? (
        <LazyAccountsDialog controls={controls} open={!!accountsOpen} close={() => setAccountsOpen(null)}
          currentId={session?.user?.id} signIn={signIn} shouldConfirmAll={accountsOpen === "all"} />
      ) : null}
      {loginMounted ? (
        <LazyLoginDialog initialEmail={initialEmail} adding={authed && !loginResetPassword && !initialEmail} open={loginOpen} onOpenChange={setLoginOpen} resetPassword={loginResetPassword} />
      ) : null}
    </>
  );
}

/** Admin consoles are operator tools: they keep the footer but skip the presence heartbeat. */
const ADMIN_PAGES: readonly DashboardShellActive[] = ["settings", "operations", "metrics"];

// A sticky row can stay above the viewport even after native focus scrolling.
// Capture on the shell so the chat button portalled into the row is included.
function revealHeader({ target }: React.FocusEvent) {
  if (target.matches(":focus-visible") && target.closest(".app-header-tabs") && target.getBoundingClientRect().top < 0) {
    window.scrollTo(0, 0);
  }
}

export function AppShell({
  active,
  children,
}: {
  active: DashboardShellActive;
  children: React.ReactNode;
}) {
  const { t } = useLocaleText();
  const dashboardDataEnabled = active === "clients";
  const login = useLoginContextKey();
  return (
    <DashboardDataProvider enabled={dashboardDataEnabled}>
      <MarketWalletBalanceProvider>
        <a
          href="#main-content"
          className="sr-only fixed left-3 top-3 z-[100] rounded-md bg-white px-3 py-2 text-sm font-semibold text-foreground shadow-md ring-2 ring-primary focus:not-sr-only"
        >
          {t("common.skipToContent")}
        </a>
        <div className="flex min-h-dvh min-w-0 flex-col" onFocusCapture={revealHeader}>
          <Topbar active={active} />
          <div
            key={login}
            id="main-content"
            tabIndex={-1}
            // A full screen on phones, so the footer never shows first and is then pushed away.
            className="flex min-w-0 flex-1 flex-col pt-4 max-lg:min-h-svh outline-none sm:pt-5 [--console-dock-inset:env(safe-area-inset-bottom,0px)] lg:[--console-dock-inset:80px]"
          >
            <LazyShareRentalReminders />
            {children}
          </div>
          <AppFooter showPresence={!ADMIN_PAGES.includes(active)} />
        </div>
        <LazyAnnouncementDialog />
        <Toast.Provider placement="top end" />
      </MarketWalletBalanceProvider>
    </DashboardDataProvider>
  );
}
