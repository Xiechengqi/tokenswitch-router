"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";
import { daily, useClock, useNow } from "./daily/common";
import { DAY, duration, remaining } from "./daily/model";
import { api, Dialog, field, money, useAction, useWords } from "./token/common";
import { modelName } from "./token/model-groups";
import { names } from "./token/order-text";

const problems = ["unavailable", "slow", "model", "usage", "other"] as const;
export type Problem = (typeof problems)[number];
type Counts = { input: number; output: number };
const seconds = (ms: number) => (ms / 1000).toFixed(ms < 1000 ? 2 : 1);
const count = (n?: number | null) => n?.toLocaleString("en-US") ?? "—";
const counts = (c: Counts) => ({ input: count(c.input), output: count(c.output) });
export type Feedback = {
  problem?: Problem;
  reason: string;
  response?: "waiting" | "declined" | "manual" | "withdrawn" | "refund" | "timeout";
  deadlineMs?: number;
  reply?: string;
  reviewNote?: string;
  note?: string | null;
  resolution?: string | null;
  facts?: {
    amountUnits?: string;
    requests?: number;
    failed?: number;
    errors?: { code: number; count: number }[];
    models?: string[];
    downSeconds?: number;
    autoRefundUnits?: string;
    firstMs?: number;
    totalMs?: number;
    status?: string;
    reason?: string;
    reported?: Counts;
    router?: Counts;
  };
};

export function ClaimFields({ problem, choose, reason, edit }: {
  problem: Problem; choose: (value: Problem) => void; reason: string; edit: (value: string) => void;
}) {
  const { t } = useLocaleText();
  return <>
    <label className="grid min-w-0 gap-1.5">
      {t("market.claim.problem")}
      <select className={field} value={problem} onChange={e => choose(e.target.value as Problem)}>
        {problems.map(key => <option key={key} value={key}>{t(`market.claim.${key}`)}</option>)}
      </select>
    </label>
    <label className="grid min-w-0 gap-1.5">
      {t(problem === "other" ? "market.claim.required" : "market.claim.optional")}
      <textarea className={field + " min-h-24 py-2"} maxLength={1000} value={reason} onChange={e => edit(e.target.value)} />
    </label>
    <p className="text-sm text-amber-900">{t("market.claim.privacy")}</p>
    <p className="text-xs leading-5 text-slate-600">{t("market.claim.terms")}</p>
  </>;
}

export function ClaimStatus({ claim: c, fallback }: { claim: Feedback; fallback?: string }) {
  const { t } = useLocaleText();
  const amount = c.facts?.amountUnits;
  if (c.response === "withdrawn") return t("market.claim.withdrawn");
  if (c.resolution === "refund" || c.resolution === "refunded")
    return amount ? t("market.claim.refunded", { amount: money(amount) }) : fallback;
  if (c.resolution === "reject" || c.resolution === "dismissed")
    return [t("market.claim.reject"), c.note || c.reviewNote].filter(Boolean).join(" · ");
  if (c.resolution) return fallback;
  if (c.response === "manual") return t("market.claim.owner");
  if (c.response === "declined") return [t("market.claim.declined"), c.reply, t("market.claim.owner")].join(" · ");
  return c.deadlineMs ? <Countdown deadline={c.deadlineMs} /> : fallback;
}

function Countdown({ deadline }: { deadline: number }) {
  const { t } = useLocaleText();
  const w = useWords();
  const ms = deadline - useNow();
  return ms <= 0 ? t("market.claim.expired") :
    [t("market.claim.waiting"), t("market.claim.time", { time: remaining(ms, w) })].join(" · ");
}

export function ClaimPolicy({ claim }: { claim: Feedback }) {
  const { t } = useLocaleText();
  if (claim.resolution || !["waiting", "manual"].includes(claim.response ?? "")) return null;
  return <span className="block text-xs leading-5 text-slate-700">
    {t(claim.response === "manual" ? "market.claim.manualPolicy" : "market.claim.policy")}
  </span>;
}

