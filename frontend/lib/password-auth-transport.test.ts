import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import Module from "node:module";
import test, { type TestContext } from "node:test";
import React from "react";
import {
  AuthError,
  authFetch,
  readAuthState,
  requestEmailCode,
  syncLoginRequests,
  updateLoginPassword,
  verifyEmailCode,
  type AuthState,
} from "./auth";
import { interpolate, type MessageValues } from "./i18n";
import zhCore from "./i18n-catalogs/zh-CN/core";

const key = "tokenswitch_router_auth_v2";
const initial: AuthState = {
  loginEpoch: "original-login",
  email: "original@example.test",
  accessToken: "original-access",
  refreshToken: "original-refresh",
  expiresAt: "2099-01-01T00:00:00Z",
};

async function withAuthEnvironment(
  run: (setState: (state: AuthState) => void) => Promise<void>,
) {
  const originals = new Map(
    ["window", "localStorage", "fetch"].map((name) => [
      name,
      Object.getOwnPropertyDescriptor(globalThis, name),
    ]),
  );
  const entries = new Map([[key, JSON.stringify(initial)]]);
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: new EventTarget(),
  });
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (name: string) => entries.get(name) ?? null,
      setItem: (name: string, value: string) => entries.set(name, value),
    },
  });
  try {
    await run((state) => entries.set(key, JSON.stringify(state)));
  } finally {
    for (const [name, descriptor] of originals) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else Reflect.deleteProperty(globalThis, name);
    }
  }
}

for (const [name, replacement] of [
  [
    "another account",
    {
      ...initial,
      loginEpoch: "another-login",
      email: "another@example.test",
      accessToken: "another-access",
      refreshToken: "another-refresh",
    },
  ],
  [
    "a fresh login to the same account",
    { ...initial, loginEpoch: "fresh-login" },
  ],
  ["explicit logout", { email: null, loginEpoch: null }],
] as const) {
  test(`password update cannot retry a 401 under ${name}`, async () => {
    await withAuthEnvironment(async (setState) => {
      let requests = 0;
      globalThis.fetch = async () => {
        requests++;
        setState(replacement);
        return Response.json({}, { status: 401 });
      };
      await assert.rejects(
        updateLoginPassword("new secure password", 0),
        (error: unknown) =>
          error instanceof AuthError &&
          error.code === "password_session_changed",
      );
      assert.equal(
        requests,
        1,
        "never send the credential body with another session",
      );
      assert.deepEqual(readAuthState(), replacement);
    });
  });
}

test("password update stays bound to its account while refreshing an expired token", async () => {
  await withAuthEnvironment(async (setState) => {
    setState({ ...initial, expiresAt: "2000-01-01T00:00:00Z" });
    const requests: string[] = [];
    globalThis.fetch = async (url) => {
      requests.push(String(url));
      setState({
        ...initial,
        loginEpoch: "another-login",
        email: "another@example.test",
        accessToken: "another-access",
        refreshToken: "another-refresh",
      });
      return Response.json({
        accessToken: "refreshed-original-access",
        refreshToken: "refreshed-original-refresh",
        expiresAt: "2099-01-01T00:00:00Z",
        refreshExpiresAt: "2099-02-01T00:00:00Z",
      });
    };
    await assert.rejects(
      updateLoginPassword("new secure password", 0),
      (error: unknown) =>
        error instanceof AuthError && error.code === "password_session_changed",
    );
    assert.deepEqual(requests, ["/v1/auth/session/refresh"]);
    assert.equal(readAuthState().accessToken, "another-access");
  });
});

test("password update can retry normal token rotation within the same login", async () => {
  await withAuthEnvironment(async (setState) => {
    const authorizations: (string | null)[] = [];
    globalThis.fetch = async (_url, options) => {
      authorizations.push(new Headers(options?.headers).get("Authorization"));
      if (authorizations.length === 1) {
        setState({
          ...initial,
          accessToken: "rotated-access",
          refreshToken: "rotated-refresh",
        });
        return Response.json({}, { status: 401 });
      }
      return Response.json({
        user: { id: "original-user", email: initial.email },
        accessToken: "replacement-access",
        refreshToken: "replacement-refresh",
        expiresAt: "2099-01-01T00:00:00Z",
        refreshExpiresAt: "2099-02-01T00:00:00Z",
      });
    };
    await updateLoginPassword("new secure password", 0);
    assert.deepEqual(authorizations, [
      "Bearer original-access",
      "Bearer rotated-access",
    ]);
    assert.equal(readAuthState().accessToken, "replacement-access");
    assert.equal(readAuthState().email, initial.email);
  });
});

