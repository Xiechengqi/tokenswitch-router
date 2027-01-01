"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import { Download } from "lucide-react";
import { MoneyError } from "@/components/wallet/money-error";
import {
  downloadText,
  faceLabel,
  money,
  voucherDefaultMultiplierBps,
  voucherRevealReason,
  voucherUnitPrice,
  type Card,
  type Listing,
  type VoucherAccess,
  type VoucherCode,
  type VoucherPaymentProfile,
  type VoucherPricing,
} from "@/lib/market-vouchers";
import { cn } from "@/lib/utils";
import {
  actionButton,
  chip,
  CopyButton,
  errorLine,
  field,
  useVText,
  useVoucherView,
  type Actions,
} from "./voucher-controls";
import {
  VoucherPriceField,
  SellingDialog,
  Summary,
  useVoucherPrice,
} from "./voucher-selling-dialogs";

/* Dialogs for a selection of cards: list or reprice them, export (reveal)
 * their codes, or redeem them back into the balance. Each one works on the
 * cards as they were when it opened; the server refuses stale ones. */

const amberNote =
  "rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800";
const notes = "grid list-disc gap-1 pl-5 text-xs text-slate-500";

/** Cards per face, highest face first. */
export function byFace<T extends { faceMinor: number }>(cards: T[]) {
  const groups = new Map<number, T[]>();
  for (const card of cards)
    groups.set(card.faceMinor, [...(groups.get(card.faceMinor) ?? []), card]);
  return [...groups.entries()]
    .sort(([a], [b]) => b - a)
    .map(([faceMinor, items]) => ({ faceMinor, items }));
}
export const faceTotal = (cards: { faceMinor: number }[]) =>
  cards.reduce((sum, c) => sum + c.faceMinor, 0);

/** Start with the most common price, then an existing listing, then face value. */
function startingBps(cards: Card[], listings: Listing[]) {
  const counts = new Map<number, number>();
  for (const c of cards)
    if (c.multiplierBps != null)
      counts.set(c.multiplierBps, (counts.get(c.multiplierBps) ?? 0) + 1);
  const faces = new Set(cards.map((c) => c.faceMinor));
  for (const l of listings)
    if (!counts.size && faces.has(l.faceMinor)) return l.multiplierBps;
  if (!counts.size) return voucherDefaultMultiplierBps;
  return [...counts.entries()].reduce((a, b) => (b[1] > a[1] ? b : a))[0];
}

