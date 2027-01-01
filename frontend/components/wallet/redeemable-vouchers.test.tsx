import "@/lib/heroui-test-stub";
import "@/lib/i18n-all";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { LowBalance, type Spend } from "@/components/market/token/common";
import type { MarketWallet, UpcomingCharges } from "@/lib/market-wallet-api";
import { walletTaskTab } from "@/lib/wallet-view";
import { WalletBalanceHero } from "./wallet-balance-hero";
import { WalletUpcomingCharges } from "./upcoming-charges";

const units = "172800000";
const render = (children: React.ReactNode) => renderToStaticMarkup(<LocaleProvider>{children}</LocaleProvider>);

test("the wallet offers redemption on the balance and only beside an upcoming shortfall", () => {
  const wallet: MarketWallet = { assetCode: "USD", postedUnits: "0", availableUnits: "0", heldUnits: "0",
    version: 3, mode: "enabled", canTopup: true, hasWalletActivity: true };
  const plan: UpcomingCharges = { items: [], shortfallUnits: "8640000", totalUnits: "8640000",
    firstShortfallMs: 1800000000000, recentTokenSpend: false };
  const hero = (redeemableVoucherUnits?: string) =>
    render(<WalletBalanceHero wallet={{ ...wallet, redeemableVoucherUnits }} onRedeem={() => {}} />);
  const charges = (redeemableVoucherUnits?: string, covered = false) =>
    render(<WalletUpcomingCharges plan={covered ? { ...plan, firstShortfallMs: null } : plan}
      onTopup={() => {}} onRedeem={() => {}} redeemableVoucherUnits={redeemableVoucherUnits} />);
  assert.match(hero(units), /\$20.00 in unredeemed vouchers.*Redeem/);
  assert.equal(hero("0"), hero());
  assert.doesNotMatch(hero(), /unredeemed/);
  assert.match(charges(units), /Top up.*Redeem \$20.00 in vouchers/);
  assert.equal(charges("0"), charges());
  assert.doesNotMatch(charges(units, true), /Redeem/);
  assert.equal(walletTaskTab("redeem"), "redeem");
  assert.equal(walletTaskTab("transfer"), "send");
  assert.equal(walletTaskTab("sell"), "sell");
  assert.equal(walletTaskTab(null), null);
});

test("all balance warnings retain top-up and offer redemption except a remaining trial", () => {
  const trial = { used: true, remainingUnits: "0", expiresMs: null };
  const base: Spend = { level: "out", availableUnits: "0", perDayUnits: "8640000", hoursLeft: null };
  for (const patch of [{}, { level: "low" }, { level: "busy" }, { perDayUnits: "0" }, { trial }] as Partial<Spend>[]) {
    const banner = (redeemableVoucherUnits?: string) =>
      render(<LowBalance spend={{ ...base, ...patch, redeemableVoucherUnits }} />);
    const html = banner(units);
    assert.match(html, /top up/i);
    assert.match(html, /You have \$20.00 in unredeemed vouchers\. .*href="\/account\/wallet\/\?task=redeem".*Redeem them/);
    assert.equal(banner("0"), banner());
    assert.doesNotMatch(banner(), /unredeemed|task=redeem/);
  }
  assert.doesNotMatch(render(<LowBalance spend={{ ...base, trial: { ...trial, used: false },
    redeemableVoucherUnits: units }} />), /unredeemed|task=redeem/);
});
