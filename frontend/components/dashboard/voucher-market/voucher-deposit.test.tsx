import "@/lib/heroui-test-stub";
import "@/lib/i18n-all";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { pendingVoucherBuy, voucherBuyCommand, type Listing } from "@/lib/market-vouchers";
import { useVoucherActions } from "./voucher-controls";
import { VoucherBuyDialog } from "./voucher-shop";
import { VoucherDeposit } from "./voucher-orders";

const listing: Listing = {
  id: "a".repeat(48), version: 2, stock: 10, sellerTag: "s", method: "Bank",
  currency: "USD", faceMinor: 1000, priceMinor: 500, multiplierBps: 5000, effectiveBps: 5000,
};
function Checkout() {
  const work = useVoucherActions("buyer");
  return <VoucherBuyDialog listing={listing} work={work} paymentMinutes={15} initialQuantity={2}
    pricing={{ minMultiplierBps: 5000, maxMultiplierBps: 15000, usdCnyRateMicros: null }}
    onChanged={() => {}} onClose={() => {}} onOrdered={() => {}} />;
}

test("new checkout selects deposit, pending checkouts keep the exact signed terms", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  let stored: string | null = null;
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (key: string) => key === `walletVoucher.buy.buyer.${listing.id}` ? stored : null,
  } });
  try {
    const render = () => renderToStaticMarkup(<LocaleProvider><Checkout /></LocaleProvider>);
    const html = render();
    assert.match(html, /type="checkbox"[^>]*checked/);
    assert.match(html, /Add to my balance on delivery/);
    assert.match(html, /Once the seller confirms the payment, .* goes straight into your balance/);
    assert.equal(voucherBuyCommand(null, listing, 2, true)?.deposit, true);
    assert.ok(!voucherBuyCommand(null, listing, 2, false)?.deposit);
    const legacy = { action: "buy", listingId: listing.id, version: 1, quantity: 1, priceMinor: 450 };
    for (const saved of [legacy, { ...legacy, deposit: true }, { ...legacy, deposit: false }]) {
      stored = JSON.stringify(saved);
      const pending = pendingVoucherBuy("buyer", listing.id);
      assert.ok(pending);
      for (const checked of [true, false]) {
        assert.equal(JSON.stringify(voucherBuyCommand(pending, listing, 4, checked)), stored);
      }
      assert.doesNotMatch(render(), /type="checkbox"|Add to my balance on delivery/);
    }
    stored = JSON.stringify({ ...legacy, deposit: "true" });
    assert.equal(pendingVoucherBuy("buyer", listing.id), null);
  } finally {
    if (previous) Object.defineProperty(globalThis, "sessionStorage", previous);
    else Reflect.deleteProperty(globalThis, "sessionStorage");
  }
});

test("order explains pending, completed and recoverable deposits", () => {
  const render = (state: string, deposit: boolean, depositedMinor: number, redeemable: boolean) =>
    renderToStaticMarkup(<LocaleProvider>
      <VoucherDeposit order={{ state, deposit, depositedMinor, lateState: null }} redeemable={redeemable} />
    </LocaleProvider>);
  assert.match(render("paid", true, 0, false), /Goes into your balance on delivery/);
  assert.match(render("delivered", true, 1000, false), /\$10.00 added to your balance.*href="\/account\/wallet\/".*View balance/);
  assert.match(render("delivered", true, 0, true), /Use the button below to redeem/);
  assert.equal(render("delivered", true, 0, false), "");
  assert.equal(render("delivered", false, 0, true), "");
});
