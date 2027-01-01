"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { CirclePlay, RotateCcw, Square } from "lucide-react";
import { authFetch, readAuthState } from "@/lib/auth";
import {
  field,
  LowBalance,
  money,
  muted,
  providerName,
  Risk,
  tab,
  useAction,
  useData,
  useWords,
  type Ledger,
  type Model,
  type Spend,
} from "./common";
import { sampleRequest } from "./endpoints";
import { offerStatus } from "./model-groups";
import { PreviewRefusal } from "./first-call-guide";
import { readPreview, unavailableText } from "./preview";
import { hasTrial, spendShowsBalanceWarning } from "./spend-copy";

export function useThirdPartyNote() {
  return useWords()(
    "请求由其他用户的设备转发，对方技术上可以看到并保留内容。平台不向卖家提供你的账号和 IP，卖家只能看到国家或地区。",
    "Requests pass through devices run by other users, who could read and keep the content. They see your country or region, but not your account or IP address.",
  );
}

export function KeyConsent({ consent, agree, busy }: { consent: boolean; agree: (checked: boolean) => void; busy: boolean }) {
  const w = useWords();
  const thirdParty = useThirdPartyNote();
  return (
    <div className="mr-auto flex min-h-11 min-w-0 items-center gap-1">
      <label className="flex cursor-pointer items-start gap-2 text-xs leading-5 text-slate-700">
        <input
          className="mt-0.5 size-4 shrink-0"
          type="checkbox"
          checked={consent}
          disabled={busy}
          onChange={(e) => agree(e.target.checked)}
        />
        <span>
          {w("同意由第三方卖家处理，付费请求从钱包扣款。", "I accept third-party processing and wallet charges for paid requests.")}
          <span className="block font-medium text-amber-800">
            {w("请勿发送敏感信息。", "Do not send sensitive data.")}
          </span>
        </span>
      </label>
      <InfoHint label={w("第三方处理说明", "About third-party processing")}>{thirdParty}</InfoHint>
    </div>
  );
}

function ThirdPartyRisk() {
  const w = useWords();
  return (
    <Risk more={useThirdPartyNote()}>
      {w(
        "请求由第三方卖家处理，请勿发送敏感信息。",
        "Third-party sellers process requests. Do not send sensitive data.",
      )}
    </Risk>
  );
}

type PurchaseState = { status: string; orderId?: string; accepted?: boolean };