/** List unused cards or change their price. */
export function PriceCardsDialog({
  mode,
  cards,
  work,
  pricing,
  profile,
  listings,
  onCancel,
  onDone,
}: {
  mode: "list" | "reprice";
  cards: Card[];
  work: Actions;
  pricing: VoucherPricing;
  profile: VoucherPaymentProfile;
  listings: Listing[];
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const price = useVoucherPrice(pricing, startingBps(cards, listings));
  const groups = byFace(cards);
  const single = groups.length === 1 ? groups[0].faceMinor : undefined;
  const seen = cards.filter((c) => c.revealedAt).length;
  const tiers = [...new Set(listings.map((l) => l.multiplierBps))].sort(
    (a, b) => a - b,
  );
  const unchanged =
    mode === "reprice" &&
    cards.every((c) => c.multiplierBps === price.bps);
  const unit = (face: number) =>
    price.bps === null
      ? null
      : voucherUnitPrice(face, profile.currency, price.bps, pricing);
  return (
    <SellingDialog
      title={
        mode === "list"
          ? t(`List ${cards.length} card(s)`, `挂售 ${cards.length} 张`)
          : t(`Reprice ${cards.length} card(s)`, `改价 ${cards.length} 张`)
      }
      work={work}
      onCancel={onCancel}
      canSubmit={price.bps !== null && !unchanged}
      onSubmit={() =>
        void work.run(
          {
            action: mode === "list" ? "listCards" : "repriceCards",
            cardIds: cards.map((c) => c.id),
            multiplierBps: price.bps!,
          },
          onDone,
        )
      }
      submit={
        mode === "list"
          ? t(`List ${cards.length}`, `挂售 ${cards.length} 张`)
          : t("Save price", "保存售价")
      }
    >
      <VoucherPriceField
        currency={profile.currency}
        face={single}
        pricing={pricing}
        price={price}
        tiers={tiers}
        autoFocus
      />
      <Summary
        rows={[
          ...groups.map(
            ({ faceMinor, items }) =>
              [
                `${faceLabel(faceMinor)} × ${items.length}`,
                single === undefined && unit(faceMinor) !== null
                  ? t(
                      `${money(unit(faceMinor)!, profile.currency)} each now`,
                      `当前每张 ${money(unit(faceMinor)!, profile.currency)}`,
                    )
                  : money(faceMinor * items.length),
              ] as [React.ReactNode, React.ReactNode],
          ),
          [t("Face value", "面额合计"), money(faceTotal(cards)), true],
        ]}
      />
      {mode === "list" && seen ? (
        <p role="status" className={amberNote}>
          {t(
            `${seen} of these codes were shown before. Listing replaces them, so codes already handed out stop working.`,
            `其中 ${seen} 张的卡密已被查看过。挂售后已发出的旧卡密将失效。`,
          )}
        </p>
      ) : null}
      {unchanged ? (
        <p className="text-xs text-slate-500">
          {t(
            "These cards are already listed at this price.",
            "这些卡片已按该售价挂售。",
          )}
        </p>
      ) : null}
      <ul className={notes}>
        {mode === "list" ? (
          <li>
            {t(
              "Each card gets a new code when it goes on sale; no one, you included, sees it until a buyer receives the card.",
              "挂售时每张卡都会更换卡密，买家收到前任何人（包括你）都看不到。",
            )}
          </li>
        ) : null}
        <li>
          {t(
            "Cards with the same face value and price appear as one offer in the shop.",
            "同面额、同售价的卡片在选购中合并为一个报价。",
          )}
        </li>
        <li>
          {t(
            "Cards reserved by an order keep the price they were ordered at.",
            "已被订单锁定的卡片保持下单时的价格。",
          )}
        </li>
      </ul>
    </SellingDialog>
  );
}

const today = () => new Date().toISOString().slice(0, 10).replaceAll("-", "");

/**
 * Bulk reveal of unused cards' codes, as plain text grouped by face or as
 * JSON. The codes are shown once here (and handed back to the grid); they
 * are not stored in the browser. The seller says what the codes are for: a
 * backup keeps the cards in ordinary stock; handing them off (to a
 * third-party shop or buyer) moves them under "Handed off", where they
 * cannot be listed or redeemed until taken back, so the code keeps working.
 */
export function ExportCodesDialog({
  cards,
  work,
  onCodes,
  onCancel,
  onDone,
}: {
  cards: Card[];
  work: Actions;
  onCodes: (codes: VoucherCode[]) => void;
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const [format, setFormat] = React.useState<"text" | "json">("text");
  const [purpose, setPurpose] = React.useState<"backup" | "handOff">(() =>
    cards.length > 0 && cards.every((c) => c.handedOffAt) ? "handOff" : "backup",
  );
  const handOff = purpose === "handOff";
  const [result, setResult] = React.useState<{
    codes: VoucherCode[];
    handedOff: boolean;
  } | null>(null);
  const total = faceTotal(cards);
  const unseen = cards.filter((c) => !c.revealedAt);
  // Flips don't reload the grid. Read the current threshold when the dialog opens.
  const access = useVoucherView<VoucherAccess>("policy", 0);
  const reason = voucherRevealReason(total, faceTotal(unseen), access.data?.revealFreeMinor);
  const checkWindow = unseen.length > 0 && reason !== "batch";

  async function reveal() {
    const command = {
      action: "revealCodes" as const,
      cardIds: cards.map((c) => c.id),
      ...(handOff ? { handOff: true } : {}),
    };
    const options = { success: "" };
    let receipt = await work.run(command, undefined, options);
    // A replayed receipt carries no codes; one more request returns them.
    if (receipt && !receipt.codes)
      receipt = await work.run(command, undefined, options);
    if (!receipt?.codes || (command.handOff && receipt.handedOff !== true)) {
      if (receipt)
        work.setError(
          t("The export could not be confirmed. Try again.", "未能确认卡密导出结果，请重试。"),
        );
      return;
    }
    setResult({ codes: receipt.codes, handedOff: receipt.handedOff === true });
    onCodes(receipt.codes);
  }

  if (result) {
    const { codes, handedOff } = result;
    const groups = byFace(codes);
    const json = JSON.stringify(
      codes.map((c) => ({
        cardId: c.cardId,
        face: c.faceMinor / 100,
        code: c.code,
      })),
      null,
      2,
    );
    return (
      <SellingDialog
        title={t(`${codes.length} code(s)`, `${codes.length} 张卡密`)}
        work={work}
        onCancel={onDone}
        cancelLabel={t("Done", "完成")}
      >
        <p role="status" className={amberNote}>
          {handedOff
            ? t(
                "These cards are now under “Handed off”: they cannot be listed or redeemed by you, so the codes keep working for whoever you give them to.",
                "这些卡已移到「已交付第三方」：你不能再挂售或兑入，交出去的卡密会一直有效。",
              )
            : t(
                "Keep backup codes private. Listing a card after its release to unused stock replaces its code.",
                "请妥善保管备份卡密。卡片回到未使用库存后，重新挂售会更换卡密。",
              )}
        </p>
        {format === "json" ? (
          <div className="grid gap-2">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-sm font-medium text-slate-700">JSON</span>
              <div className="flex flex-wrap gap-2">
                <CopyButton text={json} label={t("Copy", "复制")} />
                <Button
                  size="sm"
                  variant="outline"
                  className={actionButton}
                  onPress={() =>
                    downloadText(
                      `voucher-codes-${today()}.json`,
                      json,
                      "application/json",
                    )
                  }
                >
                  <Download className="h-4 w-4" aria-hidden />
                  {t("Download", "下载 JSON")}
                </Button>
              </div>
            </div>
            <textarea
              readOnly
              rows={10}
              aria-label={t("Codes as JSON", "JSON 格式的卡密")}
              className={cn(field, "font-mono text-xs")}
              value={json}
            />
          </div>
        ) : (
          groups.map(({ faceMinor, items }) => {
            const text = items.map((c) => c.code).join("\n");
            const name = `${faceLabel(faceMinor)} × ${items.length}`;
            return (
              <div key={faceMinor} className="grid gap-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-sm font-semibold tabular-nums text-slate-800">
                    {name}
                  </span>
                  <div className="flex flex-wrap gap-2">
                    <CopyButton text={text} label={t("Copy", "复制")} />
                    <Button
                      size="sm"
                      variant="outline"
                      className={actionButton}
                      onPress={() =>
                        downloadText(
                          `voucher-codes-${faceMinor / 100}usd-${today()}.txt`,
                          text + "\n",
                        )
                      }
                    >
                      <Download className="h-4 w-4" aria-hidden />
                      TXT
                    </Button>
                  </div>
                </div>
                <textarea
                  readOnly
                  rows={Math.min(8, items.length)}
                  aria-label={t(`${name} codes`, `${name} 卡密`)}
                  className={cn(field, "font-mono text-sm tracking-wider")}
                  value={text}
                />
              </div>
            );
          })
        )}
      </SellingDialog>
    );
  }

  return (
    <SellingDialog
      title={t(`Export ${cards.length} code(s)`, `导出 ${cards.length} 张卡密`)}
      work={work}
      onCancel={onCancel}
      canSubmit={cards.length > 0 && !(checkWindow && access.loading)}
      onSubmit={() => void reveal()}
      submit={
        handOff
          ? t("Mark handed off and show codes", "标记并显示卡密")
          : t("Show codes", "显示卡密")
      }
    >
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-slate-700">
          {t("What the codes are for", "用途")}
        </span>
        <div
          className="flex flex-wrap gap-1"
          role="group"
          aria-label={t("What the codes are for", "用途")}
        >
          <button
            type="button"
            aria-pressed={!handOff}
            disabled={work.busy}
            className={chip(!handOff)}
            onClick={() => setPurpose("backup")}
          >
            {t("Copy as a backup", "复制备份")}
          </button>
          <button
            type="button"
            aria-pressed={handOff}
            disabled={work.busy}
            className={chip(handOff)}
            onClick={() => setPurpose("handOff")}
          >
            {t("Mark as handed off", "标记已对外交付")}
          </button>
        </div>
        <p className="text-xs leading-5 text-slate-500">
          {handOff
            ? t(
                "For codes you sell or give away off the platform. The cards move to “Handed off”: you cannot list or redeem them, so the buyer’s code keeps working. Take them back there if the deal falls through.",
                "用于在第三方平台出售或送出的卡密。卡片移到「已交付第三方」，你不能再挂售或兑入，对方手里的卡密一直有效；交易取消时可在那里收回。",
              )
            : t(
                "Show the codes for safekeeping. Listing an unused card replaces its code. Keep backups private.",
                "查看卡密以便备份。挂售未使用的卡片会更换卡密，请妥善保管备份。",
              )}
        </p>
      </div>
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-slate-700">
          {t("Format", "格式")}
        </span>
        <div
          className="flex flex-wrap gap-1"
          role="group"
          aria-label={t("Format", "格式")}
        >
          <button
            type="button"
            aria-pressed={format === "text"}
            className={chip(format === "text")}
            onClick={() => setFormat("text")}
          >
            {t("Plain text, by face", "纯文本（按面额分组）")}
          </button>
          <button
            type="button"
            aria-pressed={format === "json"}
            className={chip(format === "json")}
            onClick={() => setFormat("json")}
          >
            JSON
          </button>
        </div>
      </div>
      <Summary
        rows={[
          ...byFace(cards).map(
            ({ faceMinor, items }) =>
              [
                `${faceLabel(faceMinor)} × ${items.length}`,
                money(faceMinor * items.length),
              ] as [React.ReactNode, React.ReactNode],
          ),
          [t("Face value", "面额合计"), money(total), true],
        ]}
      />
      {checkWindow && access.error ? (
        <div role="alert" className={cn(errorLine, "flex flex-wrap items-center justify-between gap-2")}>
          <MoneyError>{access.error}</MoneyError>
          <Button size="sm" variant="outline" className={actionButton} onPress={access.retry}>
            {t("Retry", "重试")}
          </Button>
        </div>
      ) : null}
      <ul className={notes}>
        {reason === "batch" ? (
          <li>
            {t(
              "Showing $500 or more at once asks for your password.",
              "一次查看合计 $500 及以上需要输入登录密码。",
            )}
          </li>
        ) : reason === "day" ? (
          <li>
            {t(
              "Codes first shown in the past 24 hours add up to $500 or more, so your password is needed.",
              "过去 24 小时首次查看的卡密合计满 $500，需要输入登录密码。",
            )}
          </li>
        ) : null}
        {unseen.length ? (
          <li>
            {t(
              `${unseen.length} code(s) are shown for the first time; their face value counts toward today's wallet outflow limit.`,
              `其中 ${unseen.length} 张为首次查看，其面额计入钱包当日转出额度。`,
            )}
          </li>
        ) : null}
        <li>
          {t(
            "Anyone with a code can redeem it, so keep exported codes private.",
            "持有卡密的任何人都能兑换，导出后请妥善保管。",
          )}
        </li>
        {handOff ? null : (
          <li>
            {t(
              "Listing these cards later gives them new codes; exported ones stop working.",
              "之后挂售这些卡片会更换卡密，已导出的卡密随之失效。",
            )}
          </li>
        )}
      </ul>
    </SellingDialog>
  );
}

export function ReviewHandoffDialog({
  cards,
  work,
  onCancel,
  onDone,
}: {
  cards: Card[];
  work: Actions;
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const [handedOff, setHandedOff] = React.useState<boolean | null>(null);
  return (
    <SellingDialog
      title={t("Confirm where the codes went", "确认历史导出的卡密去向")}
      work={work}
      onCancel={onCancel}
      canSubmit={handedOff !== null}
      onSubmit={() => {
        if (handedOff !== null)
          void work.run(
            { action: "resolveHandoff", cardIds: cards.map((c) => c.id), handedOff },
            onDone,
          );
      }}
      submit={t("Confirm", "确认去向")}
    >
      <p className="text-sm text-slate-700">
        {t(
          `${cards.length} code(s) were shown before handoff tracking. Choose where they went. Choose separately if they went to different people.`,
          `这 ${cards.length} 张卡密在交付记录上线前已导出。请选择去向。如果去向不同，请分开确认。`,
        )}
      </p>
      <div role="group" aria-label={t("Where the codes went", "卡密去向")} className="flex flex-wrap gap-1">
        <button
          type="button"
          aria-pressed={handedOff === false}
          disabled={work.busy}
          className={chip(handedOff === false)}
          onClick={() => setHandedOff(false)}
        >
          {t("Still with me", "仍由我保管")}
        </button>
        <button
          type="button"
          aria-pressed={handedOff === true}
          disabled={work.busy}
          className={chip(handedOff === true)}
          onClick={() => setHandedOff(true)}
        >
          {t("Handed off", "已交给第三方")}
        </button>
      </div>
      {handedOff === false ? (
        <p className="text-sm text-slate-700">
          {t(
            "These cards return to unused stock. Listing them replaces their codes.",
            "这些卡片将回到未使用库存。重新挂售会更换卡密。",
          )}
        </p>
      ) : handedOff === true ? (
        <p className="text-sm text-slate-700">
          {t(
            "These cards move to Handed off. The recipient can redeem the same codes.",
            "这些卡片将移到「已交付第三方」，收卡人可以继续用原卡密兑换。",
          )}
        </p>
      ) : null}
    </SellingDialog>
  );
}

/** Redeem unused cards into the platform balance. */
export function RedeemCardsDialog({
  cards,
  work,
  onCancel,
  onDone,
}: {
  cards: Card[];
  work: Actions;
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  const total = faceTotal(cards);
  return (
    <SellingDialog
      title={t(`Redeem ${cards.length} card(s)`, `兑入余额 ${cards.length} 张`)}
      work={work}
      onCancel={onCancel}
      canSubmit={cards.length > 0}
      onSubmit={() =>
        void work.run(
          { action: "redeemCards", cardIds: cards.map((c) => c.id) },
          onDone,
        )
      }
      submit={t(`Redeem ${money(total)}`, `兑入 ${money(total)}`)}
    >
      <Summary
        rows={[
          ...byFace(cards).map(
            ({ faceMinor, items }) =>
              [
                `${faceLabel(faceMinor)} × ${items.length}`,
                money(faceMinor * items.length),
              ] as [React.ReactNode, React.ReactNode],
          ),
          [t("Credited to your balance", "兑入平台余额"), money(total), true],
        ]}
      />
      <p className="text-xs text-slate-500">
        {t(
          "The cards are used up and their codes stop working. The balance can issue new cards later.",
          "兑换后卡片作废、卡密失效；余额之后仍可重新制卡。",
        )}
      </p>
    </SellingDialog>
  );
}

/**
 * Takes handed-off cards back into ordinary unused stock. Confirms first:
 * once back, listing a card replaces its code and redeeming uses it up, so
 * the copy the third party holds stops working either way.
 */
export function ReclaimCardsDialog({
  cards,
  work,
  onCancel,
  onDone,
}: {
  cards: Card[];
  work: Actions;
  onCancel: () => void;
  onDone: () => void;
}) {
  const t = useVText();
  return (
    <SellingDialog
      title={t(`Take back ${cards.length} card(s)`, `收回 ${cards.length} 张卡`)}
      work={work}
      onCancel={onCancel}
      canSubmit={cards.length > 0}
      onSubmit={() =>
        void work.run(
          { action: "reclaimCards", cardIds: cards.map((c) => c.id) },
          onDone,
        )
      }
      submit={t("Take back", "确认收回")}
    >
      <Summary
        rows={[
          ...byFace(cards).map(
            ({ faceMinor, items }) =>
              [
                `${faceLabel(faceMinor)} × ${items.length}`,
                money(faceMinor * items.length),
              ] as [React.ReactNode, React.ReactNode],
          ),
          [t("Face value", "面额合计"), money(faceTotal(cards)), true],
        ]}
      />
      <p className={amberNote}>
        {t(
          "Only take cards back if the third-party sale fell through or the codes were returned. Once back, listing a card replaces its code and redeeming uses it up: either way the code the third party holds stops working.",
          "仅在第三方交易已取消或卡密已退回时收回。收回后再挂售会更换卡密，自己兑入会用掉这张卡，第三方手里的卡密都会随之失效。",
        )}
      </p>
      <p className="text-xs text-slate-500">
        {t(
          "The cards return to Unused with the same code until you list them.",
          "卡片回到「未使用」，挂售前卡密不变。",
        )}
      </p>
    </SellingDialog>
  );
}
