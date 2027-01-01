"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { Alert, Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MarketHeader, marketPage } from "@/components/market/market-header";
import { AccountNotice } from "../account-notice";
import { emptyTokenMarket, MarketNetwork } from "../guide/market-network";
import { signInTarget } from "../personal-link";
import { FinanceHoldNotice, useMarketWalletBalance } from "@/components/market/market-wallet-balance-provider";
import { publicPages } from "@/lib/public-pages";
import { useLoginContextKey } from "@/lib/use-login-context";
import { openingSearch, replaceCurrentSearch } from "@/lib/url-search";
import { Models } from "./catalog";
import { useData, useWords, type Catalog, type Model, type Spend, type Words } from "./common";
import { firstKeyOffer, pauseNotice } from "./first-call";
import { FirstCallGuide, PreviewRefusal, useFirstCall } from "./first-call-guide";
import { hasTrial, spendBlocksRequests, spendShowsBalanceWarning } from "./spend-copy";
import { idOf, offerFrom, pickUse, readUse, saveUse, type OwnMix, type Use } from "./usage-view";
import type { KeyAccess, KeyDialog as KeyDialogComponent, Keys as KeysComponent, ModelConnection as ModelConnectionComponent } from "./keys";
import type { Manage as ManageComponent } from "./manage";
import type { Orders as OrdersComponent } from "./orders";
import type { Selling as SellingComponent } from "./selling";
import type { SettingsDraft } from "./settings";
import { lazyModule } from "@/components/common/lazy-module";

type KeysProps = React.ComponentProps<typeof KeysComponent>;
type OrdersProps = React.ComponentProps<typeof OrdersComponent>;
type SellingProps = React.ComponentProps<typeof SellingComponent>;
type ManageProps = React.ComponentProps<typeof ManageComponent>;
type ConnectionProps = React.ComponentProps<typeof ModelConnectionComponent>;
type KeyDialogProps = React.ComponentProps<typeof KeyDialogComponent>;
const [LazyKeys] = lazyModule<KeysProps>(async () => (await import("./keys")).Keys);
const [LazyOrders] = lazyModule<OrdersProps>(async () => (await import("./orders")).Orders);
const [LazySelling] = lazyModule<SellingProps>(async () => (await import("./selling")).Selling);
const [LazyManage] = lazyModule<ManageProps>(async () => (await import("./manage")).Manage);
const [LazyModelConnection] = lazyModule<ConnectionProps>(async () => (await import("./keys")).ModelConnection);
const [LazyKeyDialog] = lazyModule<KeyDialogProps>(async () => (await import("./keys")).KeyDialog);

type View = "catalog" | "keys" | "usage" | "selling" | "manage";
type Usage = { mode: "usage"; receipt?: string; keyId?: string; conversation?: string } | { mode: "earnings" };
const page = publicPages["/token-market/"];
const titleOf = (w: Words) => w(page.zhName, page.name);
/** Search engines and visitors read what the market is before anything else. */
const descriptionOf = (w: Words) => w(page.zhDescription, page.description);

export function TokenMarket() {
  const { session, loading } = useAuth();
  const actor = useLoginContextKey();
  const w = useWords();
  if (loading)
    return (
      <main aria-busy className={marketPage + " min-h-48"}>
        <MarketHeader title={titleOf(w)} intro={descriptionOf(w)} view="catalog" items={[]} show={() => {}} />
      </main>
    );
  return <Workspace key={actor} authed={!!session?.authenticated} owner={!!session?.canManageFinance} />;
}