async function queryIntent(nonce: string, action: "lookup" | "cancel") {
  const r = await authFetch(
    "/v1/token-market/me/intents/" + action,
    { method: "POST", headers: { "Idempotency-Key": nonce }, cache: "no-store" },
    readAuthState(),
  );
  if (!r.ok) throw Error("HTTP " + r.status);
  return (await r.json()) as PurchaseState;
}
export function Recovery({ nonce, clear, onSettled }: { nonce: string; clear: () => void; onSettled?: () => void }) {
  const w = useWords();
  const [state, setState] = React.useState<PurchaseState>();
  const check = useAction();
  React.useEffect(() => {
    if (state?.status === "stopped" && !state.orderId) onSettled?.();
  }, [state, onSettled]);
  React.useEffect(() => {
    if (!onSettled) return;
    let current = true;
    const poll = () =>
      queryIntent(nonce, "lookup")
        .then((s) => {
          if (current)
            setState((old) => (old && !["unknown", "active", "awaiting_usage"].includes(old.status) ? old : s));
        })
        .catch(() => {});
    void poll();
    const timer = window.setInterval(() => {
      if (!document.hidden) void poll();
    }, 5000);
    return () => {
      current = false;
      window.clearInterval(timer);
    };
  }, [nonce, onSettled]);
  const active = !!onSettled && (!state || ["unknown", "active"].includes(state.status));
  return (
    <div className="grid gap-2 rounded-xl border border-slate-300 bg-white p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="mr-auto">
          {state?.status === "stopped" ? w("上次请求已停止", "Request stopped") : w("上次体验", "Last preview")}
        </span>
        {active ? (
          <Button
            variant="outline"
            className="h-9"
            isDisabled={check.busy}
            onPress={() => check.run(async () => setState(await queryIntent(nonce, "lookup")))}
          >
            {w("查询状态", "Check status")}
          </Button>
        ) : null}
        {active ? (
          <Button
            variant="outline"
            className="h-9"
            isDisabled={check.busy}
            onPress={() => check.run(async () => setState(await queryIntent(nonce, "cancel")))}
          >
            {w("停止请求", "Stop request")}
          </Button>
        ) : (
          <Button variant="outline" className="h-9" onPress={clear}>
            {w("关闭记录", "Dismiss")}
          </Button>
        )}
      </div>
      {state?.orderId ? <Receipt order={state.orderId} onSettled={onSettled} /> : null}
      {check.error ? <Alert status="warning">{check.error}</Alert> : null}
    </div>
  );
}
/** A request in the browser. Closing the drawer keeps it recoverable. */
export function TrialPane({
  m,
  open,
  user,
  low,
  spend,
  prompt,
  setPrompt,
  intent,
  remember,
  recovery,
  onBusy,
  onSettled,
}: {
  m: Model;
  /** Whether the market takes requests. */
  open: boolean;
  /** Undefined for a visitor. */
  user?: string;
  low: boolean;
  spend?: Spend;
  prompt: string;
  setPrompt: (text: string) => void;
  intent: string;
  remember: (id: string, expected?: string) => void;
  /** The state of a request that has no receipt here, such as one from an earlier visit. */
  recovery: React.ReactNode;
  onBusy: (busy: boolean) => void;
  onSettled: () => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const { reportRefusal, pauseReason } = React.useContext(PreviewRefusal);
  const [output, show] = React.useState("");
  const [order, setOrder] = React.useState("");
  const [stopping, setStopping] = React.useState(false);
  const [notice, notify] = React.useState("");
  const { run, busy, error, clear } = useAction();
  const stop = useAction();
  const status = offerStatus(m, open);
  const free = hasTrial(spend);
  React.useEffect(() => {
    onBusy(busy);
    return () => onBusy(false);
  }, [busy, onBusy]);
  const settled = React.useCallback(() => {
    if (!intent) return;
    remember("", intent);
    onSettled();
  }, [intent, remember, onSettled]);
  const reset = () => {
    show("");
    setOrder("");
    setStopping(false);
    notify("");
    clear();
    stop.clear();
  };
  const generate = () =>
    run(async () => {
      const nonce = crypto.randomUUID();
      reset();
      remember(nonce);
      const r = await authFetch(
        "/v1/token-market/me/try?" +
          new URLSearchParams({ supplier: m.supplier, api: m.api ?? "responses", model: m.model, stream: "true" }),
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Token-Market-Consent": free ? "trial" : "paid",
            "Idempotency-Key": nonce,
            "X-Token-Market-Quote": m.quote ?? "",
          },
          body: JSON.stringify(sampleRequest(m.api ?? "responses", m.model, prompt)),
        },
        readAuthState(),
      );
      const id = r.headers.get("x-tokenswitch-order-id") || "";
      setOrder(id);
      reportRefusal();
      if (!id && r.status >= 400 && r.status < 500) remember("", nonce);
      if (r.status === 409 && !id)
        throw Error(w("报价或请求状态已变化，请核对价格后重试。", "The quote changed. Check the price and try again."));
      if (!r.ok || !r.body) {
        const error = await r.json().catch(() => ({}));
        if (!id && error.code === "model_temporarily_unavailable") remember("", nonce);
        if (!id && (error.code === "token_market_buyer_paused" || error.details?.reason === "market_closed")) {
          const reason = error.code === "token_market_buyer_paused" ? error.code : "market_closed";
          reportRefusal(reason);
          return;
        }
        throw new Error(
          r.status === 402
            ? error.details?.trial && error.message ? error.message : w("余额不足，至少需要 $0.10", "At least $0.10 is required")
            : r.status === 503
              ? unavailableText(
                  w, m.model, error.details?.reason, error.details?.retryAfterSeconds, error.details?.limited,
                  providerName(m.supplier, w),
                )
              : error.message || w("请求失败", "Request failed"),
        );
      }
      if (r.status === 202) {
        const state = await queryIntent(nonce, "lookup");
        setOrder(state.orderId ?? id);
        return;
      }
      const done = await readPreview(r.body, show, m.api);
      if (done === "truncated")
        notify(free ? w("输出达到长度上限，本次免费。", "Output limit reached. This call was free.") : w("输出达到长度上限，按实际用量收费。", "The output limit was reached. Actual usage is charged."));
      if (!done)
        notify(w("回答未完整返回，费用以下方订单为准。", "The answer is incomplete. See the order for the charge."));
    });
  if (!user)
    return (
      <div className="grid justify-items-center gap-3 rounded-xl border border-dashed border-slate-300 px-4 py-10 text-center">
        <p className="text-sm text-slate-600">
          {w("登录后可直接在网页里试用这个模型。", "Sign in to try this model in your browser.")}
        </p>
        <Button
          className="h-11"
          variant="primary"
          onPress={() => window.dispatchEvent(new CustomEvent("router-open-login"))}
        >
          {w("登录并体验", "Sign in to try")}
        </Button>
      </div>
    );
  const reason = pauseReason ?? {
    paused: t("market.token.closedNotice"),
    unpriced: w("当前供应商暂无报价，请稍后再试。", "No quote from this supplier. Try again later."),
    busy: w("当前供应商繁忙，可换一家或稍后重试。", "This supplier is busy. Pick another or try again later."),
    offline: w("当前供应商暂无在线供给，可换一家。", "This supplier has no online capacity. Pick another."),
    ready: free && !m.trialAvailable ? w("这里暂时不能免费试用，请换一家或换个接口。", "Free trial unavailable here. Try another supplier or API.") : "",
  }[status];
  const finished = !busy && !!order;
  // An unfinished request comes first: sending another could pay twice.
  const waiting = !busy && !order && !!intent;
  return (
    <div className="grid min-w-0 gap-3">
      {!busy && !order ? recovery : null}
      {waiting ? (
        <p role="status" className={muted}>
          {w("这次请求还没有结果，请勿重复发送。", "This request has no result yet. Do not resend it.")}
        </p>
      ) : (
        <>
          <ThirdPartyRisk />
          {!pauseReason && (free || spendShowsBalanceWarning(spend)) && !busy && !finished ? <LowBalance spend={spend} /> : null}
          <textarea
            className={field + " min-h-28 py-2 leading-6"}
            value={prompt}
            disabled={busy || finished}
            aria-label={w("测试内容", "Test message")}
            placeholder={w("输入测试内容", "Enter a test message")}
            onChange={(e) => setPrompt(e.target.value)}
          />
          {!prompt && !busy && !finished ? (
            <div role="group" aria-label={w("示例", "Examples")} className="flex flex-wrap gap-1">
              {[
                w("用三句话解释什么是缓存命中", "Explain a cache hit in three sentences"),
                w("写一个 Python 快速排序", "Write quicksort in Python"),
                w("把“明天上午十点开会”翻译成英文", "Translate “See you tomorrow at ten” into French"),
              ].map((text) => (
                <button key={text} type="button" className={tab(false)} onClick={() => setPrompt(text)}>
                  {text}
                </button>
              ))}
            </div>
          ) : null}
          {reason && !busy && !finished ? (
            <p role="status" className="text-xs leading-5 text-amber-800">
              {reason}
            </p>
          ) : null}
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
            {busy ? (
              <Button
                className="h-11"
                variant="outline"
                isDisabled={!intent || stopping || stop.busy}
                onPress={() =>
                  stop.run(async () => {
                    const result = await queryIntent(intent, "cancel");
                    if (result.orderId) setOrder(result.orderId);
                    setStopping(!!result.accepted);
                    notify(
                      result.accepted
                        ? w("已受理停止请求。", "Stop accepted.")
                        : w("请求已结束或正在核验，请查看订单。", "Already finished or verifying. Check the receipt."),
                    );
                  })
                }
              >
                <Square className="size-4" />
                {stopping ? w("正在停止…", "Stopping…") : w("停止请求", "Stop request")}
              </Button>
            ) : finished ? (
              intent ? null : (
                <Button className="h-11" variant="outline" onPress={reset}>
                  <RotateCcw className="size-4" />
                  {w("再试一次", "Try again")}
                </Button>
              )
            ) : (
              <Button
                className="h-11"
                variant="primary"
                isDisabled={!prompt.trim() || low || !!reason}
                onPress={generate}
              >
                <CirclePlay className="size-4" />
                {free ? w("同意并免费试用", "Accept and try free") : w("同意并付费体验", "Accept and send paid request")}
              </Button>
            )}
            {busy && !stopping ? (
              <p role="status" className="text-sm text-slate-700">
                {output
                  ? w("正在生成回复…", "Generating a response…")
                  : w("正在等待模型回复…", "Waiting for the model…")}
              </p>
            ) : !busy && !finished ? (
              <p className={"min-w-0 flex-1 basis-48 " + muted}>
                {free ? w("用试用额度，不扣余额。", "Uses your free trial. No wallet charge.") : w("按实际用量收费，主动停止最多 $0.10。", "You pay for actual usage. A stop costs at most $0.10.")}
              </p>
            ) : null}
          </div>
        </>
      )}
      {output ? (
        <section className="grid min-w-0 gap-1.5" aria-label={w("模型回复", "Response")}>
          <p className={muted}>{providerName(m.supplier, w) + w(" 的回复", " replied")}</p>
          <pre className="whitespace-pre-wrap break-words rounded-xl border border-slate-300 bg-slate-50 p-3 font-sans text-sm leading-6 text-slate-900">
            {output}
          </pre>
        </section>
      ) : null}
      {notice ? <Alert status="warning">{notice}</Alert> : null}
      {order && !busy ? <Receipt key={order} order={order} onSettled={settled} /> : null}
      {error || stop.error ? <Alert status="danger">{error || stop.error}</Alert> : null}
    </div>
  );
}

