"use client";
import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { CircleDot } from "lucide-react";
import { SpendWarning } from "@/components/wallet/upcoming-charges";
import { TokenReserveNote } from "@/components/wallet/token-reserve-note";
import {
  faceLabel,
  issueCapacity,
  money,
  parseVoucherPercent,
  voucherPercent,
  voucherPercentRange,
  voucherPrice,
  rateText,
  voucherDefaultMultiplierBps,
  voucherFaces,
  voucherUnitPrice,
  type Listing,
  type VoucherAccess,
  type VoucherPayment,
  type VoucherPaymentProfile,
  type VoucherPricing,
} from "@/lib/market-vouchers";
import { cn } from "@/lib/utils";
import {
  actionButton,
  chip,
  errorLine,
  field,
  QuantityStepper,
  useClaimedError,
  useVText,
  type Actions,
} from "./voucher-controls";

/* The selling dialogs: issue (optionally listing the new cards in the same
 * step) and the payment setup, plus the shell, summary and price field
 * the card dialogs (voucher-card-dialogs.tsx) reuse. Each runs one signed
 * command and shows its own failure; a success closes it and toasts. */

const label = "grid gap-1.5 text-sm font-medium text-slate-700";
const hint = "text-xs font-normal text-slate-500";

export function useVoucherPrice(pricing: VoucherPricing, initialBps: number) {
  const [value, setValue] = React.useState(voucherPercent(initialBps));
  return { value, setValue, bps: parseVoucherPercent(value, pricing) };
}

