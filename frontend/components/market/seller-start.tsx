"use client";

import * as React from "react";
import Link from "next/link";
import { Alert, Button } from "@heroui/react";
import { Check, ExternalLink } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useClientConsole } from "@/components/dashboard/client-console";
import { clientTunnelDisplayUrl } from "@/components/dashboard/share-dashboard-utils";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { getClientSellerSummary, type ClientSellerSummary } from "@/lib/client-seller-summary";
import { DASHBOARD_CLIENTS_PATH } from "@/lib/dashboard-nav";
import { formatDateTime, formatRelativeTime } from "@/lib/utils";
import { getCommissionPolicy } from "@/lib/wallet-policy-api";
import { sellerStartState, type SellerActivity, type SellerMarket } from "./seller-start-state";
import { CopyValue, heading, useWords } from "./token/common";

type Options = SellerActivity & {
  enabled: boolean;
  version?: number;
  refreshShares?: () => void;
  onList?: () => void;
  commissionBps?: number;
};

export function useSellerStart(market: SellerMarket, options: Options) {
  const { session } = useAuth();
  const { t } = useLocaleText();
  const w = useWords();
  const { enabled, version, refreshShares, hasShares } = options;
  const [summary, setSummary] = React.useState<ClientSellerSummary>();
  const [failed, setFailed] = React.useState(false);
  const { start, hasSales } = sellerStartState(market, session, summary, options);
  const read = enabled && !!session?.authenticated && !hasSales &&
    (!summary ? market !== "share" || !hasShares : !!start);

  React.useEffect(() => {
    if (!read) return;
    const controller = new AbortController();
    let busy = false;
    const load = async () => {
      if (document.hidden || busy) return;
      busy = true;
      try {
        const next = await getClientSellerSummary(controller.signal);
        if (controller.signal.aborted) return;
        setSummary(next);
        setFailed(false);
        // A new Share may arrive between the market's much slower inventory polls.
        if (next.shareCount && !hasShares) refreshShares?.();
      } catch (error) {
        if (controller.signal.aborted) return;
        if (error instanceof ApiError && [401, 403].includes(error.status)) setSummary(undefined);
        setFailed(true);
      } finally {
        busy = false;
      }
    };
    void load();
    const timer = window.setInterval(load, 10_000);
    document.addEventListener("visibilitychange", load);
    return () => {
      controller.abort();
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", load);
    };
  }, [read, version, hasShares, refreshShares]);

  const guide = !enabled ? null : start ? (
    <SellerStart start={start} onList={options.onList} commissionBps={options.commissionBps} />
  ) : read && !summary ? (
    failed ? <Alert status="danger">{w("暂时读不到挂售进度，正在重试。", "Can't load your selling progress. Retrying…")}</Alert>
      : <p role="status" className="text-sm text-slate-600">{t("common.loading")}</p>
  ) : null;
  return { guide, hasSales };
}

type Start = NonNullable<ReturnType<typeof sellerStartState>["start"]>;