/** The same frozen evidence in the queue, on the listing and when deciding. */
export function ClaimRecord({ claim: c }: { claim: Feedback }) {
  const { t } = useLocaleText();
  const w = useWords();
  const f = c.facts;
  const end = f?.reason || f?.status;
  const facts = f && [
    f.requests === 0 ? w("当天没有调用", "No requests that day")
      : f.requests != null && t("market.claim.requests", { total: f.requests, failed: f.failed ?? 0 }),
    f.errors?.map(e => `${e.code} × ${e.count}`).join(", "),
    !!f.downSeconds && t("market.claim.down", { time: duration(f.downSeconds * 1000, w) }),
    !!Number(f.autoRefundUnits) && t("market.claim.automatic", { amount: money(f.autoRefundUnits) }),
    f.models?.length ? t("market.claim.actual", { models: f.models.map(modelName).join(", ") }) : null,
    end && t("market.claim.end", { reason: names(w)[end] ?? end }),
    f.reported && t("market.claim.reported", counts(f.reported)),
    f.router && t("market.claim.router", counts(f.router)),
    f.firstMs != null && t(f.requests != null ? "market.claim.median" : "market.claim.first", { seconds: seconds(f.firstMs) }),
    f.totalMs != null && t("market.claim.total", { seconds: seconds(f.totalMs) }),
    f.status && f.amountUnits && t("market.claim.paid", { amount: money(f.amountUnits) }),
  ].filter(Boolean).join(" · ");
  return <span className="grid min-w-0 gap-0.5 text-sm leading-5 text-slate-800 [overflow-wrap:anywhere]">
    <span className="font-medium">
      {t(`market.claim.${c.problem ?? "other"}`)}
      {c.response === "declined" || c.response === "manual" ?
        <span className="ml-2 text-amber-800">{t(`market.claim.${c.response}`)}</span> : null}
    </span>
    {c.reason && <span>{t("market.claim.buyer")} · {c.reason}</span>}
    {c.reply && <span>{t("market.claim.seller")} · {c.reply}</span>}
    {facts && <span className="text-xs leading-5 tabular-nums text-slate-600">{facts}</span>}
  </span>;
}

type SellerItem = Feedback & {
  id: string; day: number; deadlineMs: number; share?: string; buyerEmail?: string; model?: string; amountUnits: string;
};
export type ClaimFeed = { items: SellerItem[] };

export function SellerClaims({ items, market, refresh }: {
  items?: SellerItem[]; market: "share" | "token"; refresh: () => void;
}) {
  const { t } = useLocaleText();
  const clock = useClock();
  const now = useNow();
  const [selected, select] = React.useState<SellerItem>();
  const [reason, edit] = React.useState("");
  const { busy, error, run } = useAction();
  const target = typeof window === "undefined" ? null : new URLSearchParams(window.location.search).get("claim");
  const place = React.useRef<HTMLLIElement>(null);
  const found = items?.some(c => c.id === target);
  React.useEffect(() => {
    if (found) place.current?.scrollIntoView({ block: "center" });
  }, [found, target]);
  if (!items?.length) return null;
  const send = (id: string, action: "refund" | "decline") => run(async () => {
    await (market === "token" ? api : daily)("me/claims/" + encodeURIComponent(id), "POST",
      { action, reason: action === "decline" ? reason.trim() : "" });
    select(undefined);
    refresh();
  });
  return <section className="grid min-w-0 gap-2" aria-labelledby="seller-feedback">
    <h3 id="seller-feedback" className="text-xs font-semibold uppercase tracking-wide text-amber-700">
      {t("market.claim.feedback")}<span className="ml-1.5 tabular-nums text-amber-600">{items.length}</span>
    </h3>
    <ul className="grid min-w-0 gap-2">
      {items.map(c => <li key={c.id} ref={c.id === target ? place : undefined}
        className={cn("flex min-w-0 scroll-mt-24 flex-wrap items-center gap-3 rounded-xl border border-amber-300 bg-amber-50 p-4",
          c.id === target && "ring-2 ring-inset ring-amber-600")}>
        <div className="grid min-w-0 flex-1 basis-80 gap-1 [overflow-wrap:anywhere]">
          <span className="text-sm font-semibold text-slate-900">
            {market === "share" ? c.share ?? "Share" : [modelName(c.model ?? ""), c.id].join(" · ")} · {clock.day(c.day * DAY)}
          </span>
          <span className="text-xs leading-5 text-amber-900">
            {market === "share" ? c.buyerEmail : t("market.claim.buyer")} · <ClaimStatus claim={c} />
          </span>
          <ClaimRecord claim={c} />
        </div>
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="primary" className="h-9" isDisabled={busy || c.deadlineMs <= now}
            onPress={() => void send(c.id, "refund")}>{t("market.claim.refund", { amount: money(c.amountUnits) })}</Button>
          <Button size="sm" variant="outline" className="h-9" isDisabled={busy || c.deadlineMs <= now}
            onPress={() => { edit(""); select(c); }}>{t("market.claim.decline")}</Button>
        </div>
      </li>)}
    </ul>
    {error && !selected && <Alert status="danger">{error}</Alert>}
    {selected && <Dialog title={t("market.claim.decline")} close={() => { if (!busy) select(undefined); }}
      footer={<Button variant="primary" className="h-11" isDisabled={busy || [...reason.trim()].length < 5}
        onPress={() => void send(selected.id, "decline")}>{t("market.claim.send")}</Button>}>
      <ClaimRecord claim={selected} />
      <label className="grid min-w-0 gap-2">{t("market.claim.reply")}
        <textarea className={field + " min-h-24 py-2"} maxLength={1000} value={reason} onChange={e => edit(e.target.value)} />
      </label>
      {error && <Alert status="danger">{error}</Alert>}
    </Dialog>}
  </section>;
}
