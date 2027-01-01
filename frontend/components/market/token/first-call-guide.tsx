"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Check, ChevronRight, X } from "lucide-react";
import { cn } from "@/lib/utils";
import { walletTopupHref } from "@/lib/market-wallet-money";
import { muted, useData, useWords, type KeyInfo } from "./common";
import { firstCall, keyHint, type Progress, type Step } from "./first-call";

// The preview is the only place the guide can learn about an individual pause.
export const PreviewRefusal = React.createContext<(reason?: string) => void>(() => {});

const STEPS: Step[] = ["key", "funds", "connect"];
const TRIAL_STEPS: Step[] = ["key", "connect", "funds"];

/** Whether this browser should still show the guide to this person. */
export function useFirstCall({
  user,
  low,
  trial,
  known,
  version,
}: {
  /** Undefined for a visitor, who starts at the first step. */
  user?: string;
  low: boolean;
  trial: boolean;
  /** The balance has been read, or cannot be. */
  known: boolean;
  version: number;
}) {
  const stored = "tokenswitch_token_market_first_call_v1:" + (user ?? "guest");
  const [over, setOver] = React.useState<boolean>();
  React.useEffect(() => {
    let seen = false;
    try {
      seen = window.localStorage.getItem(stored) === "done";
    } catch {
      // Without storage the guide is decided from the account alone.
    }
    setOver(seen);
  }, [stored]);
  const finish = React.useCallback(() => {
    setOver(true);
    try {
      window.localStorage.setItem(stored, "done");
    } catch {
      // It stays closed until the page is left.
    }
  }, [stored]);
  const keys = useData<{ items: KeyInfo[] }>(user && over === false ? "me/keys" : null, version, 30_000);
  const progress = user ? (keys.data ? firstCall(keys.data.items, low, trial) : undefined) : firstCall([], true);
  React.useEffect(() => {
    if (progress === null) finish();
  }, [progress, finish]);
  const shown = over === false && progress && (!user || known) ? progress : undefined;
  return { progress: shown, finish };
}

/** The way to a first call, until there was one. */
export function FirstCallGuide({
  progress: { done, current, key },
  guest,
  trial,
  close,
  connect,
  create,
}: {
  progress: Progress;
  guest: boolean;
  trial: boolean;
  close: () => void;
  connect: (key: KeyInfo) => void;
  create?: () => void;
}) {
  const w = useWords();
  const names: Record<Step, string> = {
    key: w("创建 Key", "Get a key"),
    funds: trial ? w("用完再充值", "Top up later") : w("充值", "Add funds"),
    connect: trial ? w("接入工具，先免费试", "Connect for free") : w("接入工具", "Connect a tool"),
  };
  const hints: Record<Step, string> = {
    key: keyHint(w, guest, trial),
    funds: w("余额至少 $0.10 才能调用，用多少扣多少。", "Calls need at least $0.10. You pay only for what you use."),
    connect: w("复制配置到 Claude Code、Codex 等工具，发出第一个请求。", "Copy the setup into Claude Code, Codex or another tool and send a first request."),
  };
  return (
    <section
      aria-label={w("首次调用", "First call")}
      className="relative grid min-w-0 gap-3 rounded-xl border border-slate-200 bg-white p-4 pr-12 shadow-sm lg:flex lg:items-center lg:gap-6 lg:px-5 lg:pr-14"
    >
      <ol className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 sm:gap-x-2 lg:max-w-[55%]">
        {(trial ? TRIAL_STEPS : STEPS).map((step, index) => {
          const ready = done.includes(step);
          const now = step === current;
          return (
            <li key={step} aria-current={now ? "step" : undefined} className="flex items-center gap-2">
              {index ? <ChevronRight aria-hidden className="hidden size-3.5 shrink-0 text-slate-400 sm:block" /> : null}
              <span
                aria-hidden
                className={cn(
                  "grid size-6 shrink-0 place-items-center rounded-full text-xs font-semibold tabular-nums",
                  ready ? "bg-emerald-100 text-emerald-800" : now ? "bg-sky-100 text-sky-800" : "bg-slate-100 text-slate-600",
                )}
              >
                {ready ? <Check className="size-3.5" /> : index + 1}
              </span>
              <span className={cn("whitespace-nowrap text-sm", now ? "font-semibold text-slate-900" : "text-slate-600")}>
                {names[step]}
                {ready ? <span className="sr-only">{w("，已完成", ", done")}</span> : null}
              </span>
            </li>
          );
        })}
      </ol>
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-4 gap-y-2 lg:justify-between lg:border-l lg:border-slate-200 lg:pl-6">
        <p className={cn(muted, "min-w-0")}>
          {trial && <strong className="block font-medium text-slate-900">{w("新用户可以先免费试 $0.10，不用充值", "New users can try $0.10 free. No top-up needed.")}</strong>}
          {hints[current]}
        </p>
        {current === "key" && create ? (
          <Button size="sm" variant="primary" className="h-9 shrink-0 rounded-lg px-4 outline-offset-[-2px]! focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onPress={create}>
            {w("创建 Key", "Create a key")}
          </Button>
        ) : current === "funds" ? (
          <a
            href={walletTopupHref("864000", "/token-market/?view=catalog")}
            className="inline-flex h-9 shrink-0 items-center rounded-lg border border-slate-300 bg-white px-4 text-sm font-medium text-slate-900 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring active:bg-slate-100"
          >
            {w("去充值", "Add funds")}
          </a>
        ) : current === "connect" && key ? (
          <Button size="sm" variant="primary" className="h-9 shrink-0 px-4" onPress={() => connect(key)}>
            {w("查看接入方法", "Show the setup")}
          </Button>
        ) : null}
      </div>
      <button
        type="button"
        aria-label={w("不再显示", "Do not show again")}
        title={w("不再显示", "Do not show again")}
        className="absolute right-2 top-2 grid size-9 place-items-center rounded-lg text-slate-600 transition-colors hover:bg-slate-100 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring lg:top-1/2 lg:-translate-y-1/2"
        onClick={close}
      >
        <X aria-hidden className="size-4" />
      </button>
    </section>
  );
}