function SellerStart({ start, onList, commissionBps }: { start: Start; onList?: () => void; commissionBps?: number }) {
  const { market, steps, current, command, offline, clients, pendingClients } = start;
  const { t, locale } = useLocaleText();
  const w = useWords();
  const { openConsole } = useClientConsole();
  const [rate, setRate] = React.useState<number>();
  React.useEffect(() => {
    if (commissionBps !== undefined) return;
    let live = true;
    void getCommissionPolicy().then(({ current }) => {
      if (live) setRate(current.rateBps);
    }).catch(() => {});
    return () => { live = false; };
  }, [commissionBps]);
  const bps = commissionBps ?? rate;
  const fee = bps === undefined ? "" : w(`，服务费 ${bps / 100}%`, ` · ${bps / 100}% service fee`);
  const price = market === "client" ? w("按月出租 Client", "Rent out a Client by the month")
    : market === "token" ? w("按实际用量卖 Token", "Sell tokens by usage")
    : w("按天卖 Share 额度", "Sell daily Share quota");
  const titles = {
    install: pendingClients.length ? w("登录 Client，确认是你的", "Sign in to the Client to confirm it's yours")
      : offline ? w("你的 Client 离线", "Your Client is offline") : w("安装 Client", "Install a Client"),
    share: w("在 Client 里登录账号并建 Share", "Sign in to your account on the Client and create a Share"),
    price: market === "client" ? w("定价挂售", "Set a price and list") : w("回到这里定价", "Come back here to set your price"),
  };

  function action() {
    if (steps[current] === "price") return (
      <Button size="sm" variant="primary" className="h-9 justify-self-start" onPress={onList}>
        {w("选择 Client", "Choose a Client")}
      </Button>
    );
    if (steps[current] === "share") return (
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {clients.slice(0, 3).map(({ id, name, url }) => (
          <Button key={id} size="sm" variant="primary" className="h-9 max-w-full"
            onPress={() => openConsole({ clientId: id, kind: "console", title: name, url: clientTunnelDisplayUrl(url) })}>
            <ExternalLink aria-hidden className="size-4 shrink-0" />
            {w("打开 Client", "Open Client")} <span className="truncate">{name}</span>
          </Button>
        ))}
        {!clients.length && <span>{w("已出租的 Client 由租客管理。", "Tenants manage rented Clients.")}</span>}
        {(!clients.length || clients.length > 3) && (
          <Link className="inline-flex h-9 items-center text-xs font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]"
            href={DASHBOARD_CLIENTS_PATH + "?tab=mine&view=client"}>
            {w("查看全部", "View all")}
          </Link>
        )}
      </div>
    );
    if (offline) return <p className="text-slate-600">{w("启动 Client 或检查主机网络，连上后这里会自动更新。", "Start the Client or check the host’s network. This page updates when it reconnects.")}</p>;
    const install = command && (
      <div className="grid min-w-0 gap-2">
        <p className="text-xs leading-5 text-slate-600">{t("dashboard.installClientHint")}</p>
        <CopyValue hideLabel label={t("dashboard.installClientCommandLabel")} value={command} />
      </div>
    );
    if (pendingClients.length) return (
      <>
        <p className="text-sm leading-5 text-slate-700">
          {w("已装好，登录一次就归到你名下。不是你装的就不要登录。", "Installed. Sign in once and it's yours. If you didn't install it, don't sign in.")}
        </p>
        <ul className="grid min-w-0 gap-2">
          {pendingClients.map(({ name, url, createdAt }) => (
            <li key={url} className="flex min-w-0 flex-wrap items-center gap-2">
              <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
                <span className="font-medium text-slate-900 [overflow-wrap:anywhere]">{name}</span>
                <time dateTime={new Date(createdAt).toISOString()} title={formatDateTime(createdAt, locale)} className="text-xs text-slate-600">
                  {formatRelativeTime(createdAt, locale)}
                </time>
              </div>
              <a href={url} target="_blank" rel="noopener noreferrer"
                aria-label={w(`打开 Client ${name}（新标签页）`, `Open Client ${name} in a new tab`)}
                className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg border border-slate-300 bg-white px-3 text-sm font-medium text-slate-900 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring active:bg-slate-100">
                <ExternalLink aria-hidden className="size-4" />
                {w("打开 Client", "Open Client")}
              </a>
            </li>
          ))}
        </ul>
        {install && (
          <details className="min-w-0">
            <summary className="h-9 cursor-pointer content-center rounded text-xs text-slate-600 hover:text-slate-900 focus-visible:outline-offset-[-2px]">
              {w("要装另一台", "Install on another host")}
            </summary>
            {install}
          </details>
        )}
      </>
    );
    return install || (
      <Button size="sm" variant="primary" className="h-9 justify-self-start" onPress={() => window.dispatchEvent(new Event("router-open-login"))}>
        {w("登录后开始", "Sign in to start")}
      </Button>
    );
  }

  return (
    <section aria-labelledby="seller-start" className="grid min-w-0 gap-3 rounded-xl border border-input bg-white p-4 text-sm shadow-sm [&_.button]:!outline-offset-[-2px]">
      <h3 id="seller-start" className={heading}>{w("开始挂售", "Start selling")}</h3>
      <ol className="grid min-w-0 gap-4" aria-live="polite">
        {steps.map((step, index) => (
          <li key={step} aria-current={index === current ? "step" : undefined} className="flex min-w-0 items-start gap-2.5">
            <span className="grid size-6 shrink-0 place-items-center rounded-full bg-slate-100 text-xs font-semibold text-slate-700">
              {index < current ? <Check className="size-4 text-emerald-700" aria-label={w("已完成", "Done")} /> : index + 1}
            </span>
            <div className="grid min-w-0 flex-1 gap-2">
              <p className={index === current ? "font-semibold leading-6 text-slate-900" : "leading-6 text-slate-600"}>
                {titles[step]}
                {step === "price" && <span className="ml-2 inline-block text-xs font-normal text-slate-600">{price}{fee}</span>}
              </p>
              {index === current && action()}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}