test("password updates send only two-field form data and its version, never an old password", async () => {
  await withAuthEnvironment(async () => {
    globalThis.fetch = async (_url, options) => {
      assert.deepEqual(JSON.parse(String(options?.body)), {
        newPassword: "valid6",
        expectedVersion: 3,
      });
      return Response.json({
        user: { id: "original-user", email: initial.email },
        accessToken: "replacement-access",
        refreshToken: "replacement-refresh",
        expiresAt: "2099-01-01T00:00:00Z",
        refreshExpiresAt: "2099-02-01T00:00:00Z",
      });
    };
    await updateLoginPassword("valid6", 3);
  });
});

for (const status of [200, 401]) {
  test(`ordinary requests discard a ${status} after an account switch without replaying writes`, async () => {
    await withAuthEnvironment(async setState => {
      const calls: string[] = [];
      globalThis.fetch = async (_url, options) => {
        calls.push(new Headers(options?.headers).get("authorization") ?? "");
        setState({ ...initial, email: "b@example.test", loginEpoch: "b", accessToken: "b-access" });
        return Response.json({}, { status });
      };
      await assert.rejects(
        authFetch("/v1/test-only", { method: "POST", body: "{}" }),
        (error: unknown) => status === 401
          ? error instanceof AuthError && error.code === "password_session_changed"
          : error instanceof DOMException && error.name === "AbortError",
      );
      assert.deepEqual(calls, ["Bearer original-access"]);
      assert.equal(readAuthState().email, "b@example.test");
    });
  });
}

test("ordinary reads may retry a rotation within the same login", async () => {
  await withAuthEnvironment(async setState => {
    const calls: string[] = [];
    globalThis.fetch = async (_url, options) => {
      calls.push(new Headers(options?.headers).get("authorization") ?? "");
      setState({ ...initial, accessToken: "rotated", refreshToken: "replacement" });
      return Response.json({}, { status: calls.length === 1 ? 401 : 200 });
    };
    assert.equal((await authFetch("/v1/test-only")).status, 200);
    assert.deepEqual(calls, ["Bearer original-access", "Bearer rotated"]);
  });
});

test("an expired bearer never falls back to the browser cookie after a failed refresh", async () => {
  await withAuthEnvironment(async setState => {
    setState({ ...initial, expiresAt: "2000-01-01T00:00:00Z" });
    const calls: string[] = [];
    globalThis.fetch = async input => {
      calls.push(String(input));
      return new Response(null, { status: 503 });
    };
    assert.equal((await authFetch("/private", { method: "POST" })).status, 401);
    assert.deepEqual(calls, ["/v1/auth/session/refresh"]);
  });
});

test("a switch cancels in-flight response bodies, while token rotation keeps them open", async () => {
  await withAuthEnvironment(async setState => {
    syncLoginRequests(initial);
    const caller = new AbortController();
    let stream: AbortSignal | undefined;
    globalThis.fetch = async (_url, options) => {
      stream = options?.signal ?? undefined;
      return Response.json({});
    };
    await authFetch("/private-stream", { signal: caller.signal });
    syncLoginRequests({ ...initial, accessToken: "rotated" });
    assert.equal(stream?.aborted, false);
    setState({ ...initial, loginEpoch: "other", email: "b@example.test" });
    // Another tab already wrote the new login. This tab's storage event
    // has yet to run, so the old UI cannot authorize work with it.
    await assert.rejects(authFetch("/old-form", { method: "POST" }), { name: "AbortError" });
    syncLoginRequests(readAuthState());
    assert.equal(stream?.aborted, true);
    assert.equal(caller.signal.aborted, false);
    await authFetch("/another-stream", { signal: caller.signal });
    assert.equal(stream?.aborted, false);
    caller.abort();
    assert.equal(stream?.aborted, true);
  });
});

function testDevice() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    authDeviceId: "test-browser",
    publicKey: publicKey.export({ type: "spki", format: "der" }).toString("base64"),
    privateKey: privateKey.export({ type: "pkcs8", format: "der" }).toString("base64"),
  };
}

