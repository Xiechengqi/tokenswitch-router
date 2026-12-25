"use client";

import { PublicIntro } from "@/components/layout/public-intro";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { SegmentedControl } from "@/components/common/segmented-control";
import { useMarketWalletBalance } from "@/components/market/market-wallet-balance-provider";
import { useLoginContextKey } from "@/lib/use-login-context";
import { replaceCurrentSearch } from "@/lib/url-search";
import { Models } from "./catalog";
import { useData, useWords, type Catalog, type Model } from "./common";
import { Keys, ModelConnection } from "./keys";
import { Manage } from "./manage";
import { Orders } from "./orders";
import { Selling } from "./selling";
import type { SettingsDraft } from "./settings";

type View = "catalog" | "keys" | "usage" | "selling" | "manage";
type Usage = { mode: "usage"; receipt?: string; keyId?: string } | { mode: "earnings" };
export function TokenMarket() {
  const { session, loading } = useAuth();
  const actor = useLoginContextKey();
  if (loading) return <main aria-busy className="mx-auto min-h-48 w-full max-w-7xl px-4 sm:px-6"><PublicIntro path="/token-market/" /></main>;
  return <Workspace key={actor} authed={!!session?.authenticated} owner={!!session?.canManageFinance} />;
}

function Workspace({ authed, owner }: { authed: boolean; owner: boolean }) {
  const w = useWords();
  const [params] = React.useState(
    () => new URLSearchParams(typeof window === "undefined" ? "" : window.location.search),
  );
  const [version, bump] = React.useReducer((n) => n + 1, 0);
  // Buying steps first: pick a model, get a key, watch the spending.
  const items: { id: View; label: string }[] = [{ id: "catalog", label: w("模型广场", "Models") }];
  if (authed)
    items.push(
      { id: "keys", label: w("API Key", "API keys") },
      { id: "usage", label: w("我的用量", "My usage") },
      { id: "selling", label: w("挂售", "Sell") },
    );
  if (owner) items.push({ id: "manage", label: w("管理", "Manage") });
  const [offer, setOffer] = React.useState(params.get("offer") ?? "");
  const earnings = params.get("tab") === "earnings" && ["usage", "selling"].includes(params.get("view") ?? "");
  const [requested, setView] = React.useState(() => (offer ? "catalog" : earnings ? "selling" : params.get("view")));
  const view = items.find((i) => i.id === requested)?.id ?? "catalog";
  const [usage, setUsage] = React.useState<Usage>(() => {
    const id = params.get("order") ?? "";
    if (view === "usage" && /^tm_[0-9a-f]{32}$/.test(id)) return { mode: "usage", receipt: id };
    return { mode: view === "selling" && earnings ? "earnings" : "usage" };
  });
  const usageKey = usage.mode === "usage" ? (usage.keyId ?? "") : "";
  const [connection, connect] = React.useState<Model>();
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
      if (id) {
        query.set("offer", id);
        query.set("view", "catalog");
        query.delete("order");
        query.delete("tab");
      } else query.delete("offer");
    });
  };
  const changeView = (next: View, target: Usage = { mode: "usage" }) => {
    connect(undefined);
    setOffer("");
    setUsage(target);
    setView(next);
    replaceCurrentSearch((query) => {
      query.set("view", next);
      query.delete("share");
      query.delete("offer");
      query.delete("order");
      if (target.mode === "earnings") query.set("tab", "earnings");
      else query.delete("tab");
    });
  };
  const catalog = useData<Catalog>("models", version, 20000);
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
  const low = balance !== undefined && BigInt(balance) < 864000n;
  return (
    <main className="mx-auto grid w-full min-w-0 max-w-7xl gap-4 px-4 pb-12 sm:px-6">
      <PublicIntro path="/token-market/" />
      {!authed && requested === "selling" && params.has("share") && (
        <Alert status="accent">
          <div className="flex w-full flex-wrap items-center justify-between gap-2">
            <span>
              {w(
                "请用这张 Share 的所有者账号登录，继续设置接单时段。",
                "Sign in as the Share owner to set selling hours.",
              )}
            </span>
            <Button
              size="sm"
              className="h-9"
              variant="primary"
              onPress={() => window.dispatchEvent(new CustomEvent("router-open-login"))}
            >
              {w("登录并继续", "Sign in to continue")}
            </Button>
          </div>
        </Alert>
      )}
      {authed ? (
        <div className="border-b border-slate-200 pb-3">
          <div className="-m-1 min-w-0 max-w-full overflow-x-auto p-1">
            <SegmentedControl<View>
              value={view}
              ariaLabel={w("Token 市场", "Token Market")}
              items={items}
              onChange={(next) => {
                if (next !== view || usage.mode === "earnings") changeView(next);
              }}
            />
          </div>
        </div>
      ) : null}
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
        <Models
          data={catalog.data}
          selection={{ id: offer, select }}
          busy={catalog.loading}
          refresh={bump}
          low={low}
          user={authed ? session?.user?.id : undefined}
          openKeys={connect}
        />
      ) : view === "keys" && data ? (
        <Keys
          catalog={data}
          low={low}
          version={version}
          refresh={bump}
          openUsage={(keyId) => changeView("usage", { mode: "usage", keyId })}
        />
      ) : view === "selling" && usage.mode === "earnings" ? (
        <Orders
          mode="earnings"
          back={() => changeView("selling")}
          keyId=""
          receipt=""
          dismissReceipt={() => {}}
          version={version}
          refresh={bump}
        />
      ) : view === "selling" && data ? (
        <Selling
          catalog={data}
          version={version}
          refresh={bump}
          openEarnings={() => changeView("selling", { mode: "earnings" })}
        />
      ) : view === "manage" ? (
        <Manage initial={params.get("tab")} draft={draft} setDraft={setDraft} version={version} refresh={bump} />
      ) : view === "usage" ? (
        <Orders
          mode="usage"
          key={usageKey}
          keyId={usageKey}
          version={version}
          refresh={bump}
          receipt={usage.mode === "usage" ? (usage.receipt ?? "") : ""}
          dismissReceipt={() => changeView(view)}
        />
      ) : null}
      {connection && data ? (
        <ModelConnection
          offer={connection}
          catalog={data}
          close={() => connect(undefined)}
          manage={() => changeView("keys")}
        />
      ) : null}
    </main>
  );
}
