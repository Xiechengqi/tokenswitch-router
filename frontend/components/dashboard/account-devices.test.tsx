import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ApiError, getLoginDevices, signOutDevice, signOutOtherDevices, type LoginDevice } from "@/lib/api";
import { interpolate, type MessageKey, type MessageValues } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import { AccountDevices } from "./account-devices";

const device = (id: string, extra: Partial<LoginDevice> = {}): LoginDevice => ({
  id, label: "Chrome · Windows", country: "US", method: "password",
  signedInAt: "2026-12-30T08:00:00Z", lastUsedAt: "2026-12-31T08:00:00Z", current: false, parked: false, ...extra,
});
const mine = device("this", { current: true, country: null, method: "email" });

/** The section as it looks with the given state, in the order its hooks read it. */
function section(ctx: TestContext, locale: "zh-CN" | "en", devices?: LoginDevice[], loadFailed = false, error = "", busy = "", confirming = false) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const state: unknown[] = [devices, loadFailed, error, busy, confirming];
  ctx.mock.method(React, "useContext", () => ({ t, locale }));
  ctx.mock.method(React, "useState", (initial: unknown) => [state.length ? state.shift() : initial, () => {}]);
  const html = renderToStaticMarkup(<AccountDevices passwordLabel={t("auth.password.changeTitle")} openPassword={() => {}} />);
  ctx.mock.restoreAll();
  return { html, text: html.replace(/<[^>]*>/g, " ").replace(/\s+/g, " "), t };
}

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  test(`signed-in devices list this one first and never offer to sign it out (${locale})`, ctx => {
    const { html, text, t } = section(ctx, locale, [
      mine, device("phone", { label: "Safari · iPhone", parked: true }), device("odd", { label: null, country: "zz<", method: "legacy" }),
    ]);
    assert.match(html, /id="devices"/);
    assert.ok(text.indexOf(t("account.devices.current")) < text.indexOf("Safari · iPhone"));
    assert.ok(text.includes(zh ? "美国" : "United States"));
    assert.ok(text.includes(zh ? "未知设备" : "Unknown device"));
    assert.ok(text.includes(t("account.devices.parked")) && text.includes(t("account.devices.method.email")));
    assert.ok(!text.includes("legacy") && !text.includes("zz"));
    const labels = Array.from(html.matchAll(/<button aria-label="([^"]+)"/g), hit => hit[1]);
    assert.deepEqual(labels, ["Safari · iPhone", zh ? "未知设备" : "Unknown device"].map(name => t("account.devices.signOutDevice", { device: name })));
    assert.ok(text.includes(t("account.devices.signOutOthers")) && !text.includes(t("account.devices.onlyCurrent")));
    assert.ok(text.includes(t("auth.password.changeTitle")));
  });

  test(`the section explains an only device, a failed load and a failed sign-out (${locale})`, ctx => {
    const only = section(ctx, locale, [mine]);
    assert.ok(only.text.includes(only.t("account.devices.onlyCurrent")));
    assert.ok(!only.text.includes(only.t("account.devices.signOutOthers")));
    const failed = section(ctx, locale, undefined, true);
    assert.ok(failed.text.includes(failed.t("account.devices.loadFailed")) && failed.text.includes(failed.t("common.retry")));
    assert.ok(!failed.text.includes(failed.t("common.loading")));
    const kept = section(ctx, locale, [mine, device("other")], false, "offline");
    assert.ok(kept.text.includes("offline") && kept.html.includes(kept.t("account.devices.signOutDevice", { device: "Chrome · Windows" })));
    const confirm = section(ctx, locale, [mine, device("other")], false, "", "", true);
    assert.ok(confirm.text.includes(zh ? "其他浏览器需要重新登录。API Key 不受影响。" : "Other browsers will need to sign in again. API keys keep working."));
  });
}

test("device requests name one device or all others and reject a malformed list", async ctx => {
  const calls: string[] = [];
  let body: unknown = { devices: [mine] };
  let status = 200;
  ctx.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    assert.equal(init.cache, "no-store");
    calls.push(`${init.method} ${url}`);
    return Response.json(body, { status });
  });
  assert.deepEqual(await getLoginDevices(), [mine]);
  assert.deepEqual(await signOutDevice("a/b"), [mine]);
  assert.deepEqual(await signOutOtherDevices(), [mine]);
  assert.deepEqual(calls, ["GET /v1/auth/devices", "POST /v1/auth/devices/a%2Fb/sign-out", "POST /v1/auth/devices/sign-out-others"]);
  body = {};
  await assert.rejects(getLoginDevices());
  status = 404;
  await assert.rejects(signOutDevice("gone"), (e: unknown) => e instanceof ApiError && e.status === 404);
});