function Receipt({ order, onSettled }: { order: string; onSettled?: () => void }) {
  const w = useWords();
  const [revision, reload] = React.useReducer((n) => n + 1, 0);
  const result = useData<Ledger>("me/orders?id=" + encodeURIComponent(order), revision);
  const item = result.data?.items.find((o) => o.id === order);
  React.useEffect(() => {
    if (item?.settledMs) onSettled?.();
  }, [item?.settledMs, onSettled]);
  // A late usage report may take up to five minutes. Never call /try
  // again to obtain a missing receipt.
  React.useEffect(() => {
    if (result.loading || item?.settledMs || revision >= 62) return;
    const timer = window.setTimeout(reload, 5000);
    return () => window.clearTimeout(timer);
  }, [revision, result.loading, item?.settledMs]);
  return (
    <div
      className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-slate-300 bg-white px-3 py-2.5"
      role="status"
    >
      {item?.settledMs ? (
        <span className="text-sm text-slate-600">
          {item.trialValueUnits != null ? w("试用 · 实付", "Trial · Paid") : w("本次实付", "Paid")}{" "}
          <b className="text-base font-semibold tabular-nums text-slate-900">{money(item.paidUnits)}</b>
        </span>
      ) : (
        <span className="text-sm text-slate-600">
          {result.error || revision >= 62
            ? w("请在订单中核对结算结果", "Check the order for settlement")
            : w("正在核对用量与费用…", "Checking the final charge…")}
        </span>
      )}
      <a
        className="text-xs text-sky-800 underline"
        href={"/token-market/?view=usage&order=" + encodeURIComponent(order)}
      >
        {w("查看订单", "View order")}
      </a>
    </div>
  );
}
