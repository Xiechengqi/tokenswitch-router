import { test } from "node:test";
import assert from "node:assert/strict";
import { ownerAlertEmailHint } from "./alerting";
import { deliveryFailureCount, deliveryState, deliveryLabels, emailHealthWarning, providerFailureCount } from "./market-notification-diagnostics";

test("API acceptance is distinct from actual delivery, including legacy records", () => {
  for (const status of ["accepted", "delayed", "failed", "delivered"]) {
    assert.equal(deliveryState({ channel: "email", submissionStatus: "sent", providerStatus: status }), status);
  }
  assert.equal(deliveryState({ channel: "email", submissionStatus: "sent", providerStatus: null }), "untracked");
  assert.equal(deliveryState({ channel: "email", submissionStatus: "uncertain", providerStatus: null }), "uncertain");
  assert.notEqual(deliveryLabels["zh-CN"].accepted, deliveryLabels["zh-CN"].delivered);
});
test("provider failures include bounce, complaint and rejection, not delayed delivery", () => {
  assert.equal(providerFailureCount({ failed: 6, bounced: 2, complained: 1, suppressed: 1, delayed: 19, delivered: 385 }), 10);
  assert.equal(providerFailureCount({}), 0);
  assert.deepEqual(Object.keys(deliveryLabels.en).sort(), Object.keys(deliveryLabels["zh-CN"]).sort());
});

test("failure totals include submissions rejected before provider acceptance", () => {
  const submissions = { failed: 134, uncertain: 190, queued: 53 };
  assert.equal(deliveryFailureCount({ submissions, provider: {} }), 134);
  assert.equal(deliveryFailureCount({ submissions, provider: { bounced: 2, complained: 1, failed: 4, suppressed: 1, delayed: 7 } }), 142);
  assert.equal(deliveryFailureCount({ submissions: {}, provider: {} }), 0);
});

test("only active email failures show localized guidance", () => {
  const healthy = { failingSince: null, consecutiveFailures: 0, lastAcceptedAt: "2026-12-29T08:00:00Z", reason: null };
  for (const locale of ["zh-CN", "en"] as const) {
    assert.equal(emailHealthWarning(undefined, locale), null);
    assert.equal(emailHealthWarning({ ...healthy, lastAcceptedAt: null }, locale), null);
    assert.equal(emailHealthWarning(healthy, locale), null);
  }
  for (const [reason, zh, en] of [
    ["credentials", "更换 Resend 密钥", "Replace the Resend API key"],
    ["domain", "验证发件域名", "verify the domain"],
    ["quota", "等待额度重置", "quota to reset"],
    ["unreachable", "Resend 状态页", "Resend status page"],
  ] as const) {
    const failing = { ...healthy, failingSince: "2026-12-29T08:01:00Z", consecutiveFailures: 1, reason };
    const chinese = emailHealthWarning(failing, "zh-CN");
    const english = emailHealthWarning(failing, "en");
    assert.ok(chinese?.includes(zh) && chinese.includes("测试邮件") && !chinese.includes("。 "));
    assert.ok(english?.includes(en) && english.includes("test email"));
    assert.equal(emailHealthWarning({ ...failing, consecutiveFailures: 0 }, "en"), null);
  }
});

test("operator mail guidance never exposes full recipient or rejected addresses", () => {
  const mail = { enabled: true, configured: true, down: false, count: 2, first: "operator@example.test", issues: [] };
  for (const locale of ["zh-CN", "en"] as const) {
    for (const [state, address] of [
      [mail, "o***@example.test"],
      [{ ...mail, issues: ["failed@example.test", "invalid"] }, "f***@example.test"],
      [{ ...mail, configured: false }, ""],
      [{ ...mail, count: 0, first: null }, ""],
    ] as const) {
      const { text } = ownerAlertEmailHint(state, locale, false);
      assert.ok(text.includes(address));
      assert.doesNotMatch(text, /operator@|failed@|invalid|。 /);
      if (!address) assert.ok(!text.includes("@"));
    }
  }
});