/** The shell every selling dialog shares (the shop's buy dialog, one for one). */
export function SellingDialog({
  title,
  work,
  onCancel,
  onSubmit,
  canSubmit,
  submit,
  footer,
  cancelLabel,
  children,
}: {
  title: React.ReactNode;
  work: Actions;
  onCancel: () => void;
  onSubmit?: () => void;
  canSubmit?: boolean;
  /** The primary footer button's label; omitted when `footer` replaces it. */
  submit?: React.ReactNode;
  footer?: React.ReactNode;
  cancelLabel?: string;
  children: React.ReactNode;
}) {
  const t = useVText();
  useClaimedError(work);
  const { busy, error } = work;
  return (
    <Modal.Backdrop
      isOpen
      onOpenChange={(open) => (open || busy ? undefined : onCancel())}
    >
      <Modal.Container placement="center" className="p-0 sm:p-4">
        <Modal.Dialog className="light flex max-h-dvh w-full max-w-none flex-col overflow-hidden rounded-none bg-card text-card-foreground sm:max-h-[calc(100dvh-2rem)] sm:max-w-md sm:rounded-xl">
          <form
            className="flex min-h-0 flex-1 flex-col"
            onSubmit={(e) => {
              e.preventDefault();
              if (canSubmit && !busy) onSubmit?.();
            }}
          >
            <Modal.CloseTrigger isDisabled={busy} />
            <Modal.Header>
              <Modal.Heading>{title}</Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid min-h-0 content-start gap-4 overflow-y-auto">
              {children}
              {error ? (
                <p role="alert" className={cn(errorLine, "break-words")}>
                  <MoneyError>{error}</MoneyError>
                </p>
              ) : null}
            </Modal.Body>
            <Modal.Footer className="flex-wrap justify-end gap-2">
              <Button
                variant="ghost"
                className="min-h-11"
                isDisabled={busy}
                onPress={onCancel}
              >
                {cancelLabel ?? t("Cancel", "取消")}
              </Button>
              {footer}
              {submit ? (
                <Button
                  type="submit"
                  variant="primary"
                  className="min-h-11"
                  isDisabled={!canSubmit || busy}
                >
                  {submit}
                </Button>
              ) : null}
            </Modal.Footer>
          </form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}

/** Label / value lines in a tinted box, the shop's order summary style. */
export function Summary({
  rows,
}: {
  rows: [React.ReactNode, React.ReactNode, boolean?][];
}) {
  return (
    <dl className="grid gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm">
      {rows.map(([term, value, strong], i) => (
        <div key={i} className="flex items-baseline justify-between gap-3">
          <dt className="shrink-0 text-slate-600">{term}</dt>
          <dd
            className={cn(
              "min-w-0 break-words text-right tabular-nums",
              strong ? "font-semibold text-slate-900" : "text-slate-700",
            )}
          >
            {value}
          </dd>
        </div>
      ))}
    </dl>
  );
}

/** Mixed faces show their individual prices in the summary. */
export function VoucherPriceField({
  currency, face, pricing, price, tiers, autoFocus,
}: {
  currency: string;
  face?: number;
  pricing: VoucherPricing;
  price: ReturnType<typeof useVoucherPrice>;
  tiers: number[];
  autoFocus?: boolean;
}) {
  const t = useVText();
  const id = React.useId();
  const { value, setValue, bps } = price;
  const { minMultiplierBps: min, maxMultiplierBps: max, usdCnyRateMicros: rate } = pricing;
  const unit = bps !== null && face ? voucherUnitPrice(face, currency, bps, pricing) : null;
  const range = voucherPercentRange(min, max);
  return (
    <div className="grid min-w-0 gap-1.5">
      <label htmlFor={id} className="text-sm font-medium text-slate-700">
        {face ? t("Price per " + faceLabel(face) + " card", faceLabel(face) + " 卡片的售价") : t("Sale price", "售价")}
      </label>
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
        <span className="inline-flex items-center gap-1.5 text-sm text-slate-700">
          {t("", "面额的")}
          <input
            id={id}
            required
            autoFocus={autoFocus}
            inputMode="numeric"
            autoComplete="off"
            placeholder="100"
            aria-invalid={bps === null}
            aria-describedby={id + "-hint"}
            className={cn(field, "w-20 tabular-nums aria-invalid:border-rose-400")}
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
          {t("% of face value", "%")}
        </span>
        <span className="min-w-0 text-sm tabular-nums text-slate-600" aria-live="polite">
          {bps !== null && voucherPrice(bps, t)}
          {unit !== null ? (
            <>
              {" · "}<strong className="font-semibold text-slate-900">{money(unit, currency)}</strong>
              {t(" per card now", " / 张（当前）")}
            </>
          ) : bps !== null && face ? t(" · Waiting for the exchange rate", " · 汇率恢复后显示售价") : null}
        </span>
        {bps !== voucherDefaultMultiplierBps && min <= voucherDefaultMultiplierBps && max >= voucherDefaultMultiplierBps ? (
          <button
            type="button"
            className="h-9 rounded-md px-1 text-xs font-medium text-primary underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            onClick={() => setValue("100")}
          >
            {t("Back to face value", "恢复原价")}
          </button>
        ) : null}
      </div>
      <span id={id + "-hint"} className={cn(hint, bps === null && "text-rose-700")}>
        {t("Enter a whole percentage, " + range + ". ", "可填 " + range + "，请填整数。")}
        {currency === "CNY"
          ? t(
              "Buyers pay you offline in CNY at the live USD/CNY rate" + (rate === null ? "" : " (" + rateText(rate) + ")") + ".",
              "按实时汇率" + (rate === null ? "" : "（" + rateText(rate) + "）") + "折算，买家线下以人民币向你付款。",
            )
          : t("Buyers pay you offline in USD.", "买家线下以美元向你付款。")}
      </span>
      {tiers.length ? (
        <div className="flex flex-wrap items-center gap-1">
          <span className="mr-1 text-xs text-slate-500">{t("Your current prices", "现有挂售价")}</span>
          {tiers.map((tier) => (
            <button
              key={tier}
              type="button"
              disabled={tier < min || tier > max}
              aria-pressed={bps === tier}
              className={cn(chip(bps === tier), "tabular-nums")}
              onClick={() => setValue(voucherPercent(tier))}
            >
              {voucherPercent(tier)}% · {voucherPrice(tier, t)}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** Use the seller's busiest price for this face, or face value for a new tier. */
function defaultBps(listings: Listing[], face: number) {
  const tiers = listings.filter((l) => l.faceMinor === face);
  if (!tiers.length) return voucherDefaultMultiplierBps;
  return tiers.reduce((a, b) => (b.stock > a.stock ? b : a)).multiplierBps;
}

export function IssueDialog({
  access,
  work,
  listings,
  profile,
  initialFace,
  initialQuantity = 1,
  onSetUpPayment,
  onCancel,
  onDone,
}: {
  access: VoucherAccess;
  work: Actions;
  /** The seller's current prices for one-tap selection. */
  listings: Listing[];
  profile: VoucherPaymentProfile | null;
  initialFace?: number;
  initialQuantity?: number;
  /** Leaves for the payment setup; the choice so far comes back afterwards. */
  onSetUpPayment: (choice: { face: number; quantity: number }) => void;
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const capacity = issueCapacity(access);
  const [face, setFace] = React.useState<number>(
    () =>
      initialFace ??
      voucherFaces.find((f) => capacity.max(f) > 0) ??
      voucherFaces[0],
  );
  const [quantity, setQuantity] = React.useState(initialQuantity);
  const [listAfter, setListAfter] = React.useState(true);
  const price = useVoucherPrice(access.pricing, defaultBps(listings, face));
  const max = capacity.max(face);
  const n = Math.min(quantity, Math.max(1, max));
  const cost = n * face;
  // Listing needs the market open and a payment setup.
  const canList = access.outflowsOpen && !!profile;
  const selling = listAfter && canList;
  const valid = max >= 1 && (!selling || price.bps !== null);
  const tiers = [
    ...new Set(
      listings.filter((l) => l.faceMinor === face).map((l) => l.multiplierBps),
    ),
  ].sort((a, b) => a - b);

  function pickFace(f: number) {
    setFace(f);
    // Each face starts at its own busiest tier.
    price.setValue(voucherPercent(defaultBps(listings, f)));
  }

  return (
    <SellingDialog
      title={t("Issue cards", "制卡")}
      work={work}
      onCancel={onCancel}
      onSubmit={() =>
        void work.run(
          {
            action: "issue",
            faceMinor: face,
            quantity: n,
            ...(selling ? { listMultiplierBps: price.bps! } : {}),
          },
          onDone,
        )
      }
      canSubmit={valid}
      submit={
        selling
          ? t(
              `Issue and list · ${money(cost)}`,
              `制卡并挂售 · 扣 ${money(cost)}`,
            )
          : t(`Issue · ${money(cost)}`, `制卡 · 扣 ${money(cost)}`)
      }
    >
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-slate-700">
          {t("Face value", "面额")}
        </span>
        <div
          className="flex flex-wrap gap-1"
          role="group"
          aria-label={t("Face value", "面额")}
        >
          {voucherFaces.map((f) => (
            <button
              type="button"
              key={f}
              aria-pressed={face === f}
              disabled={capacity.max(f) < 1}
              className={cn(chip(face === f), "tabular-nums")}
              onClick={() => pickFace(f)}
            >
              {faceLabel(f)}
            </button>
          ))}
        </div>
      </div>
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-slate-700">
          {t("Number of cards", "张数")}
        </span>
        <QuantityStepper
          value={n}
          max={max}
          disabled={max < 1}
          onChange={setQuantity}
          label={t("Number of cards", "张数")}
        />
      </div>
      <Summary
        rows={[
          [t("Debited from your balance", "扣除余额"), money(cost), true],
          [
            t("Left to issue afterwards", "制卡后可制卡余额"),
            money(Math.max(0, capacity.budget - cost)),
          ],
          [
            t(`Most ${faceLabel(face)} cards now`, `本面额最多`),
            t(`${max}`, `${max} 张`),
          ],
        ]}
      />
      <TokenReserveNote reserve={capacity.tokenReserve} />
      {max >= 1 && <SpendWarning amount={BigInt(cost) * 86_400n} />}
      {access.remainingIssueMinor < capacity.available ? (
        <p className="text-xs text-slate-500">
          {t(
            `Your outstanding card limit leaves ${money(access.remainingIssueMinor)} to issue.`,
            `未兑面额上限还剩 ${money(access.remainingIssueMinor)} 可发行。`,
          )}
        </p>
      ) : null}
      <p className="text-xs text-slate-500">
        {t(
          "Each card gets its own 8-character code now. Unused cards show it when flipped.",
          "每张卡立即生成独立的 8 位卡密，未使用的卡片翻转即可查看。",
        )}
      </p>
      <div className="grid gap-2 border-t border-slate-200 pt-4">
        <button
          type="button"
          aria-pressed={selling}
          disabled={!canList}
          className={cn(chip(selling), "justify-self-start")}
          onClick={() => setListAfter((on) => !on)}
        >
          <CircleDot
            className={cn(
              "h-3.5 w-3.5",
              selling ? "text-sky-600" : "text-slate-400",
            )}
            aria-hidden
          />
          {t("List right after issuing", "制卡后直接挂售")}
        </button>
        {!access.outflowsOpen ? (
          <p className="text-xs text-slate-500">
            {t(
              "Listing is paused while wallet transfers are paused; the cards stay unused.",
              "钱包暂停转出期间不能挂售，卡片会留在未使用。",
            )}
          </p>
        ) : !profile ? (
          <p className="text-xs text-slate-500">
            {t(
              "Set up how buyers pay you to list cards.",
              "完成收款设置后，即可制卡并直接挂售。",
            )}{" "}
            <button
              type="button"
              className="rounded font-medium text-primary underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              onClick={() => onSetUpPayment({ face, quantity: n })}
            >
              {t("Payment setup", "去收款设置")}
            </button>
          </p>
        ) : selling ? (
          <VoucherPriceField currency={profile.currency} face={face} pricing={access.pricing} price={price} tiers={tiers} />
        ) : null}
      </div>
    </SellingDialog>
  );
}

/** Keep the saved data URL verbatim until a replacement passes both reads. */
function useQrReader(initial: string | null) {
  const t = useVText();
  const [image, setImage] = React.useState({ qr: initial, caption: "" });
  const [error, setError] = React.useState("");
  const [reading, setReading] = React.useState(false);
  const selection = React.useRef(0);
  React.useLayoutEffect(() => () => { selection.current++; }, []);
  const clear = () => {
    setError("");
    setImage({ qr: null, caption: "" });
  };
  const pick = async (input: HTMLInputElement) => {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    const current = ++selection.current;
    setReading(true);
    setError("");
    const result = await import("@/lib/receive-qr")
      .then(({ readReceiveQr }) => readReceiveQr(file))
      .catch(() => "unreadable" as const);
    if (current !== selection.current) return;
    setReading(false);
    if (typeof result === "string") {
      setError({
        tooLarge: t("Choose an image up to 10 MB.", "图片超过 10 MB。请换一张小一点的。"),
        format: t("Choose a PNG, JPEG or WebP image.", "请选择 PNG、JPEG 或 WebP 图片。"),
        unreadable: t("Can't open this image. Choose another one.", "图片打不开。请换一张。"),
        noQr: t("No QR code found. Choose a clear screenshot of the full payment QR code.",
          "图里没有找到二维码。请换一张清楚、完整的收款码截图。"),
        payCode: t("This looks like a code that charges you when scanned. Choose a code for receiving money.",
          "这像是付款码，别人扫了会扣你的钱。请换成收款码。"),
      }[result]);
      return;
    }
    setImage({
      qr: result.qr,
      caption: result.kind === "alipay" ? t("Alipay QR code", "支付宝收款码")
        : result.kind === "wechat" ? t("WeChat Pay QR code", "微信收款码")
        : t("Other content: ", "其他内容：") + result.preview,
    });
  };
  /** Hides a refusal and keeps the current image (if any). */
  const dismiss = () => setError("");
  return { ...image, error, reading, pick, clear, dismiss };
}

export function PaymentDialog({
  work,
  profile,
  listings,
  onCancel,
  onDone,
}: {
  work: Actions;
  profile: VoucherPaymentProfile | null;
  listings: Listing[];
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const [currency, setCurrency] = React.useState<VoucherPayment["currency"]>(
    profile?.currency ?? "CNY",
  );
  const [method, setMethod] = React.useState(profile?.method ?? "");
  const [instructions, setInstructions] = React.useState(
    profile?.instructions ?? "",
  );
  const qr = useQrReader(profile?.qr ?? null);
  const switching =
    !!profile && currency !== profile.currency && listings.length > 0;
  // A rejected image file is not saved; the previous one (if any) stays, and
  // saving waits until the refusal is read and dismissed (or a new image picked).
  const valid =
    !!method.trim() && !!instructions.trim() && !qr.reading && !qr.error;
  return (
    <SellingDialog
      title={t("How buyers pay you", "收款设置")}
      work={work}
      onCancel={onCancel}
      canSubmit={valid}
      onSubmit={() =>
        void work.run(
          {
            action: "savePayment",
            version: profile?.version ?? 0,
            payment: {
              currency,
              method: method.trim(),
              instructions: instructions.trim(),
              qr: qr.qr,
            },
          },
          onDone,
        )
      }
      submit={t("Save", "保存")}
    >
      <p className="text-sm text-slate-500">
        {t(
          "Every listing shows this account. Orders already placed keep the details they were placed with.",
          "所有挂售共用这份收款信息；已下单的订单沿用下单时的信息。",
        )}
      </p>
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-slate-700">
          {t("Currency buyers pay in", "收款币种")}
        </span>
        <div
          className="flex flex-wrap gap-1"
          role="group"
          aria-label={t("Currency buyers pay in", "收款币种")}
        >
          {(["CNY", "USD"] as const).map((c) => (
            <button
              key={c}
              type="button"
              aria-pressed={currency === c}
              className={chip(currency === c)}
              onClick={() => setCurrency(c)}
            >
              {c === "CNY" ? t("CNY ¥", "人民币 ¥") : t("USD $", "美元 $")}
            </button>
          ))}
        </div>
      </div>
      {switching ? (
        <p
          role="status"
          className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800"
        >
          {t(
            `Your ${listings.length} listing(s) stay on sale and are repriced in ${currency} at the live rate, keeping the same percentage of face value.`,
            `现有 ${listings.length} 个挂售不会下架，售价占面额的百分比不变，按实时汇率改以${currency === "CNY" ? "人民币" : "美元"}计。`,
          )}
        </p>
      ) : null}
      <label className={label}>
        {t("Payment method", "收款方式")}
        <input
          required
          maxLength={80}
          className={field}
          placeholder={t("e.g. Alipay", "例如：支付宝")}
          value={method}
          onChange={(e) => setMethod(e.target.value)}
        />
        <span className={hint}>
          {t("Shown on every listing.", "在每个挂售上展示。")}
        </span>
        <span className="text-xs font-normal leading-5 text-amber-800">
          {t("Buyers may reverse PayPal or card payments later. Prefer a method they can’t reverse.",
            "PayPal、银行卡付款，买家之后可能撤回。尽量用撤不回的方式。")}
        </span>
      </label>
      <label className={label}>
        {t("Account or payment instructions", "收款账号或转账说明")}
        <textarea
          required
          maxLength={1000}
          rows={3}
          className={cn(field, "py-2 font-normal")}
          value={instructions}
          onChange={(e) => setInstructions(e.target.value)}
        />
        <span className={hint}>
          {t(
            "Only the buyer of an order and authorized reviewers see it.",
            "仅订单买家和授权审核人可见。",
          )}
        </span>
      </label>
      <div className="grid min-w-0 grid-cols-1 gap-1.5">
        <label className={cn(label, "min-w-0")}>
          {t("Payment QR (optional)", "收款码（可选）")}
          <input
            type="file"
            disabled={work.busy}
            accept="image/png,image/jpeg,image/webp"
            className={cn(
              field,
              "h-9 font-normal focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring",
            )}
            onChange={(e) => void qr.pick(e.currentTarget)}
          />
          <span className={hint}>
            {t("Choose a screenshot of your QR code from your phone. No cropping needed.",
              "直接选手机里的收款码截图，不用裁剪。")}
          </span>
        </label>
        {qr.reading && <span role="status" className={hint}>{t("Reading QR code…", "正在识别收款码…")}</span>}
        {qr.caption && <p role="status" className="text-sm wrap-anywhere text-slate-700">{qr.caption}</p>}
        {qr.error ? (
          <div
            role="alert"
            className={cn(
              errorLine,
              "flex flex-wrap items-center justify-between gap-2",
            )}
          >
            <span className="min-w-0 break-words">{qr.error}</span>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              onPress={qr.dismiss}
            >
              {qr.qr
                ? t("Keep current image", "保留当前收款码")
                : t("Dismiss", "知道了")}
            </Button>
          </div>
        ) : null}
        {qr.qr ? (
          <div className="flex min-w-0 flex-wrap items-end gap-3">
            <div className="max-w-full rounded-md border border-slate-300 bg-white p-2">
              <img alt={t("Payment QR", "收款码")} src={qr.qr} className="size-40 max-w-full object-contain" />
            </div>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              isDisabled={work.busy || qr.reading}
              onPress={qr.clear}
            >
              {t("Remove", "移除收款码")}
            </Button>
          </div>
        ) : null}
      </div>
    </SellingDialog>
  );
}
