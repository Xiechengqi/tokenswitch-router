import { voucherRead, type Card, type VoucherCardPage, type VoucherCommand } from "@/lib/market-vouchers";
import type { Actions } from "./voucher-controls";

/** The only cards a holder may redeem in bulk: unused, unfrozen and not handed off. */
export function voucherCardRedeemable(card: Card) {
  return card.state === "held" && !card.frozen && !card.handedOffAt && !card.handoffReviewAt;
}

type Run = Actions["run"];

/** Redeem matching held cards in commands of at most 100 cards. Each command
 * uses the existing write/receipt path; callers refresh and notify once at the end. */
export async function redeemVoucherCardsQuietly({
  query,
  run,
  onProgress,
}: {
  query: Record<string, string>;
  run: Run;
  onProgress?: (done: number) => void;
}): Promise<{ cards: number; minor: number }> {
  let cards = 0;
  let minor = 0;
  for (;;) {
    const page = await voucherRead<VoucherCardPage>("cards", { state: "held", before: "", ...query });
    const ids = page.items.filter(voucherCardRedeemable).map((card) => card.id).slice(0, 100);
    if (!ids.length) break;
    const receipt = await run({ action: "redeemCards", cardIds: ids } as VoucherCommand, undefined, { success: "", quiet: true });
    if (!receipt) break;
    const redeemed = receipt.quantity ?? ids.length;
    if (!redeemed) break;
    cards += redeemed;
    minor += receipt.creditedMinor ?? 0;
    onProgress?.(cards);
  }
  return { cards, minor };
}

/** All redeemable cards delivered by one order, for the amount on its button. */
export async function readOrderRedeemable(orderId: string) {
  let before = "";
  let count = 0;
  let minor = 0;
  do {
    const page = await voucherRead<VoucherCardPage>("cards", { search: orderId, state: "held", before });
    for (const card of page.items) {
      if (!voucherCardRedeemable(card)) continue;
      count += 1;
      minor += card.faceMinor;
    }
    before = page.next ?? "";
  } while (before);
  return { count, minor };
}