function Workspace({ authed, owner }: { authed: boolean; owner: boolean }) {
  const w = useWords();
  const { t } = useLocaleText();
  const routed = useSearchParams().toString();
  const [params, setParams] = React.useState(() =>
    openingSearch("/token-market/", routed, typeof window === "undefined" ? undefined : window.location),
  );
  const [version, bump] = React.useReducer((n) => n + 1, 0);
  // Buying steps first: pick a model, get a key, watch the spending.
  const items: { id: View; label: string }[] = [{ id: "catalog", label: w("模型广场", "Models") }];
  if (authed)
    items.push(
      { id: "keys", label: w("API Key", "API keys") },
      { id: "usage", label: w("我的用量", "My usage") },
    );
  items.push({ id: "selling", label: w("挂售", "Sell") });
  if (owner) items.push({ id: "manage", label: w("管理", "Manage") });
  const [offer, setOffer] = React.useState(() => offerFrom(params));
  const earnings = params.get("tab") === "earnings" && ["usage", "selling"].includes(params.get("view") ?? "");
  const [requested, setView] = React.useState(() => (offer ? "catalog" : earnings ? "selling" : params.get("view")));
  const signInFor = !authed && signInTarget("token", params);
  const view = signInFor ? "catalog" : items.find((i) => i.id === requested)?.id ?? "catalog";
  const [usage, setUsage] = React.useState<Usage>(() => {
    const id = params.get("order") ?? "";
    if (view === "usage" && /^tm_[0-9a-f]{32}$/.test(id)) return { mode: "usage", receipt: id };
    if (view === "usage") return { mode: "usage", conversation: params.get("conversation") ?? "" };
    return { mode: view === "selling" && earnings ? "earnings" : "usage" };
  });
  const usageKey = usage.mode === "usage" ? (usage.keyId ?? "") : "";
  const [connection, connect] = React.useState<Model>();
  const [access, showAccess] = React.useState<KeyAccess>();
  // Kept here so the owner can look at another tab before saving.
  const [draft, setDraft] = React.useState<SettingsDraft>();
  React.useEffect(() => {
    if (!draft) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [draft]);
  const select = (id: string) => {
    setOffer(id);
    replaceCurrentSearch((query) => {
      query.delete("model");
      if (id) {
        query.set("offer", id);
        query.set("view", "catalog");
        query.delete("conversation");
        query.delete("order");
        query.delete("tab");
      } else query.delete("offer");
      if (!authed) setParams(query);
    });
  };
  const changeView = (destination: View | "suggest", target: Usage = { mode: "usage" }) => {
    const next = destination === "suggest" ? "manage" : destination;
    connect(undefined);
    setOffer("");
    setUsage(target);
    setView(next);
    replaceCurrentSearch((query) => {
      query.set("view", next);
      query.delete("conversation");
      query.delete("claim");
      query.delete("share");
      query.delete("offer");
      query.delete("model");
      query.delete("order");
      query.delete("suggest");
      if (destination === "suggest") {
        query.set("tab", "settings");
        query.set("suggest", "1");
      } else if (target.mode === "earnings") query.set("tab", "earnings");
      else query.delete("tab");
      if (!authed) setParams(query);
    });
  };
  const catalog = useData<Catalog>("models", version, 20000);
  const spendData = useData<Spend>(authed ? "me/spend" : null, version, 20000);
  const { wallet, unavailable } = useMarketWalletBalance();
  const { session } = useAuth();
  // Read-only fallback keeps the buyer and seller controls reachable.
  const data =
    catalog.data ??
    (catalog.error
      ? ({
          models: [],
          enabled: false,
          open: false,
          commissionBps: 0,
          email: "",
          baseUrl: "",
          revision: 0,
          minimumUnits: 864000,
        } satisfies Catalog)
      : undefined);
  const balance = unavailable ? undefined : wallet?.availableUnits;
  const fallbackLow = balance !== undefined && BigInt(balance) < 864000n;
  const offered = !!catalog.data?.open && catalog.data.models.some((m) => m.trialAvailable);
  const details = spendData.data;
  const spend: Spend | undefined =
    (details?.trial && !details.trial.used && !offered && !details.trial.expiresMs ? { ...details, trial: null } : details) ??
    (balance === undefined
      ? undefined
      : {
          level: fallbackLow ? "busy" : "ok",
          availableUnits: balance,
          perDayUnits: "0",
          hoursLeft: null,
        });
  const low = spendBlocksRequests(spend);
  const warn = spendShowsBalanceWarning(spend) || hasTrial(spend);
  const trial = offered && (!authed || hasTrial(spend));
  const user = authed ? session?.user?.id : undefined;
  // Without an answer the two public usages still work.
  const mine = useData<{ mix: OwnMix | null }>(authed && view === "catalog" ? "me/usage-mix" : null, version).data?.mix;
  const [linkedUse, setLinkedUse] = React.useState(() => params.get("use"));
  const [savedUse, setSavedUse] = React.useState(() => readUse(() => window.localStorage, user));
  const chooseUse = (use: Use) => {
    setLinkedUse(null);
    setSavedUse(use);
    saveUse(() => window.localStorage, user, use);
    replaceCurrentSearch((query) => query.delete("use"));
  };
  const { progress, finish } = useFirstCall({
    user,
    low: low || (hasTrial(spend) && !offered),
    trial,
    known: !!details || unavailable || balance !== undefined,
    version,
  });
  const [refusal, reportRefusal] = React.useState<string>();
  React.useEffect(() => reportRefusal(undefined), [details]);
  const pause = pauseNotice(w, catalog.data?.open, spend, refusal);
  const guided = !!progress && catalog.data?.open && catalog.data.models.length > 0;
  const first = progress?.current === "key" && catalog.data?.open ? firstKeyOffer(catalog.data.models, user, spend) : undefined;
  const intro: Record<View, string> = {
    catalog: t("market.token.catalogIntro"),
    keys: w("创建 Key，限定额度和模型，再接入你的工具。", "Create a key, cap its spending and models, then connect your tools."),
    usage: w("看每次请求花了多少，有问题可以提交争议。", "See what each request cost, and dispute the ones that went wrong."),
    selling: w("用闲置账号接单，按实际用量收款。", "Let idle accounts take orders and get paid for actual usage."),
    manage: w("查全站订单，处理风险，设置供应商和售价。", "Review orders, handle risk, and set suppliers and prices."),
  };
  return (
    <main className={marketPage}>
      <MarketHeader<View>
        title={titleOf(w)}
        intro={authed || view === "selling" ? intro[view] : descriptionOf(w)}
        view={view}
        items={items}
        show={(next) => {
          if (next !== view || usage.mode === "earnings") changeView(next);
        }}
        signIn={authed || signInFor || view === "selling" ? undefined : w("登录后调用或挂售", "Sign in to call or sell")}
      />
      {signInFor && <AccountNotice signIn={signInFor} />}
      <FinanceHoldNotice />
      {catalog.error ? (
        <Alert status="danger">
          <div className="flex w-full flex-wrap items-center justify-between gap-2">
            <span>{catalog.error}</span>
            <Button variant="outline" className="h-9" size="sm" onPress={bump}>
              {w("重试", "Retry")}
            </Button>
          </div>
        </Alert>
      ) : null}
      {!data && view !== "manage" && view !== "usage" && (
        <p role="status" className="py-10 text-center text-sm text-slate-600">
          {w("正在加载市场…", "Loading market…")}
        </p>
      )}
      {view === "catalog" ? (
        <PreviewRefusal.Provider value={{ reportRefusal, pauseReason: pause?.reason }}>
          {pause ? <Alert status="warning">{pause.text}</Alert> : guided ? (
            <FirstCallGuide trial={trial} progress={progress} guest={!user} close={finish} connect={showAccess}
              create={first && (() => select(idOf(first)))} />
          ) : null}
          {emptyTokenMarket(catalog) && <MarketNetwork market="token" />}
          <Models
            data={catalog.data}
            addModels={owner ? () => changeView("suggest") : undefined}
            selection={{ id: offer, select }}
            busy={catalog.loading}
            refresh={bump}
            low={low}
            spend={spend}
            // The guide says the same, with the way to fix it.
            warnLow={warn && !guided && !pause}
            user={user}
            usage={{ use: pickUse(linkedUse, savedUse, !!mine), mine }}
            chooseUse={chooseUse}
            openKeys={connect}
          />
        </PreviewRefusal.Provider>
      ) : view === "keys" && data ? (
        <LazyKeys
          catalog={data}
          pause={pause}
          warn={warn}
          spend={spend}
          version={version}
          refresh={bump}
          openUsage={(keyId) => changeView("usage", { mode: "usage", keyId })}
        />
      ) : view === "selling" && authed && usage.mode === "earnings" ? (
        <LazyOrders
          mode="earnings"
          back={() => changeView("selling")}
          keyId=""
          receipt=""
          dismissReceipt={() => {}}
          version={version}
          refresh={bump}
        />
      ) : view === "selling" && data ? (
        <LazySelling
          authed={authed}
          catalog={data}
          version={version}
          refresh={bump}
          openEarnings={() => changeView("selling", { mode: "earnings" })}
        />
      ) : view === "manage" ? (
        <LazyManage draft={draft} setDraft={setDraft} version={version} refresh={bump} />
      ) : view === "usage" ? (
        <LazyOrders
          mode="usage"
          key={usageKey}
          keyId={usageKey}
          user={user}
          initialConversation={usage.mode === "usage" ? usage.conversation : undefined}
          pause={pause?.text}
          spend={spend}
          version={version}
          refresh={bump}
          receipt={usage.mode === "usage" ? (usage.receipt ?? "") : ""}
          dismissReceipt={() => changeView(view)}
        />
      ) : null}
      {connection && data ? (
        <LazyModelConnection
          offer={connection}
          catalog={data}
          close={() => {
            connect(undefined);
            // A new key moves the guide on.
            bump();
          }}
          manage={() => changeView("keys")}
        />
      ) : null}
      {access && data ? (
        <LazyKeyDialog
          access={access}
          catalog={data}
          close={() => showAccess(undefined)}
          manage={() => {
            showAccess(undefined);
            changeView("keys");
          }}
        />
      ) : null}
    </main>
  );
}