test("email requests and verification preserve the API code, message and cooldown", async () => {
  await withAuthEnvironment(async (setState) => {
    const identity = testDevice();
    setState(identity);
    const cooldown = "verification email cooldown active, retry in 23s";
    globalThis.fetch = async (url) => {
      if (url === "/v1/auth/accounts") return Response.json({ accounts: [], revision: "1" });
      if (url === "/v1/auth/email/request-code") return Response.json({
        message: cooldown, code: "email_code_cooldown", details: { retryAfterSeconds: 23 },
      }, { status: 429 });
      assert.equal(url, "/v1/auth/email/verify-code");
      return Response.json({ message: "invalid verification code", code: "email_code_invalid" }, { status: 401 });
    };
    await assert.rejects(requestEmailCode("login@example.test"), (e) =>
      e instanceof AuthError && e.message === cooldown && e.code === "email_code_cooldown" &&
      e.details?.retryAfterSeconds === 23);
    await assert.rejects(verifyEmailCode("login@example.test", "123456", identity), (e) =>
      e instanceof AuthError && e.message === "invalid verification code" && e.code === "email_code_invalid");
  });
});

type Field = {
  children?: React.ReactNode;
  name?: string;
  type?: string;
  role?: string;
  value?: string;
  autoComplete?: string;
  "aria-pressed"?: boolean;
  "aria-label"?: string;
  onChange?: (input: string | { target: { value: string } }) => void;
  onClick?: () => void | Promise<void>;
  onPress?: () => void;
  onSubmit?: (event: { preventDefault: () => void }) => void;
};

/** HeroUI ships ES modules only, which tsx cannot require here. These tests never render its parts, so names are enough. */
async function withoutHeroUi<T>(load: () => Promise<T>): Promise<T> {
  const loader = Module as unknown as { _load: (request: string, ...rest: unknown[]) => unknown };
  const original = loader._load;
  const parts = Object.fromEntries(["Alert", "Button", "Form", "Input", "InputOTP", "Modal", "REGEXP_ONLY_DIGITS"]
    .map((name) => [name, Object.assign(() => null, { Group: () => null, Slot: () => null })]));
  loader._load = function (request, ...rest) {
    return request === "@heroui/react" ? parts : original.call(this, request, ...rest);
  };
  try {
    return await load();
  } finally {
    loader._load = original;
  }
}

/** Runs a page's own handlers without mounting a browser or rendering HeroUI internals. */
function formHarness(ctx: TestContext, render: () => React.ReactNode, state: unknown[] = []) {
  const refs: { current: unknown }[] = [];
  let index = 0;
  let refIndex = 0;
  ctx.mock.method(React, "useState", (initial: unknown) => {
    const slot = index++;
    if (!(slot in state)) state[slot] = initial;
    return [state[slot], (next: unknown) => { state[slot] = next; }];
  });
  ctx.mock.method(React, "useEffect", () => {});
  ctx.mock.method(React, "useCallback", (callback: unknown) => callback);
  ctx.mock.method(React, "useSyncExternalStore", (_subscribe: unknown, snapshot: () => unknown) => snapshot());
  ctx.mock.method(React, "useRef", (current: unknown) => refs[refIndex++] ??= { current });
  ctx.mock.method(React, "useContext", () => ({
    locale: "zh-CN",
    t: (key: keyof typeof zhCore, values?: MessageValues) => interpolate(zhCore[key], values),
  }));
  function fields(node: React.ReactNode): Field[] {
    return React.Children.toArray(node).flatMap((child) =>
      React.isValidElement<Field>(child) ? [child.props, ...fields(child.props.children)] : []);
  }
  return (predicate: (field: Field) => boolean) => {
    index = 0;
    refIndex = 0;
    return fields(render()).find(predicate);
  };
}

