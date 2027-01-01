import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type AppLocale } from "@/lib/i18n-all";
import { SetupCard, SetupCheck, setupState, showSetup, type Setup } from "./setup-check";

const ok: Setup = {
  enabled: true, checking: false, initializing: false, domain: "router.example:8443",
  web: "passed", api: "passed", share: "passed", ssh: "passed",
  sshHost: "203.0.113.12", sshPort: 2223, mail: "passed", client: true,
};

function render(data: Setup, locale: AppLocale) {
  return renderToStaticMarkup(<SetupCard data={data} busy={false} onRefresh={() => {}} onDismiss={() => {}}
    t={(key, values) => {
      const text = messages[locale][key];
      assert.ok(text, `${locale} ${key}`);
      return interpolate(text, values);
    }} />);
}

test("only the authenticated Router owner mounts the component that requests checks", () => {
  const admin = { authenticated: true, user: { id: "u", email: "u@example.test" }, isAdmin: true };
  for (const home of [true, false]) {
    for (const session of [null, admin, { ...admin, isAdmin: false }, { ...admin, canManageFinance: false },
      { ...admin, authenticated: false, canManageFinance: true }]) {
      assert.equal(SetupCheck({ session, home }), null);
    }
    assert.ok(SetupCheck({ session: { ...admin, canManageFinance: true }, home }));
  }
});

test("no home card for a healthy site, its initial samples or localhost", () => {
  assert.equal(showSetup(ok, true, null), false);
  assert.equal(showSetup({ ...ok, initializing: true, web: "pending", api: "pending", share: "pending", ssh: "pending", mail: "pending" }, true, null), false);
  assert.equal(showSetup({ ...ok, web: "pending" }, true, null), true);
  assert.equal(showSetup(ok, false, []), true);
  for (const home of [true, false]) assert.equal(showSetup({ enabled: false }, home, null), false);
});

test("a dismissal lasts through partial recovery but a new failure even in the same row reopens it", () => {
  const old = { ...ok, api: "failed", client: false } as const;
  const dismissed = setupState(old).failed;
  assert.equal(showSetup(old, true, dismissed), false);
  assert.equal(showSetup({ ...old, client: true }, true, dismissed), false);
  assert.equal(showSetup({ ...old, share: "failed" }, true, dismissed), true);
  assert.equal(showSetup({ ...ok, mail: "not_sent" }, true, null), true);
  assert.equal(showSetup({ ...ok, mail: "not_sent" }, true, []), false);
  assert.equal(showSetup({ ...ok, mail: "credentials" }, true, []), true);
  assert.equal(showSetup(old, false, dismissed), true);
});

test("any failed address wins over pending, and both must pass", () => {
  for (const api of ["pending", "passed", "failed"] as const) {
    for (const share of ["pending", "passed", "failed"] as const) {
      const { group } = setupState({ ...ok, api, share });
      assert.equal(group, [api, share].includes("failed") ? "failed" : api === "passed" && api === share ? "passed" : "pending");
    }
  }
});

test("five rows, three status labels, repairs, links and copyable addresses in both languages", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const html = render({ ...ok, api: "failed", share: "failed", ssh: "unreachable", mail: "not_sent", client: false }, locale);
    assert.equal(html.match(/<li\b/g)?.length, 5);
    for (const text of ["https://router.example:8443/v1/healthz", "api.router.example", "*.router.example",
      "203.0.113.12:2223", "nc -vz 203.0.113.12 2223", "Cloudflare", "/settings?section=email", "/?install=client",
      ...(locale === "en" ? ["Site setup", "Passed", "Failed", "Pending", "Dismiss for now", "Send a test email"]
        : ["开站检查", "通过", "没通过", "还没结果", "先不管", "发一封测试邮件"])]) {
      assert.ok(html.includes(text), text);
    }
    assert.doesNotMatch(html, /握手|探针|回环|\{[a-z]+\}|home\.setup\./);
    for (const mail of ["passed", "pending", "unconfigured", "credentials", "domain", "quota", "unreachable", "rejected"] as const) {
      render({ ...ok, web: "failed", ssh: "not_ssh", mail }, locale);
    }
    render({ ...ok, ssh: "invalid" }, locale);
  }
  const setupKeys = (locale: AppLocale) => Object.keys(messages[locale]).filter(k => k.startsWith("home.setup.")).sort();
  assert.deepEqual(setupKeys("en"), setupKeys("zh-CN"));
});
