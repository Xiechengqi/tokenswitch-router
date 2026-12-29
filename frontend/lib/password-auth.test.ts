import assert from "node:assert/strict";
import test from "node:test";
import {
  loginErrorKey,
  loginErrorText,
  passwordErrorKey,
  shouldPromptForPassword,
  validLoginPassword,
  sameLoginContext,
} from "./password-auth";
import { passwordMessagesEn, passwordMessagesZh } from "./password-messages";
import enCore from "./i18n-catalogs/en/core";
import zhCore from "./i18n-catalogs/zh-CN/core";
import { interpolate } from "./i18n";

test("email code failures have matching English and Chinese instructions", () => {
  for (const [code, en, zh] of [
    ["email_code_unavailable", "We couldn't send the code. Try again later, or use your password if you've set one.", "验证码没有发出，请稍后再试。设置过密码的，可以用密码登录。"],
    ["email_code_cooldown", "Wait 23s before requesting another code.", "请等23秒再发送。"],
    ["email_code_rate_limited", "Too many codes requested. Try again later.", "发送次数太多，请稍后再试。"],
    ["email_code_invalid", "That code isn't right. Check it and try again.", "验证码不对，请检查后重输。"],
    ["email_code_expired", "This code has expired. Request a new one.", "验证码已过期，请重新发送。"],
    ["email_code_attempts", "Too many wrong attempts. Request a new code.", "输错次数太多，请重新发送验证码。"],
  ]) {
    const key = loginErrorKey(code);
    assert.ok(key);
    assert.equal(interpolate(enCore[key], { seconds: 23 }), en);
    assert.equal(interpolate(zhCore[key], { seconds: 23 }), zh);
    assert.equal(loginErrorText({ code, details: { retryAfterSeconds: 23 } },
      (item, values) => interpolate(zhCore[item as keyof typeof zhCore], values)), zh);
  }
  for (const code of [undefined, "OTHER", "constructor", "__proto__"])
    assert.equal(loginErrorKey(code), undefined);
  // Without the number of seconds the server's own message is clearer.
  assert.equal(loginErrorText({ code: "email_code_cooldown" }, (key) => key), undefined);
});

test("credential replies survive token rotation but cannot overwrite another login or explicit logout", () => {
  const started = {
    loginEpoch: "login-one",
    email: "u@example.test",
    accessToken: "old",
    refreshToken: "old-refresh",
  };
  assert.equal(
    sameLoginContext(started, {
      ...started,
      accessToken: "rotated",
      refreshToken: "rotated-refresh",
    }),
    true,
  );
  assert.equal(
    sameLoginContext(started, { ...started, loginEpoch: "login-two" }),
    false,
  );
  assert.equal(
    sameLoginContext(started, { ...started, email: "another@example.test" }),
    false,
  );
  assert.equal(
    sameLoginContext(started, { loginEpoch: null, email: null }),
    false,
  );
  assert.equal(
    sameLoginContext({ accessToken: "legacy" }, { accessToken: "legacy" }),
    true,
  );
  assert.equal(
    sameLoginContext({ accessToken: "legacy" }, { accessToken: "another" }),
    false,
  );
});

test("only accounts without a password or an explicit reset intent need the OTP completion prompt", () => {
  assert.equal(shouldPromptForPassword({}), false);
  assert.equal(shouldPromptForPassword({}, true), false);
  const password = {
    hasPassword: false,
    version: 0,
    loginEventId: "real-email-login",
  };
  assert.equal(shouldPromptForPassword({ password }), true);
  assert.equal(
    shouldPromptForPassword({ password: { ...password, hasPassword: true } }),
    false,
  );
  assert.equal(
    shouldPromptForPassword(
      { password: { ...password, hasPassword: true } },
      true,
    ),
    true,
  );
});

test("password policy accepts 6–128 Unicode characters without arbitrary composition rules", () => {
  for (const value of [
    "123456",
    "1234567",
    "12345678",
    "  ab  ",
    "  long password  ",
    "correct horse battery staple",
    "密".repeat(6),
    "🔑".repeat(6),
    "a".repeat(128),
    "🔑".repeat(128),
  ]) {
    assert.equal(validLoginPassword(value), true);
  }
  for (const value of [
    "",
    "short",
    "🔑".repeat(5),
    " ".repeat(6),
    "\u2003".repeat(6),
    "invalid\nlong password",
    "invalid\u007flong password",
    "abc\0def",
    "a".repeat(129),
    "🔑".repeat(129),
  ]) {
    assert.equal(validLoginPassword(value), false);
  }
});

test("the password dialog explains notifications and transfers without a waiting period", () => {
  const key = "auth.password.emailNotice";
  const en = "We'll notify you that the password changed (the password is not included). Your password also confirms transfers.";
  const zh = "修改后会发送通知（不含密码）。登录密码也用于确认转账。";
  assert.deepEqual([passwordMessagesEn[key], enCore[key]], [en, en]);
  assert.deepEqual([passwordMessagesZh[key], zhCore[key]], [zh, zh]);
});

test("password copy and structured errors have complete English and Chinese resources", () => {
  assert.deepEqual(
    Object.keys(passwordMessagesEn).sort(),
    Object.keys(passwordMessagesZh).sort(),
  );
  assert.equal(
    passwordMessagesZh["auth.password.unavailable"],
    "当前用户不能使用密码登录，请使用验证码登录后，再设置登录密码。",
  );
  assert.match(passwordMessagesEn["auth.password.policy"], /6–128/);
  assert.match(passwordMessagesZh["auth.password.policy"], /6–128/);
  for (const [key, english] of Object.entries(passwordMessagesEn)) {
    assert.ok(english.trim());
    assert.ok(
      passwordMessagesZh[key as keyof typeof passwordMessagesEn].trim(),
    );
  }
  assert.equal(
    passwordErrorKey("password_session_changed"),
    "auth.password.sessionChanged",
  );
  for (const unknown of [undefined, "OTHER", "__proto__", "constructor"])
    assert.equal(passwordErrorKey(unknown), undefined);
});

test("password proof instructions and errors agree in both source and shipped catalogs", () => {
  assert.equal(passwordErrorKey("current_password_invalid"), "auth.password.currentInvalid");
  assert.equal(passwordErrorKey("password_proof_required"), "auth.password.proof");
  for (const [key, en, zh] of [
    ["auth.password.current", "Current password", "当前密码"],
    ["auth.password.changeByCode", "Forgot it? Use an email code", "忘记了？用邮箱验证码"],
    ["auth.password.useCurrent", "Use current password", "用当前密码"],
    ["auth.password.proof", "To protect your account, confirm it's you first.", "为了账号安全，请先验证是你本人。"],
    ["auth.password.currentInvalid", "Current password is incorrect.", "当前密码不对。"],
    ["auth.password.updateRateLimited", "Too many attempts. Try again in 15 minutes.", "尝试次数太多，请 15 分钟后再试。"],
    ["auth.password.sendFailed", "We couldn't send the code. Use your current password or try again later.", "验证码没有发出。请用当前密码，或稍后再试。"],
    ["auth.password.setupSendFailed", "We couldn't send the code, so you can't set a password yet. Try again later or contact the operator.", "验证码没有发出，暂时不能设置密码。请稍后再试，或联系站长。"],
  ] as const) {
    assert.deepEqual([passwordMessagesEn[key], enCore[key]], [en, en]);
    assert.deepEqual([passwordMessagesZh[key], zhCore[key]], [zh, zh]);
  }
});