test("the login form keeps the email on password fallback and the code on failed resend", async (ctx) => {
  const { LoginForm } = await withoutHeroUi(() => import("../components/auth/login-dialog"));
  const find = formHarness(ctx, () => LoginForm({ inline: true }));
  const email = () => find((f) => f.name === "email");
  const otp = () => find((f) => f["aria-label"] === "验证码");
  const link = () => find((f) => f.children === "用密码登录");
  const submit = () => find((f) => !!f.onSubmit)!.onSubmit!({ preventDefault() {} });
  const alert = () => find((f) => f.role === "alert")?.children;

  await withAuthEnvironment(async (setState) => {
    setState(testDevice());
    let failure = "unknown_error";
    globalThis.fetch = async (url) => {
      assert.equal(url, "/v1/auth/email/request-code");
      return failure
        ? Response.json({ code: failure, message: "original message" }, { status: 503 })
        : Response.json({ maskedDestination: "l***@example.test" });
    };
    email()!.onChange!({ target: { value: "Login@example.test" } });
    submit();
    await ctx.waitFor(() => assert.equal(alert(), "original message"));
    assert.equal(link(), undefined);

    failure = "email_code_unavailable";
    submit();
    await ctx.waitFor(() => assert.equal(alert(), zhCore["auth.emailCode.unavailable"]));
    link()!.onClick!();
    assert.equal(email()?.value, "Login@example.test");
    assert.equal(find((f) => f.children === "密码登录")?.["aria-pressed"], true);
    assert.equal(alert(), undefined);

    find((f) => f.children === zhCore["auth.password.emailTab"])!.onClick!();
    failure = "";
    submit();
    await ctx.waitFor(() => assert.ok(otp()));
    otp()!.onChange!("123");
    failure = "email_code_unavailable";
    await find((f) => f.children === "重新发送")!.onClick!();
    assert.equal(alert(), zhCore["auth.emailCode.resendFailed"]);
    assert.equal(otp()?.value, "123");
    assert.equal(link(), undefined);
    assert.equal(email(), undefined);
  });
});

test("the Client login page explains a failed code the same way", async (ctx) => {
  const { default: ClientLogin } = await withoutHeroUi(() => import("../app/client-login/page"));
  const target = { installationId: "one", subdomain: "one", claim: true, password: false };
  const find = formHarness(ctx, ClientLogin, [target, "form"]);
  const email = () => find((f) => f.type === "email");
  const otp = () => find((f) => f.autoComplete === "one-time-code");
  const link = () => find((f) => f.children === "用密码登录");
  const submit = () => find((f) => !!f.onSubmit)!.onSubmit!({ preventDefault() {} });
  const alert = () => find((f) => f.role === "alert")?.children;
  const location = Object.getOwnPropertyDescriptor(globalThis, "location");
  Object.defineProperty(globalThis, "location", { configurable: true, value: { host: "router.example", protocol: "https:" } });
  try {
    await withAuthEnvironment(async (setState) => {
      setState(testDevice());
      let failure = "email_code_unavailable";
      globalThis.fetch = async (url) => {
        assert.equal(url, "/v1/auth/email/request-code");
        return failure
          ? Response.json({ code: failure, message: "original message" }, { status: 503 })
          : Response.json({ maskedDestination: "l***@example.test" });
      };
      email()!.onChange!({ target: { value: "login@example.test" } });
      submit();
      await ctx.waitFor(() => assert.equal(alert(), zhCore["auth.emailCode.unavailable"]));
      link()!.onClick!();
      assert.equal(email()?.value, "login@example.test");
      assert.equal(find((f) => f.children === "密码")?.["aria-pressed"], true);
      assert.equal(alert(), undefined);

      find((f) => f.children === "邮箱验证码" && !!f.onClick)!.onClick!();
      assert.equal(link(), undefined);
      failure = "";
      submit();
      await ctx.waitFor(() => assert.ok(otp()));

      // The first code is still valid, so a failed resend returns to its field.
      const resend = () => find((f) => f.children === "修改邮箱或重新发送")!.onPress!();
      failure = "email_code_unavailable";
      resend();
      assert.equal(otp(), undefined);
      submit();
      await ctx.waitFor(() => assert.equal(alert(), zhCore["auth.emailCode.resendFailed"]));
      assert.ok(otp());
      assert.equal(link(), undefined);

      // Another address never received a code.
      resend();
      email()!.onChange!({ target: { value: "other@example.test" } });
      submit();
      await ctx.waitFor(() => assert.equal(alert(), zhCore["auth.emailCode.unavailable"]));
      assert.equal(otp(), undefined);
      assert.ok(link());
    });
  } finally {
    if (location) Object.defineProperty(globalThis, "location", location);
    else Reflect.deleteProperty(globalThis, "location");
  }
});
