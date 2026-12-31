"use client";

/* Hallmark · component: wallet transfer · genre: modern-minimal · theme: existing Router system
 * states: default · hover · focus · active · disabled · loading · error · success
 * pre-emit critique: P4 H5 E4 S5 R5 V4
 */
import { MoneyError, useMoneyErrorText } from "@/components/wallet/money-error";
import * as React from "react";
import { Button } from "@heroui/react";
import { ArrowRightLeft, Loader2 } from "lucide-react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { SpendWarning } from "@/components/wallet/upcoming-charges";
import { TokenReserveNote } from "@/components/wallet/token-reserve-note";
import { readAuthState } from "@/lib/auth";
import { ledgerTime } from "@/lib/wallet-ledger";
import {
  formatWalletUnits,
  parseNonNegativeUsdMinor,
} from "@/lib/market-wallet-money";
import { WALLET_INPUT } from "@/components/market/wallet-primitives";
import {
  checkWalletTransfer,
  confirmWalletTransfer,
  getTransferCapacity,
  pendingTransferQuote,
  quoteWalletTransfer,
  type TransferCapacity,
  type TransferQuote,
  type TransferResolution,
} from "@/lib/wallet-policy-api";

type Check = { id: string; mode: "auto" | "manual" | "stalled" };

export function WalletTransferPanel({
  actor,
  onTransferred,
  walletVersion,
  embedded = false,
  onBusyChange,
  inlineConfirmation = false,
  initialRecipient = "",
  initialAmount = "",
}: {
  actor: string;
  onTransferred: () => Promise<void>;
  walletVersion: number;
  embedded?: boolean;
  onBusyChange?: (busy: boolean) => void;
  inlineConfirmation?: boolean;
  /** Prefill for "send back" from a received transfer. */
  initialRecipient?: string;
  initialAmount?: string;
}) {
  const { t, locale } = useLocaleText();
  const errorText = useMoneyErrorText();
  const [capacity, setCapacity] = React.useState<TransferCapacity | null>(null);
  const [recipient, setRecipient] = React.useState(initialRecipient);
  const [amount, setAmount] = React.useState(initialAmount);
  const [all, setAll] = React.useState(false);
  const [quote, setQuote] = React.useState<TransferQuote | null>(null);
  const [busy, setBusy] = React.useState("");
  const [error, setError] = React.useState("");
  const [result, setResult] = React.useState<TransferResolution | null>(null);
  const [check, setCheck] = React.useState<Check | null>(() => {
    const id = pendingTransferQuote(actor);
    return id ? { id, mode: "auto" } : null;
  });
  const [now, setNow] = React.useState(Date.now());
  const [reload, setReload] = React.useState(0);
  const dialog = React.useRef<HTMLDialogElement>(null);
  const inlineRegion = React.useRef<HTMLElement>(null);
  const reviewForm = React.useRef<HTMLFormElement>(null);
  const inlineWasOpen = React.useRef(false);
  const statusRef = React.useRef<HTMLParagraphElement>(null);
  const lifetime = React.useRef<AbortController | null>(null);
  // Storage can switch accounts before this panel unmounts. Signing in again to
  // the same account must not leave it stuck, so only the email counts here.
  const [email] = React.useState(() => readAuthState().email);
  const current = React.useCallback(() =>
    lifetime.current?.signal.aborted === false && email === readAuthState().email, [email]);
  const busyRef = React.useRef(false);
  const keyRef = React.useRef("");
  const amountMinor = parseNonNegativeUsdMinor(amount);
  const amountId = React.useId();
  const available = capacity?.transferableUnits ?? "0";
  React.useEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller;
    return () => controller.abort();
  }, []);
  React.useEffect(() => {
    onBusyChange?.(!!busy || !!quote || !!check);
    return () => onBusyChange?.(false);
  }, [busy, quote, check, onBusyChange]);

  React.useEffect(() => {
    if (check) return;
    let active = true;
    getTransferCapacity()
      .then((value) => {
        if (active && current()) setCapacity(value);
      })
      .catch((cause) => {
        if (active && current()) setError(errorText(cause));
      });
    return () => {
      active = false;
    };
  }, [walletVersion, reload, errorText, check, current]);
  const finish = React.useCallback((value: TransferResolution) => {
    pendingTransferQuote(actor, null);
    setCheck(null);
    setQuote(null);
    setResult(value);
    setError("");
    if (value.status === "sent") {
      setAmount("");
      setAll(false);
      setCapacity(null);
      setReload((version) => version + 1);
    }
  }, [actor]);
  React.useEffect(() => {
    if (result?.status !== "sent") return;
    let active = true;
    void onTransferred().catch((cause) => {
      if (active && current()) setError(errorText(cause));
    });
    return () => { active = false; };
  }, [current, errorText, onTransferred, result]);
  React.useEffect(() => {
    if (!check || check.mode === "stalled" || !current()) return;
    const controller = new AbortController();
    const { signal } = controller;
    void checkWalletTransfer(check.id, signal, check.mode === "manual").then((answer) => {
      if (signal.aborted || !current()) return;
      if (answer) finish(answer);
      else setCheck({ ...check, mode: "stalled" });
    });
    return () => controller.abort();
  }, [check, current, finish]);
  React.useEffect(() => {
    if (inlineConfirmation) {
      if (quote && !inlineWasOpen.current) {
        inlineWasOpen.current = true;
        inlineRegion.current?.focus({ preventScroll: true });
        inlineRegion.current?.scrollIntoView({ block: "nearest" });
      } else if (!quote && !busy && inlineWasOpen.current) {
        inlineWasOpen.current = false;
        if (!statusRef.current) reviewForm.current?.querySelector<HTMLButtonElement>('button[type="submit"]')?.focus({ preventScroll: true });
      }
      return;
    }
    if (quote && dialog.current && !dialog.current.open)
      dialog.current.showModal();
    if (!quote && dialog.current?.open) dialog.current.close();
  }, [busy, inlineConfirmation, quote]);
  // The confirmation or retry button that held focus has disappeared.
  React.useEffect(() => {
    statusRef.current?.focus({ preventScroll: true });
  }, [check, result]);
  React.useEffect(() => {
    if (!quote) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [quote]);
  const run = async (name: string, action: () => Promise<void>) => {
    if (busyRef.current || check || !current()) return;
    busyRef.current = true;
    setBusy(name);
    setError("");
    try {
      await action();
    } catch (cause) {
      if (current()) setError(errorText(cause));
    } finally {
      busyRef.current = false;
      if (current()) setBusy("");
    }
  };
  const close = () => {
    if (!busyRef.current) {
      setQuote(null);
      setError("");
    }
  };
  const review = (event: React.FormEvent) => {
    event.preventDefault();
    void run("quote", async () => {
      setResult(null);
      const value = await quoteWalletTransfer(
        recipient.trim(),
        all ? null : amountMinor,
        all,
      );
      if (!current()) return;
      keyRef.current = crypto.randomUUID();
      setNow(Date.now());
      setQuote(value);
    });
  };
  const confirm = (event: React.FormEvent) => {
    event.preventDefault();
    void run("confirm", async () => {
      if (!quote || !lifetime.current) return;
      pendingTransferQuote(actor, quote.id);
      const answer = await confirmWalletTransfer(quote.id, keyRef.current, lifetime.current.signal);
      if (!current()) return;
      if (answer.status === "sent") finish(answer);
      else if (answer.status === "rejected") {
        pendingTransferQuote(actor, null);
        setError(errorText(answer.error));
      } else {
        setQuote(null);
        setError("");
        setCheck({ id: quote.id, mode: "auto" });
      }
    });
  };
  const expired = !!quote && Date.parse(quote.expiresAt) <= now;
  const enabled = capacity?.enabled && capacity.verified;
  const recent = quote?.recentSame;
  const status = check
    ? check.mode === "stalled" ? errorText({ code: "WALLET_TRANSFER_UNRESOLVED" }) : t("walletTransfer.checking")
    : result?.status === "sent"
      ? t("walletTransfer.success", {
          amount: formatWalletUnits(result.transfer.amountUnits),
          email: result.transfer.recipientEmail,
        })
      : result ? t("walletTransfer.notSent") : "";
  const confirmationContent = quote ? (
    <div className="grid min-w-0 gap-5">
      <h3 id="wallet-transfer-title" className="text-lg font-semibold">
        {t("walletTransfer.review")}
      </h3>
      <div className="grid min-w-0 gap-2">
        <p className="break-all text-base font-medium">{quote.recipientEmail}</p>
        {quote.recipientHint ? <p className="break-all text-sm text-muted-foreground">{t("walletTransfer.recipientHint", { hint: quote.recipientHint })}</p> : null}
        <p className="break-all text-3xl font-semibold tabular-nums">
          {formatWalletUnits(quote.amountUnits)}
        </p>
        {recent ? (
          <p className="text-sm leading-6 text-amber-800">
            {t(recent.count > 1 ? "walletTransfer.recentMany" : "walletTransfer.recentOne", {
              amount: formatWalletUnits(quote.amountUnits),
              time: ledgerTime({ createdAt: recent.latestAt, detail: {} }, locale),
              n: recent.count,
            })}
          </p>
        ) : null}
        <p className={`text-sm leading-6 ${quote.firstRecipient ? "rounded-lg bg-accent/5 px-3 py-2 text-accent" : "text-muted-foreground"}`}>
          {t(quote.firstRecipient ? "walletTransfer.firstRecipient" : "walletTransfer.instant")}
        </p>
      </div>
      {error ? <p role="alert" className="break-words text-sm text-destructive"><MoneyError>{error}</MoneyError></p> : null}
      {expired ? <p role="status" className="text-sm text-destructive">{t("walletTransfer.expired")}</p> : <SpendWarning amount={BigInt(quote.amountUnits)} />}
      <form onSubmit={confirm} className="grid min-w-0 gap-3">
        <Button type="submit" variant="primary" className="min-h-11 whitespace-nowrap" isDisabled={!!busy || expired}>
          {busy === "confirm" ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : null}
          {t(recent ? "walletTransfer.confirmAgain" : "walletTransfer.confirm", { amount: formatWalletUnits(quote.amountUnits) })}
        </Button>
      </form>
      <Button variant="ghost" className="min-h-11 whitespace-nowrap" isDisabled={!!busy} onPress={close}>
        {t("common.close")}
      </Button>
    </div>
  ) : null;
  return (
    <section className={embedded ? "@container grid min-w-0 gap-4" : "grid min-w-0 gap-4 rounded-xl border border-slate-300 bg-card p-5"}>
      {embedded ? (
        <p className="flex items-center gap-1 text-xs text-muted-foreground">
          {t("walletTransfer.helpShort")}
          <InfoHint>{t("walletTransfer.help")}</InfoHint>
        </p>
      ) : (
        <div>
          <h2 className="flex items-center gap-2 text-base font-semibold">
            <ArrowRightLeft className="size-4" aria-hidden />
            {t("walletTransfer.title")}
          </h2>
          <p className="mt-1 text-sm leading-6 text-muted-foreground">
            {t("walletTransfer.help")}
          </p>
        </div>
      )}
      {status ? (
        <p ref={statusRef} tabIndex={-1} role="status" className={`min-w-0 text-sm [overflow-wrap:anywhere] focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring ${check?.mode === "stalled" ? "text-amber-800" : ""}`}>
          {status}
        </p>
      ) : null}
      {!quote && !check && error ? (
        result?.status === "sent" ? (
          <p role="status" className="text-sm text-amber-800">{t("walletTransfer.refreshFailed")}</p>
        ) : (
          <p role="alert" className="break-words text-sm text-destructive">
            <MoneyError>{error}</MoneyError>
          </p>
        )
      ) : null}
      {check ? (
        check.mode === "stalled" ? (
          <Button variant="outline" size="sm" className="h-9 justify-self-start" onPress={() => setCheck({ id: check.id, mode: "manual" })}>
            {t("walletTransfer.checkAgain")}
          </Button>
        ) : null
      ) : !capacity ? (
        error ? (
          <Button
            variant="outline"
            className="min-h-11 justify-self-start"
            onPress={() => {
              setError("");
              setReload((value) => value + 1);
            }}
          >
            {t("common.reload")}
          </Button>
        ) : (
          <p className="text-sm text-muted-foreground">{t("common.loading")}</p>
        )
      ) : !enabled ? (
        <p className="text-sm text-muted-foreground">
          {t(
            capacity.blockers?.[0] === "finance_hold" ? "walletTransfer.financeHold"
              : !capacity.verified
              ? "walletTransfer.verify"
              : "walletTransfer.paused",
          )}
        </p>
      ) : (
        <form ref={reviewForm} onSubmit={review} hidden={inlineConfirmation && !!quote} className={inlineConfirmation && !!quote ? "hidden" : "grid min-w-0 gap-4 @md:grid-cols-2"}>
          <label className="grid min-w-0 gap-1 text-sm">
            <span>{t("walletTransfer.email")}</span>
            <input
              type="email"
              autoComplete="off"
              required
              maxLength={254}
              className={WALLET_INPUT}
              value={recipient}
              onChange={(event) => setRecipient(event.target.value)}
              disabled={!!busy}
            />
          </label>
          <div className="grid min-w-0 gap-1 text-sm">
            <span className="flex min-w-0 flex-wrap items-center justify-between gap-x-2">
              <label htmlFor={amountId}>{t("walletTransfer.amount")}</label>
              <span className="flex items-center gap-1 text-xs tabular-nums text-muted-foreground">
                {t("walletTransfer.availableShort", { amount: formatWalletUnits(available) })}
                <InfoHint>{t("walletTransfer.commitment")}</InfoHint>
              </span>
            </span>
            <span className="relative grid min-w-0">
              <input
                id={amountId}
                inputMode="decimal"
                autoComplete="off"
                className={`${WALLET_INPUT} w-full pr-20 tabular-nums`}
                value={
                  all ? formatWalletUnits(available).replace(/^\$/, "") : amount
                }
                onChange={(event) => setAmount(event.target.value)}
                disabled={!!busy || all}
                required={!all}
              />
              <button
                type="button"
                aria-pressed={all}
                aria-label={t("walletTransfer.all")}
                onClick={() => setAll((value) => !value)}
                disabled={!!busy}
                className={`absolute inset-y-0 right-0 inline-flex min-h-11 items-center rounded-r-lg px-3 text-xs font-semibold transition-colors duration-200 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring disabled:cursor-not-allowed disabled:opacity-50 ${all ? "bg-sky-100 text-sky-800" : "text-accent hover:bg-accent/5"}`}
              >
                {t("walletTransfer.allShort")}
              </button>
            </span>
            <TokenReserveNote reserve={capacity.tokenReserve} />
          </div>
          <Button
            type="submit"
            variant="primary"
            className="min-h-11 justify-self-start whitespace-nowrap @md:col-span-2"
            isDisabled={
              !!busy ||
              !recipient.trim() ||
              BigInt(available) <= 0n ||
              (!all && (amountMinor == null || amountMinor <= 0))
            }
          >
            {busy === "quote" ? (
              <Loader2 className="size-4 animate-spin motion-reduce:animate-none" />
            ) : null}
            {t("walletTransfer.preview")}
          </Button>
        </form>
      )}
      {inlineConfirmation ? (quote ? <section ref={inlineRegion} tabIndex={-1} aria-labelledby="wallet-transfer-title" className="grid min-w-0 gap-4 border-t border-border pt-4 outline-none focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">{confirmationContent}</section> : null) : <dialog
        ref={dialog}
        onCancel={(event) => {
          event.preventDefault();
          close();
        }}
        onClick={(event) => {
          if (event.target === event.currentTarget) close();
        }}
        className="fixed inset-0 m-auto h-fit max-h-[85dvh] w-[calc(100%-2rem)] max-w-md overflow-y-auto rounded-xl bg-card p-6 text-card-foreground shadow-lg backdrop:bg-foreground/30"
        aria-labelledby="wallet-transfer-title"
      >
        {confirmationContent}
      </dialog>}
    </section>
  );
}
