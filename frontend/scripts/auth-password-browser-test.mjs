import assert from "node:assert/strict";
import {
  createPublicKey,
  generateKeyPairSync,
  verify as verifySignature,
} from "node:crypto";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

// Real exported components and device signatures, mocked local APIs only.
// Never captures screenshots, sends email or touches deployed accounts.
const output = fileURLToPath(new URL("../out/", import.meta.url));
const server = createServer(async (request, response) => {
  try {
    const pathname = decodeURIComponent(
      new URL(request.url, "http://localhost").pathname,
    );
    const path = resolve(
      output,
      `.${pathname.endsWith("/") ? `${pathname}index.html` : pathname}`,
    );
    if (!path.startsWith(`${resolve(output)}${sep}`))
      return response.writeHead(403).end();
    const types = {
      ".html": "text/html",
      ".js": "text/javascript",
      ".css": "text/css",
      ".txt": "text/plain",
      ".svg": "image/svg+xml",
      ".ttf": "font/ttf",
      ".woff2": "font/woff2",
    };
    const data = await readFile(path);
    response.writeHead(200, {
      "Content-Type": types[extname(path)] || "application/octet-stream",
      "Cache-Control": "no-store",
    });
    response.end(data);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready, reject) => {
  server.once("error", reject);
  server.listen(0, "127.0.0.1", ready);
});
const base = `http://127.0.0.1:${server.address().port}`;
const pair = generateKeyPairSync("ed25519");
const identity = {
  authDeviceId: "password-browser",
  publicKey: pair.publicKey
    .export({ type: "spki", format: "der" })
    .subarray(-32)
    .toString("base64"),
  privateKey: pair.privateKey
    .export({ type: "pkcs8", format: "der" })
    .toString("base64"),
};
const user = { id: "password-buyer", email: "buyer@example.test" };
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome",
    headless: true,
    args: ["--no-sandbox"],
  });
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript((initial) => {
    if (!localStorage.getItem("tokenswitch_router_locale_v1"))
      localStorage.setItem("tokenswitch_router_locale_v1", "en");
    if (!localStorage.getItem("tokenswitch_router_auth_v2"))
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify(initial));
  }, identity);
  let actor = null;
  let state = {
    hasPassword: false,
    proofRequired: true,
    version: 0,
    loginEventId: null,
  };
  let credential = null;
  let token = 0;
  let otpEvents = 0;
  let codeRequests = 0;
  let challenge = null;
  let passwordRequests = 0;
  let updates = 0;
  let busyNextSave = false;
  let rotateNextSave = true;
  let loseNextDevice = false;
  let holdNextPasswordLogin = false;
  let releasePasswordLogin;
  let publicKey = pair.publicKey;
  let holdNextSession = false;
  let releaseSession;
  let heldRequest;
  let saved = [];
  let revision = "";
  let expiredId;
  const accounts = () => ({
    revision,
    accounts: saved.map(({ id, email }) => ({
      id, email, active: actor?.id === id, expired: id === expiredId,
    })),
  });
  const proof = (route, action, target = "") => {
    const signed = JSON.parse(route.request().headers()["x-router-account-proof"]);
    const expected = action === "list" ? "" : revision;
    assert.equal(signed.revision, expected);
    const payload = JSON.stringify({ revision: expected, target });
    const canonical = ["namespace-flat-1", signed.authDeviceId, "auth_accounts_" + action,
      payload, signed.timestampMs, signed.nonce].join("\n");
    assert.ok(verifySignature(null, Buffer.from(canonical), publicKey, Buffer.from(signed.signature, "base64")));
  };
  const json = (route, body, status = 200) =>
    route.fulfill({
      status,
      contentType: "application/json",
      body: JSON.stringify(body),
    });
  const result = () => ({
    user: actor,
    password: { ...state },
    accessToken: `access-${++token}`,
    refreshToken: `refresh-${token}`,
    expiresAt: "2099-01-01T00:00:00Z",
    refreshExpiresAt: "2099-02-01T00:00:00Z",
  });
  await context.route("**/v1/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/v1/dashboard") return json(route, { clients: [], shares: [] });
    if (path === "/v1/ui/context") return json(route, { mode: "router" });
    if (path === "/v1/auth/accounts") {
      proof(route, "list");
      return json(route, accounts());
    }
    if (path === "/v1/auth/accounts/switch") {
      const { id } = route.request().postDataJSON();
      proof(route, "switch", id);
      actor = saved.find((entry) => entry.id === id);
      assert.ok(actor && id !== expiredId);
      state.proofRequired = true;
      revision += "s";
      return json(route, result());
    }
    if (path === "/v1/auth/accounts/logout-all") {
      proof(route, "logout_all");
      actor = null;
      saved = [];
      revision = "";
      return json(route, accounts());
    }
    if (path.startsWith("/v1/auth/accounts/") && route.request().method() === "DELETE") {
      const id = path.split("/").at(-1);
      proof(route, "remove", id);
      saved = saved.filter((entry) => entry.id !== id);
      if (actor?.id === id) actor = null;
      revision += "d";
      return json(route, accounts());
    }
    if (path === "/v1/auth/session/me") {
      const response = actor
        ? {
            authenticated: true,
            isAdmin: false,
            user: actor,
            password: { ...state },
          }
        : { authenticated: false, isAdmin: false };
      if (holdNextSession) {
        holdNextSession = false;
        heldRequest = route.request();
        await new Promise((release) => {
          releaseSession = release;
        });
      }
      return json(route, response);
    }
    if (path === "/v1/auth/devices")
      return json(route, { devices: [{ id: "this", label: "Chrome · Linux", country: null, method: "email", signedInAt: "2026-12-31T00:00:00Z", lastUsedAt: "2026-12-31T00:00:00Z", current: true, parked: false }] });
    if (path === "/v1/auth/devices/register") {
      const body = route.request().postDataJSON();
      publicKey = createPublicKey({
        key: Buffer.concat([
          Buffer.from("302a300506032b6570032100", "hex"),
          Buffer.from(body.publicKey, "base64"),
        ]),
        type: "spki",
        format: "der",
      });
      return json(route, { authDeviceId: "recovered-device" });
    }
    if (path === "/v1/auth/email/request-code") {
      const { email, authDeviceId } = route.request().postDataJSON();
      assert.equal(email, actor?.email ?? user.email);
      assert.ok(authDeviceId);
      challenge = { email, authDeviceId };
      codeRequests++;
      return json(route, { maskedDestination: "b***@example.test" });
    }
    if (path === "/v1/auth/email/verify-code") {
      const { email, authDeviceId, code } = route.request().postDataJSON();
      proof(route, "login", email);
      assert.deepEqual(challenge, { email, authDeviceId });
      assert.ok(code === "123456");
      challenge = null;
      actor = user;
      state = {
        ...state,
        proofRequired: false,
        loginEventId: `email-${++otpEvents}`,
      };
      return json(route, result());
    }
    if (path === "/v1/auth/password/login") {
      passwordRequests++;
      if (loseNextDevice) {
        loseNextDevice = false;
        return json(route, { message: "auth device not found" }, 401);
      }
      const body = route.request().postDataJSON();
      proof(route, "login", body.email);
      const canonical = `namespace-flat-1\n${body.authDeviceId}\nauth_password_login\n${JSON.stringify({ email: body.email, password: body.password })}\n${body.timestampMs}\n${body.nonce}`;
      assert.equal(
        verifySignature(
          null,
          Buffer.from(canonical),
          publicKey,
          Buffer.from(body.signature, "base64"),
        ),
        true,
        "password login signs the complete canonical credential payload",
      );
      if (!credential)
        return json(
          route,
          { code: "password_unavailable", message: "account unavailable" },
          401,
        );
      if (body.password !== credential)
        return json(
          route,
          { code: "password_invalid", message: "wrong password" },
          401,
        );
      actor = user;
      if (revision) {
        saved = [user, ...saved.filter((entry) => entry.id !== user.id)];
        revision += "a";
      }
      state = {
        ...state,
        proofRequired: true,
        loginEventId: `password-${passwordRequests}`,
      };
      const response = result();
      if (holdNextPasswordLogin) {
        holdNextPasswordLogin = false;
        await new Promise((release) => {
          releasePasswordLogin = release;
        });
      }
      return json(route, response);
    }
    if (path === "/v1/auth/password") {
      updates++;
      const body = route.request().postDataJSON();
      assert.match(route.request().headers().authorization, /^Bearer access-/);
      assert.equal(body.expectedVersion, state.version);
      assert.equal(route.request().method(), "PUT");
      if ("currentPassword" in body) {
        assert.deepEqual(Object.keys(body).sort(), ["currentPassword", "expectedVersion", "newPassword"]);
        if (!state.hasPassword || body.currentPassword !== credential)
          return json(route, { code: "current_password_invalid" }, 403);
      } else if ("emailCode" in body) {
        assert.deepEqual(Object.keys(body).sort(), ["authDeviceId", "emailCode", "expectedVersion", "newPassword"]);
        if (!challenge || challenge.email !== actor.email || challenge.authDeviceId !== body.authDeviceId)
          return json(route, { code: "email_code_expired" }, 403);
        if (body.emailCode !== "123456")
          return json(route, { code: "email_code_invalid" }, 403);
      } else {
        assert.deepEqual(Object.keys(body).sort(), ["expectedVersion", "newPassword"]);
        if (state.proofRequired) return json(route, { code: "password_proof_required" }, 403);
      }
      if (busyNextSave) {
        busyNextSave = false;
        return json(route, { code: "password_busy" }, 503);
      }
      if (rotateNextSave) {
        rotateNextSave = false;
        await page.evaluate(() => {
          const current = JSON.parse(
            localStorage.getItem("tokenswitch_router_auth_v2"),
          );
          localStorage.setItem(
            "tokenswitch_router_auth_v2",
            JSON.stringify({
              ...current,
              accessToken: "rotated-access",
              refreshToken: "rotated-refresh",
            }),
          );
          window.dispatchEvent(
            new StorageEvent("storage", { key: "tokenswitch_router_auth_v2" }),
          );
        });
      }
      if ("emailCode" in body) challenge = null;
      credential = body.newPassword;
      state = { ...state, hasPassword: true, version: state.version + 1 };
      return json(route, result());
    }
    if (path === "/v1/auth/session/logout") {
      actor = null;
      return json(route, {});
    }
    if (path === "/v1/market/config")
      return json(route, { usdCnyRateMicros: 7_000_000, fxRateFresh: true });
    if (path === "/v1/market-wallet")
      return json(route, { assetCode: "USD", availableUnits: "0", hasWalletActivity: false });
    if (path === "/v1/federation/directory")
      return json(route, { version: 1, generatedAt: Date.now() / 1000, regions: [{ peerId: "local", isSelf: true, name: "test", origin: base, validUntil: Date.now() / 1000 + 300 }] });
    if (path === "/v1/announcement")
      return json(route, {
        enabled: false,
        revision: "1",
        contentEn: "",
        contentZhCn: "",
      });
    if (path === "/v1/me/secret-protection")
      return json(route, { block: false, items: [] });
    if (path === "/v1/market-guide")
      return json(route, { families: [], client: null });
    if (path.endsWith("inbox-summary"))
      return json(route, { pendingRequests: 0 });
    if (path.endsWith("/rooms"))
      return json(route, { rooms: [], totalUnread: 0 });
    return json(route, {});
  });
  const dialog = () =>
    page.locator('[role="dialog"][data-slot="modal-dialog"]');
  const changeMenu = async (label) => {
    await page.getByRole("button", { name: user.email }).click();
    await page.getByRole("menuitem", { name: label, exact: true }).click();
  };
  const checkCodeWidth = async (input) => {
    await input.fill("123");
    assert.ok(await input.evaluate((field) => {
      const body = field.closest(".modal__body");
      return body && body.scrollWidth <= body.clientWidth && body.scrollLeft === 0;
    }), "focusing the code at 390px must not cause horizontal scrolling");
  };
  const verifyOtp = async (form = dialog()) => {
    await form
      .getByRole("textbox", { name: "Email", exact: true })
      .fill(user.email);
    await form
      .getByRole("button", { name: "Send Code", exact: true })
      .click();
    const input = form.getByRole("textbox", { name: "Code", exact: true });
    if (page.viewportSize().width === 390) await checkCodeWidth(input);
    await input.fill("123456");
  };
  const setNew = async (value) => {
    await dialog().getByLabel("New password", { exact: true }).fill(value);
    await dialog()
      .getByLabel("Confirm new password", { exact: true })
      .fill(value);
    await dialog()
      .getByRole("button", { name: "Save password", exact: true })
      .click();
  };

  await page.goto(`${base}/account/security/`);
  const topbar = await page.locator("header.app-header-tabs").elementHandle();
  const main = await page.locator("#main-content").elementHandle();
  const chat = page.locator('button[aria-label="Open chats"]');
  await chat.waitFor();
  await page.getByRole("link", { name: "Login", exact: true }).click();
  assert.equal(
    await dialog()
      .getByRole("button", { name: "Email code", exact: true })
      .getAttribute("aria-pressed"),
    "true",
  );
  await dialog().getByRole("button", { name: "Password", exact: true }).click();
  await dialog()
    .getByRole("textbox", { name: "Email", exact: true })
    .fill(user.email);
  await dialog()
    .getByLabel("Password", { exact: true })
    .fill("not yet configured");
  await dialog().getByRole("button", { name: "Sign in", exact: true }).click();
  await dialog()
    .getByRole("alert")
    .filter({ hasText: "This account cannot use password login" })
    .waitFor();
  await dialog()
    .getByRole("button", { name: "Use an email code", exact: true })
    .click();
  assert.equal(
    await dialog()
      .getByRole("textbox", { name: "Email", exact: true })
      .inputValue(),
    user.email,
  );
  await verifyOtp();
  await page
    .getByRole("heading", { name: "Set login password", exact: true })
    .waitFor();
  await dialog().getByRole("button", { name: "Not now", exact: true }).click();
  await page.evaluate(() =>
    window.dispatchEvent(new Event("router-auth-changed")),
  );
  await page.getByRole("button", { name: user.email }).waitFor();
  assert.ok(await main.evaluate(node => !node.isConnected), "login resets the main content");
  assert.ok(await topbar.evaluate(node => node.isConnected), "login keeps the top bar mounted");
  assert.equal(await chat.count(), 1, "login leaves exactly one chat button");
  assert.ok(await chat.evaluate((button, header) => button.closest("header") === header, topbar));
  await page.reload();
  await page.getByRole("button", { name: user.email }).waitFor();
  assert.equal(
    await dialog().count(),
    0,
    "refresh and session bootstrap never reopen setup",
  );
  console.log(
    "PASS email-code default, unavailable-password recovery and one prompt per real OTP login",
  );

  // Dismissing setup does not suppress the next distinct OTP login.
  await changeMenu("Logout");
  await page.getByRole("link", { name: "Login", exact: true }).click();
  await verifyOtp();
  await page
    .getByRole("heading", { name: "Set login password", exact: true })
    .waitFor();
  await dialog().getByRole("button", { name: "Not now", exact: true }).click();
  await dialog().waitFor({ state: "hidden" });
  const passwordAvatar = await page.getByRole("button", { name: user.email }).elementHandle();
  const passwordBalance = await page.locator("header [data-wallet-balance]").elementHandle();
  await changeMenu("Set login password");
  assert.equal(
    await dialog().getByLabel("Current password", { exact: true }).count(),
    0,
  );
  await setNew("short");
  await dialog()
    .getByRole("alert")
    .filter({ hasText: "Use 6–128 characters" })
    .waitFor();
  assert.equal(updates, 0, "a five-character password never reaches the API");
  await setNew("first6");
  await page
    .getByRole("heading", { name: "Password saved", exact: true })
    .waitFor();
  for (const node of [passwordAvatar, passwordBalance])
    assert.ok(await node.evaluate(el => el.isConnected), "a new login epoch keeps the same user's menu and balance");
  await dialog()
    .getByRole("button", { name: "Close", exact: true })
    .last()
    .click();
  await dialog().waitFor({ state: "hidden" });
  await changeMenu("Logout");
  await page.getByRole("link", { name: "Login", exact: true }).click();
  await dialog().getByRole("button", { name: "Password", exact: true }).click();
  await dialog()
    .getByRole("textbox", { name: "Email", exact: true })
    .fill(user.email);
  await dialog()
    .getByLabel("Password", { exact: true })
    .fill("incorrect password");
  await dialog().getByRole("button", { name: "Sign in", exact: true }).click();
  await dialog()
    .getByRole("alert")
    .filter({ hasText: "Email or password is incorrect" })
    .waitFor();
  assert.equal(
    await dialog().getByLabel("Password", { exact: true }).inputValue(),
    "",
  );
  loseNextDevice = true;
  await dialog().getByLabel("Password", { exact: true }).fill(credential);
  await dialog().getByRole("button", { name: "Sign in", exact: true }).click();
  await dialog().waitFor({ state: "hidden" });
  assert.equal(codeRequests, 2, "password login never sends an OTP email");
  await changeMenu("Change login password");
  const current = dialog().getByLabel("Current password", { exact: true });
  assert.equal(await current.getAttribute("autocomplete"), "current-password");
  await dialog()
    .getByText("the password is not included", { exact: false })
    .waitFor();
  assert.equal(await dialog().getByText("will include your new password", { exact: false }).count(), 0);
  await current.fill("incorrect");
  await setNew("next06");
  await dialog().getByRole("alert").filter({ hasText: "Current password is incorrect." }).waitFor();
  assert.equal(await current.inputValue(), "");
  assert.equal(await dialog().getByLabel("New password", { exact: true }).inputValue(), "next06");
  assert.equal(updates, 2, "wrong password is sent once");
  await current.fill(credential);
  await dialog().getByRole("button", { name: "Save password", exact: true }).click();
  await page
    .getByRole("heading", { name: "Password saved", exact: true })
    .waitFor();
  await dialog()
    .getByRole("button", { name: "Close", exact: true })
    .last()
    .click();
  await dialog().waitFor({ state: "hidden" });
  console.log(
    "PASS signed password login, token rotation, stale-device recovery and current password verification",
  );

  await changeMenu("Change login password");
  await dialog().getByRole("button", { name: "Forgot it? Use an email code", exact: true }).click();
  assert.equal(await current.count(), 0);
  assert.equal(codeRequests, 2, "switching proof never sends a code");
  await dialog().getByRole("button", { name: "Use current password", exact: true }).click();
  assert.equal(await current.inputValue(), "");
  await dialog().getByRole("button", { name: "Forgot it? Use an email code", exact: true }).click();
  const desktop = page.viewportSize();
  await page.setViewportSize({ width: 390, height: 844 });
  await dialog().getByRole("button", { name: "Send Code", exact: true }).click();
  const code = dialog().getByRole("textbox", { name: "Code", exact: true });
  await dialog().getByLabel("New password", { exact: true }).fill("next07");
  await dialog().getByLabel("Confirm new password", { exact: true }).fill("next07");
  await checkCodeWidth(code);
  await code.fill("123456");
  assert.equal(updates, 3, "entering the code must not save the password");
  await dialog().getByRole("button", { name: "Save password", exact: true }).click();
  await dialog().getByRole("heading", { name: "Password saved", exact: true }).waitFor();
  assert.equal(challenge, null);
  assert.equal(state.proofRequired, true);
  await dialog().getByRole("button", { name: "Close", exact: true }).last().click();
  await dialog().waitFor({ state: "hidden" });
  await page.setViewportSize(desktop);
  console.log("PASS explicit email code request and password change on mobile");

  await changeMenu("Logout");
  await page.getByRole("link", { name: "Login", exact: true }).click();
  await dialog().getByRole("button", { name: "Password", exact: true }).click();
  await dialog()
    .getByRole("button", { name: "Forgot password?", exact: true })
    .click();
  await page.setViewportSize({ width: 390, height: 844 });
  await verifyOtp();
  await page.setViewportSize(desktop);
  await page
    .getByRole("heading", { name: "Change login password", exact: true })
    .waitFor();
  assert.equal(
    await dialog().getByLabel("Current password", { exact: true }).count(),
    0,
  );
  busyNextSave = true;
  await setNew("third secure password");
  await dialog()
    .getByRole("alert")
    .filter({ hasText: "Password authentication is busy" })
    .waitFor();
  await setNew("third secure password");
  await page
    .getByRole("heading", { name: "Password saved", exact: true })
    .waitFor();
  await dialog()
    .getByRole("button", { name: "Close", exact: true })
    .last()
    .click();
  await dialog().waitFor({ state: "hidden" });
  assert.equal(
    updates,
    6,
    "each save emits one mutation, including wrong password and busy responses",
  );
  console.log(
    "PASS forgotten-password email recovery and retryable change errors without adding a second verification step",
  );

  // An old in-flight session read must not restore a previous account.
  holdNextSession = true;
  await page.evaluate(() =>
    window.dispatchEvent(new Event("router-auth-changed")),
  );
  const deadline = Date.now() + 5000;
  while (!releaseSession && Date.now() < deadline)
    await new Promise((ready) => setTimeout(ready, 10));
  assert.equal(typeof releaseSession, "function");
  actor = { id: "another-user", email: "another@example.test" };
  await page.evaluate(() => {
    const state = JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2"));
    localStorage.setItem(
      "tokenswitch_router_auth_v2",
      JSON.stringify({
        ...state,
        accessToken: "another-access",
        refreshToken: "another-refresh",
        email: "another@example.test",
      }),
    );
    window.dispatchEvent(
      new StorageEvent("storage", { key: "tokenswitch_router_auth_v2" }),
    );
  });
  await page.getByRole("button", { name: actor.email }).waitFor();
  releaseSession();
  // An aborted read has no response. A completed one must still be discarded.
  await (await heldRequest.response())?.finished();
  await page.evaluate(
    () =>
      new Promise((done) =>
        requestAnimationFrame(() => requestAnimationFrame(done)),
      ),
  );
  await page.getByRole("button", { name: actor.email }).waitFor();
  assert.equal(await dialog().count(), 0);
  console.log(
    "PASS cross-tab actor isolation and stale-session response protection",
  );

  // A completed password response also cannot overwrite a newer cross-tab login.
  await page.getByRole("button", { name: actor.email }).click();
  await page.getByRole("menuitem", { name: "Logout", exact: true }).click();
  await page.getByRole("link", { name: "Login", exact: true }).click();
  await dialog().getByRole("button", { name: "Password", exact: true }).click();
  await dialog()
    .getByRole("textbox", { name: "Email", exact: true })
    .fill(user.email);
  await dialog().getByLabel("Password", { exact: true }).fill(credential);
  holdNextPasswordLogin = true;
  await dialog().getByRole("button", { name: "Sign in", exact: true }).click();
  const loginDeadline = Date.now() + 5000;
  while (!releasePasswordLogin && Date.now() < loginDeadline)
    await new Promise((ready) => setTimeout(ready, 10));
  assert.equal(typeof releasePasswordLogin, "function");
  actor = { id: "another-user", email: "another@example.test" };
  await page.evaluate(() => {
    const current = JSON.parse(
      localStorage.getItem("tokenswitch_router_auth_v2"),
    );
    localStorage.setItem(
      "tokenswitch_router_auth_v2",
      JSON.stringify({
        ...current,
        email: "another@example.test",
        accessToken: "newer-access",
        refreshToken: "newer-refresh",
      }),
    );
    window.dispatchEvent(
      new StorageEvent("storage", { key: "tokenswitch_router_auth_v2" }),
    );
  });
  await page.getByRole("button", { name: actor.email }).waitFor();
  releasePasswordLogin();
  await dialog()
    .getByRole("alert")
    .filter({ hasText: "Your sign-in session changed" })
    .waitFor();
  assert.equal(
    await page.evaluate(
      () =>
        JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2"))
          .accessToken,
    ),
    "newer-access",
  );
  await dialog().getByRole("button", { name: "Close", exact: true }).click();
  await dialog().waitFor({ state: "hidden" });

  await page.evaluate(() =>
    localStorage.setItem("tokenswitch_router_locale_v1", "zh-CN"),
  );
  await page.setViewportSize({ width: 375, height: 812 });
  await page.reload();
  await page.getByRole("button", { name: actor.email }).click();
  await page
    .getByRole("menuitem", { name: "修改登录密码", exact: true })
    .click();
  await page
    .getByRole("heading", { name: "修改登录密码", exact: true })
    .waitFor();
  const box = await dialog().boundingBox();
  assert.ok(
    box && box.width <= 375 && box.x >= 0,
    "mobile password dialog fits the viewport",
  );
  assert.equal(await dialog().getByLabel("当前密码", { exact: true }).count(), 1);
  await dialog().getByRole("button", { name: "忘记了？用邮箱验证码", exact: true }).waitFor();
  assert.deepEqual(
    await dialog().locator('input[autocomplete="new-password"]').evaluateAll(
      (inputs) => inputs.map((input) => input.type),
    ),
    ["text", "text"],
  );
  await dialog().getByText("使用 6–128 个字符", { exact: false }).waitFor();
  await dialog()
    .getByText("通知（不含密码）", { exact: false })
    .waitFor();
  assert.equal(await dialog().getByText("新密码明文", { exact: false }).count(), 0);
  await dialog().getByRole("button", { name: "取消", exact: true }).click();
  await dialog().waitFor({ state: "hidden" });
  assert.deepEqual(errors, []);
  console.log(
    "PASS credential-response actor isolation, Chinese password copy and mobile dialog geometry; no screenshots",
  );

  const other = actor;
  saved = [other];
  revision = "1";
  await page.evaluate(() => localStorage.setItem("tokenswitch_router_locale_v1", "en"));
  await page.reload();
  const tab = await context.newPage();
  tab.on("pageerror", (error) => errors.push(error.message));
  await tab.goto(`${base}/account/security/`);
  await page.bringToFront();
  const avatar = (target, current) => target.getByRole("button", { name: current.email });
  const menu = async (current, name) => {
    await avatar(page, current).click();
    await page.getByRole("menuitem", { name }).first().click();
  };
  const addUser = async () => {
    await menu(other, "Add account");
    await dialog().getByRole("button", { name: "Password", exact: true }).click();
    await dialog().getByRole("textbox", { name: "Email", exact: true }).fill(user.email);
    await dialog().getByLabel("Password", { exact: true }).fill(credential);
    await dialog().getByRole("button", { name: "Sign in", exact: true }).click();
    await dialog().waitFor({ state: "hidden" });
    await avatar(tab, user).waitFor();
  };
  await avatar(tab, other).waitFor();
  await addUser();
  const interactive = passwordRequests;
  await menu(user, other.email);
  await avatar(tab, other).waitFor();
  assert.equal(passwordRequests, interactive);
  assert.equal(await page.evaluate(() => {
    const auth = JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2"));
    return Array.isArray(auth.accounts) || !!auth.sessions;
  }), false);
  expiredId = user.id;
  await menu(other, "Manage accounts");
  await dialog().getByRole("button", { name: user.email + " Sign in again" }).click();
  await page.getByRole("dialog", { name: "Switch account" }).waitFor({ state: "hidden" });
  assert.equal(await dialog().getByRole("textbox", { name: "Email", exact: true }).inputValue(), user.email);
  await page.keyboard.press("Escape");
  await dialog().waitFor({ state: "hidden" });
  expiredId = undefined;
  await menu(other, "Manage accounts");
  await dialog().getByRole("button", { name: "Remove " + user.email }).click();
  await dialog().getByRole("button", { name: "Remove", exact: true }).click();
  await dialog().getByRole("button", { name: "Close", exact: true }).last().click();
  await dialog().waitFor({ state: "hidden" });
  assert.deepEqual(saved, [other]);
  await addUser();
  await menu(user, "Sign out of current account");
  await tab.getByRole("link", { name: "Login", exact: true }).waitFor();
  await dialog().getByRole("button", { name: other.email, exact: true }).click();
  await dialog().waitFor({ state: "hidden" });
  await avatar(tab, other).waitFor();
  await addUser();
  await menu(user, "Sign out of all accounts");
  await dialog().getByRole("button", { name: "Sign out of all accounts", exact: true }).click();
  await tab.getByRole("link", { name: "Login", exact: true }).waitFor();
  assert.deepEqual(saved, []);
  await tab.close();
  assert.deepEqual(errors, []);
  console.log("PASS signed account add, switch, expiry, removal and both logout scopes across tabs");

  // A bookmarked public login page must not trust account or redirect hints.
  await page.goto(`${base}/login/?email=unknown&returnTo=https://example.invalid`);
  const address = page.getByRole("textbox", { name: "Email", exact: true });
  await address.waitFor();
  assert.equal(await address.inputValue(), "");
  await page.getByRole("button", { name: "Password", exact: true }).click();
  await address.fill(user.email);
  await page.getByLabel("Password", { exact: true }).fill(credential);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.waitForURL(base + "/");
  await avatar(page, user).waitFor();
  assert.deepEqual(errors, []);
  console.log("PASS independent password login ignores URL hints and returns to the Router");

  await page.goto(base + "/login/");
  await page.waitForURL(base + "/");
  await avatar(page, user).waitFor();
  await changeMenu("Logout");
  await page.locator('header a[href="/login/"]').waitFor();
  state = { hasPassword: false, proofRequired: true, version: 0, loginEventId: null };
  await page.goto(base + "/login/");
  await verifyOtp(page.getByRole("main"));
  await dialog().getByRole("heading", { name: "Set login password", exact: true }).waitFor();
  assert.equal(page.url(), base + "/login/");
  await dialog().getByRole("button", { name: "Not now", exact: true }).click();
  await page.waitForURL(base + "/");
  await avatar(page, user).waitFor();
  assert.deepEqual(errors, []);
  console.log("PASS existing session and first email sign-in on the standalone login page");

  const login = await page.evaluate(() => JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2")));
  await page.addInitScript(() => {
    window.guestFlash = false;
    window.emptyAvatar = false;
    new MutationObserver(() => {
      if (document.querySelector('header span[role="status"] > span.rounded-full:empty')) window.emptyAvatar = true;
      if (document.querySelector('header button[lang], header a[href="/login/"], main a[href="/login/"]') ||
          document.body?.textContent.includes("HTTP 401")) window.guestFlash = true;
    }).observe(document, { childList: true, subtree: true, characterData: true });
  });
  const noGuestFlash = async () => assert.equal(await page.evaluate(() => window.guestFlash), false);
  let outage, checks = 0, started, dashboardBearer;
  await page.route("**/v1/dashboard", route => {
    dashboardBearer = route.request().headers().authorization;
    return route.fallback();
  });
  await page.route("**/v1/auth/session/me", route => {
    checks++;
    if ((outage === "once" || outage === "offline") && checks === 1) return json(route, {}, 503);
    if (outage === "offline") return route.abort("internetdisconnected");
    if (outage === "hang") {
      started = Date.now();
      outage = "offline";
      holdNextSession = true;
    }
    return route.fallback();
  });
  const expire = event => page.evaluate(type => {
    const key = "tokenswitch_router_auth_v2";
    const current = JSON.parse(localStorage.getItem(key));
    localStorage.setItem(key, JSON.stringify({ ...current, expiresAt: "2000-01-01" }));
    window.dispatchEvent(new Event(type));
  }, event);
  let renewal = 200;
  await page.route("**/v1/auth/session/refresh", route => {
    if (renewal === 401) actor = null;
    return json(route, renewal === 200 ? result() : {}, renewal);
  });
  for (const zh of [false, true]) {
    const notice = page.getByText(zh ? "暂时连不上服务器，你的登录还在，正在自动重试。"
      : "Can't reach the server right now. You're still signed in, and we're retrying.", { exact: true });
    await page.setViewportSize({ width: zh ? 390 : 1360, height: 844 });
    actor = user;
    await page.evaluate(({ login, zh }) => {
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify(login));
      localStorage.setItem("tokenswitch_router_locale_v1", zh ? "zh-CN" : "en");
    }, { login, zh });

    // Focus wakes the wallet poll, so renewal fails outside an ongoing /me.
    // AccountContactPanel replaces the input as soon as useAuth().loading is true.
    await page.goto(base + "/account/provider-settings/?tab=contact");
    const walletSelector = 'header [data-wallet-balance][data-state="ready"]';
    await page.locator(walletSelector).waitFor();
    const contacts = page.getByRole("tabpanel");
    await contacts.getByRole("button", { name: zh ? "添加" : "Add", exact: true }).click();
    const contact = contacts.getByRole("textbox", { name: zh ? "用户名 / ID" : "Handle / ID" });
    await contact.fill("unsaved-contact");
    const draft = await contact.elementHandle();
    const sameDraft = async () => {
      assert.ok(await draft.evaluate(input => input.isConnected && input.value === "unsaved-contact"));
      await noGuestFlash();
    };
    renewal = 503;
    await expire("focus");
    await notice.waitFor();
    await sameDraft();
    renewal = 200;
    await notice.waitFor({ state: "detached" });
    await sameDraft();

    checks = 0;
    outage = "once";
    await page.goto(base + "/");
    const header = await page.locator("header.app-header-tabs").elementHandle();
    const slot = await page.locator("#client-chat-slot").elementHandle();
    const content = await page.locator("#main-content").elementHandle();
    await avatar(page, user).waitFor();
    const wallet = await page.locator(walletSelector).elementHandle();
    const trigger = await avatar(page, user).elementHandle();
    const sameShell = async () => {
      for (const [node, selector] of [
        [header, "header.app-header-tabs"], [slot, "#client-chat-slot"], [content, "#main-content"],
        [wallet, walletSelector], [trigger, `header button[aria-label*="${user.email}"]`],
      ])
        assert.ok(await node.evaluate((el, selector) => el === document.querySelector(selector), selector), selector);
      await noGuestFlash();
    };
    assert.equal(checks, 2);
    assert.equal(await notice.count(), 0);
    await sameShell();

    const add = zh ? "添加账号" : "Add account";
    await menu(user, add);
    const field = dialog().locator('input[type="email"]');
    await field.fill("draft@example.test");
    checks = 0;
    outage = "offline";
    await page.evaluate(() => {
      const current = JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2"));
      localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
        ...current, accessToken: "rotated-access", refreshToken: "rotated-refresh",
      }));
      window.dispatchEvent(new Event("router-auth-changed"));
    });
    await notice.waitFor();
    await sameShell();
    assert.equal(await field.inputValue(), "draft@example.test");
    outage = null;
    await notice.waitFor({ state: "detached" });
    await dialog().getByRole("heading", { name: add, exact: true }).waitFor();
    assert.equal(await field.inputValue(), "draft@example.test");
    await sameShell();
    await page.keyboard.press("Escape");
    await dialog().waitFor({ state: "hidden" });

    outage = "hang";
    dashboardBearer = undefined;
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.locator('header span[role="status"]').filter({ hasText: "B" }).waitFor();
    await notice.waitFor({ timeout: 15_000 });
    assert.ok(Date.now() - started >= 9_500 && Date.now() - started < 15_000);
    assert.equal(dashboardBearer, "Bearer rotated-access");
    assert.equal(await page.locator("[data-wallet-balance]").count(), 0);
    releaseSession();
    outage = null;
    await page.locator('[data-slot="alert-root"]').filter({ has: notice })
      .getByRole("button", { name: zh ? "重试" : "Retry", exact: true }).click();
    await avatar(page, user).waitFor();
    await notice.waitFor({ state: "detached" });
    await noGuestFlash();

    renewal = 401;
    await expire("router-auth-changed");
    await page.locator('header a[href="/login/"]').filter({ hasText: zh ? "登录" : "Login" }).waitFor();
    assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2")).refreshToken), null);
    assert.equal(await notice.count(), 0);
    await page.reload();
    await page.locator('header a[href="/login/"]').waitFor();
    await page.locator("header button[lang]").waitFor();
    assert.equal(await page.evaluate(() => window.emptyAvatar), false);
    assert.deepEqual(errors, []);
    console.log("PASS session recovery, contact and account drafts, stable shell, timeout and revocation", zh ? "zh-CN" : "en");
  }
} finally {
  await browser?.close();
  await new Promise((done) => server.close(done));
}
