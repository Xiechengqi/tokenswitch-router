import assert from "node:assert/strict";
import test from "node:test";
import { canContactSeller, leaseSeller, telegramUrl, validContacts } from "./seller-contact";

test("only Telegram usernames become links", () => {
  const link = (handle: string) => telegramUrl({ channel: "telegram", handle });
  assert.equal(link("@Ab_12"), "https://t.me/Ab_12");
  assert.equal(link("Ab_12"), "https://t.me/Ab_12");
  assert.equal(link("A".repeat(32)), "https://t.me/" + "A".repeat(32));
  for (const handle of [
    "abcd", "A".repeat(33), "1abcd", "_abcd", "@@abcde", "a bcd", " abcde", "abcde ",
    "https://t.me/abcde", "javascript:alert(1)", "abcde/path", "ab中文cd",
  ]) assert.equal(link(handle), null);
  for (const channel of ["wechat", "custom"]) {
    assert.equal(telegramUrl({ channel, handle: "@Ab_12" }), null);
  }
});

test("blank rows block saving but removing all rows is allowed", () => {
  const contact = { channel: "wechat", handle: "abcd" };
  assert.equal(validContacts([]), true);
  assert.equal(validContacts([contact]), true);
  for (const handle of ["", "  \t", "　"]) {
    assert.equal(validContacts([contact, { ...contact, handle }]), false);
  }
});

test("hide Contact seller when missing, keep the Client room when the list is empty", () => {
  assert.equal(canContactSeller(undefined), false);
  assert.equal(canContactSeller(null), false);
  assert.equal(canContactSeller({ installationId: "", contacts: [] }), false);
  const lease = { installationId: "physical-client", sellerContacts: [] };
  assert.equal(canContactSeller(leaseSeller({ installationId: lease.installationId })), false);
  assert.equal(canContactSeller(leaseSeller({ ...lease, selfRental: true })), false);
  assert.equal(canContactSeller(leaseSeller(lease)), true);
  assert.deepEqual(leaseSeller(lease), { installationId: "physical-client", contacts: [] });
});
