import assert from "node:assert/strict";
import test from "node:test";
import { interpolate, type MessageKey, type MessageValues } from "./i18n";
import { messages } from "./i18n-all";
import { canContinueTopup, channelHealthText, emptyTopupKey, parseTopupMethod, selectTopupChannel, topupHintKey, topupMethodOptions, unavailableMethodsText } from "./topup-methods";

test("only an explicit supported Router category can become a top-up method", () => {
  assert.equal(parseTopupMethod("crypto"), "crypto");
  assert.equal(parseTopupMethod("binance_pay"), "binance_pay");
  assert.equal(parseTopupMethod("alipay"), "alipay");
  for (const value of [undefined, null, "perpay", "dujiaopay", "unknown", "toString", {}]) {
    assert.equal(parseTopupMethod(value), null);
  }
});

test("each payment method appears once, represented by the first listed channel", () => {
  const options = topupMethodOptions([
    { id: "first", methodCategory: "crypto" },
    { id: "legacy-duplicate", methodCategory: "crypto" },
    { id: "unsupported", methodCategory: "unknown" },
    { id: "missing-category" },
    { id: "pp", methodCategory: "alipay" },
    { id: "other-site", methodCategory: "alipay" },
    { id: "binance", methodCategory: "binance_pay" },
  ]);
  assert.deepEqual(options.map((option) => [option.method, option.channel.id]), [["crypto", "first"], ["alipay", "pp"], ["binance_pay", "binance"]]);
});

const down = { method: "alipay", channel: { id: "a", availability: "down", reason: "fx_stale" } } as const;
const unstable = { method: "crypto", channel: { id: "c", availability: "unstable" } } as const;
const healthy = { method: "binance_pay", channel: { id: "b", availability: "ok" } } as const;

test("down stays visible, healthy beats a remembered failure, and a deliberate retry stays selected", () => {
  const options = [down, unstable, healthy];
  assert.equal(selectTopupChannel(options, "", "crypto"), "b");
  assert.equal(selectTopupChannel(options, "a", "alipay"), "b");
  assert.equal(selectTopupChannel(options, "c", "binance_pay"), "c");
  assert.equal(selectTopupChannel([down, unstable], "", "alipay"), "c");
  assert.equal(selectTopupChannel([down], "", "alipay"), "");
  assert.equal(emptyTopupKey(options), null);
  assert.equal(emptyTopupKey([down]), "marketWallet.allChannelsDown");
  assert.equal(emptyTopupKey([]), "marketWallet.noChannelHelp");
  assert.equal(topupHintKey(healthy.channel), null);
  assert.equal(topupHintKey({ availability: "down" }), "marketWallet.channelDown");
  assert.ok(canContinueTopup({ status: "pending", buyerAbandonedAt: null }));
  assert.ok(!canContinueTopup({ status: "pending", buyerAbandonedAt: "2026-12-29" }));
  assert.ok(!canContinueTopup({ status: "verifying", buyerAbandonedAt: null }));
});

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  test(`unavailable methods and owner status explain the cause in ${locale}`, () => {
    const zh = locale === "zh-CN";
    assert.match(t(topupHintKey(down.channel)!), zh ? /汇率暂时取不到/ : /exchange rate/);
    assert.match(t(topupHintKey(unstable.channel)!), zh ? /建议换一种/ : /another method/);
    assert.match(t(emptyTopupKey([down])!), zh ? /稍后再来/ : /try again later/);
    assert.match(t(emptyTopupKey([])!), zh ? /尚未启用/ : /not enabled/);
    assert.match(t("settings.wallet.availability.public_down"), zh ? /没有渠道/ : /no channel/);
    assert.match(unavailableMethodsText(["alipay"], t, locale), zh ? /支付宝现在收不了/ : /Alipay/);
    const status = channelHealthText({ enabled: false, stoppedAt: "2026-12-29T14:05:00", reason: "no_alipay_account" }, t);
    assert.match(status, /12-29 14:05/);
    assert.match(status, zh ? /没有可用的支付宝账号/ : /no Alipay account/);
    for (const channel of [healthy.channel, down.channel, unstable.channel]) {
      assert.ok(channelHealthText({ ...channel, enabled: true }, t).length > 0);
    }
  });
}
