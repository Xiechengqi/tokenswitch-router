import assert from "node:assert/strict";
import { generateKeyPairSync, createHash, verify } from "node:crypto";
import test from "node:test";
import { isFinancialWrite, signedFinancialFetch } from "./financial-auth";
import { askFinancialPassword, FinancialConfirmCancelled, registerFinancialConfirmHost, type FinancialPasswordRequest } from "./financial-confirm";

const pair = generateKeyPairSync("ed25519");
const device = { authDeviceId: "browser-test", privateKey: pair.privateKey.export({ type: "pkcs8", format: "der" }).toString("base64") };
const hash = (value: string) => createHash("sha256").update(value).digest("hex");

test("financial writes include webhook-secret rotation and preserve read-only/public paths", () => {
  assert.equal(isFinancialWrite("https://router.invalid/v1/admin/market-payment-channels/c/webhook-secret", { method: "POST" }), true);
  assert.equal(isFinancialWrite("https://router.invalid/v1/market-wallet/transfers", { method: "POST" }), true);
  assert.equal(isFinancialWrite("https://router.invalid/v1/market-wallet/transfers"), false);
  assert.equal(isFinancialWrite("https://router.invalid/v1/admin/binance-pay/accounts/a/credentials", { method: "PUT" }), true);
  assert.equal(isFinancialWrite("https://router.invalid/v1/admin/binance-pay/orders/o/resolve", { method: "POST" }), true);
  assert.equal(isFinancialWrite("https://router.invalid/v1/admin/binance-pay"), false);
  assert.equal(isFinancialWrite("https://router.invalid/v1/payment-webhooks/dujiaopay", { method: "POST" }), false);
});

test("financial fetch signs the original Request bytes, route, session and idempotency key", async () => {
  const original = globalThis.fetch;
  const seen: Request[] = [];
  globalThis.fetch = async (input, init) => { seen.push(new Request(input, init)); return new Response("{}", { status: 200 }); };
  try {
    const body = '{"quoteId":"q","unicode":"额度"}\n';
    const request = new Request("https://router.invalid/v1/market-wallet/transfers?check=1", { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": "original-key", "x-router-verified-financial-proof": "forged" }, body });
    await signedFinancialFetch(request, {}, "session-token", device, () => {});
    await signedFinancialFetch(request, {}, "session-token", device, () => {});
    for (const sent of seen) {
      const h = sent.headers;
      assert.equal(await sent.text(), body);
      assert.equal(h.get("authorization"), "Bearer session-token");
      assert.equal(h.has("x-router-verified-financial-proof"), false);
      assert.equal(h.get("idempotency-key"), "original-key");
      const canonical = `market-finance-v1\nhttps://router.invalid\nbrowser-test\n${hash("session-token")}\nPOST\n/v1/market-wallet/transfers?check=1\n${hash(body)}\noriginal-key\n${h.get("x-router-request-time")}\n${h.get("x-router-request-nonce")}`;
      assert.equal(verify(null, Buffer.from(canonical), pair.publicKey, Buffer.from(h.get("x-router-request-signature")!, "base64")), true);
      assert.equal(verify(null, Buffer.from(canonical.replace("original-key", "changed-key")), pair.publicKey, Buffer.from(h.get("x-router-request-signature")!, "base64")), false);
    }
    assert.notEqual(seen[0].headers.get("x-router-request-nonce"), seen[1].headers.get("x-router-request-nonce"));
  } finally { globalThis.fetch = original; }
});

test("an account change during signing prevents the financial request", async () => {
  const original = globalThis.fetch;
  let calls = 0; let guards = 0;
  globalThis.fetch = async () => { calls++; return new Response(); };
  try {
    await assert.rejects(signedFinancialFetch("https://router.invalid/v1/market-wallet/transfers", { method: "POST", body: "{}" }, "token", device, () => { if (++guards === 2) throw new Error("account changed"); }), /account changed/);
    assert.equal(calls, 0);
  } finally { globalThis.fetch = original; }
});

test("a 428 asks for the login password, confirms the challenge and resends with the confirmation", async () => {
  const original = globalThis.fetch;
  const seen: { url: string; stepup: string | null; body: string }[] = [];
  let confirmAttempts = 0;
  globalThis.fetch = async (input, init) => {
    const request = new Request(input, init);
    const body = await request.text();
    seen.push({ url: new URL(request.url).pathname, stepup: request.headers.get("x-router-stepup"), body });
    if (request.url.endsWith("/v1/market-wallet/security/confirm")) {
      confirmAttempts++;
      return confirmAttempts === 1
        ? new Response(JSON.stringify({ code: "FINANCIAL_PASSWORD_INVALID" }), { status: 403 })
        : new Response(JSON.stringify({ stepupId: "challenge-1" }), { status: 200 });
    }
    return request.headers.get("x-router-stepup")
      ? new Response("{}", { status: 200 })
      : new Response(JSON.stringify({ code: "FINANCIAL_STEPUP_REQUIRED", details: { challengeId: "challenge-1", method: "password", risk: "immediate" } }), { status: 428 });
  };
  const asked: FinancialPasswordRequest[] = [];
  const unregister = registerFinancialConfirmHost({
    askPassword: async (request) => { asked.push(request); return asked.length === 1 ? "wrong" : "right"; },
    requirePassword: () => {},
  });
  try {
    const response = await signedFinancialFetch("https://router.invalid/v1/market-wallet/transfers", { method: "POST", body: "{\"quoteId\":\"q\"}" }, "token", device, () => {});
    assert.equal(response.status, 200);
    assert.deepEqual(asked, [
      { action: "financialConfirm.do.transfer", error: undefined },
      { action: "financialConfirm.do.transfer", error: "FINANCIAL_PASSWORD_INVALID" },
    ]);
    assert.deepEqual(seen.map((item) => [item.url, item.stepup]), [
      ["/v1/market-wallet/transfers", null],
      ["/v1/market-wallet/security/confirm", null],
      ["/v1/market-wallet/security/confirm", null],
      ["/v1/market-wallet/transfers", "challenge-1"],
    ]);
    assert.match(seen[1].body, /"password":"wrong"/);
    assert.equal(seen[3].body, "{\"quoteId\":\"q\"}", "the original bytes are resent unchanged");
  } finally { unregister(); globalThis.fetch = original; }
});

test("a 428 uses the signed pause request even when the challenge suggests a different action", async (context) => {
  const asked: FinancialPasswordRequest[] = [];
  const unregister = registerFinancialConfirmHost({
    askPassword: async request => { asked.push(request); return null; },
    requirePassword: () => {},
  });
  context.mock.method(globalThis, "fetch", async () => Response.json({
    code: "FINANCIAL_STEPUP_REQUIRED",
    details: { method: "password", challengeId: "c", risk: "confirm", action: "financialConfirm.do.transfer" },
  }, { status: 428 }));
  try {
    const request = new Request("https://router.invalid/v1/admin/market-finance/pause?newOrdersPaused=false", {
      method: "PUT", body: JSON.stringify({ newOrdersPaused: true, expectedVersion: 4 }),
    });
    await assert.rejects(signedFinancialFetch(request, {}, "token", device, () => {}), /cancelled/i);
    assert.deepEqual(asked, [{ action: "financialConfirm.do.pauseRentals", error: undefined }]);
  } finally { unregister(); }
});

test("cancelling the password prompt fails the operation without resending", async () => {
  const original = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async () => { calls++; return new Response(JSON.stringify({ code: "FINANCIAL_STEPUP_REQUIRED", details: { challengeId: "c", method: "password", risk: "confirm" } }), { status: 428 }); };
  const unregister = registerFinancialConfirmHost({ askPassword: async () => null, requirePassword: () => {} });
  try {
    await assert.rejects(signedFinancialFetch("https://router.invalid/v1/market-wallet/transfers", { method: "POST", body: "{}" }, "token", device, () => {}), /cancelled/i);
    assert.equal(calls, 1);
  } finally { unregister(); globalThis.fetch = original; }
});

test("overlapping code views get separate password prompts even if the first is cancelled", async () => {
  const shown: string[] = [];
  let open = false;
  const unregister = registerFinancialConfirmHost({
    askPassword: async ({ action }) => {
      assert.equal(open, false);
      open = true;
      shown.push(action);
      await Promise.resolve();
      open = false;
      return shown.length === 1 ? null : "second";
    },
    requirePassword: () => {},
  });
  try {
    const first = askFinancialPassword({ action: "financialConfirm.do.voucherReveal" });
    const second = askFinancialPassword({ action: "financialConfirm.do.voucherRevealHandoff" });
    const [, password] = await Promise.all([assert.rejects(first, FinancialConfirmCancelled), second]);
    assert.equal(password, "second");
    assert.deepEqual(shown, ["financialConfirm.do.voucherReveal", "financialConfirm.do.voucherRevealHandoff"]);
  } finally { unregister(); }
});

test("an account without a password is sent to set one", async () => {
  const original = globalThis.fetch;
  globalThis.fetch = async () => new Response(JSON.stringify({ code: "FINANCIAL_PASSWORD_REQUIRED" }), { status: 403 });
  let opened = 0;
  const unregister = registerFinancialConfirmHost({ askPassword: async () => null, requirePassword: () => { opened++; } });
  try {
    const response = await signedFinancialFetch("https://router.invalid/v1/market-wallet/transfers", { method: "POST", body: "{}" }, "token", device, () => {});
    assert.equal(response.status, 403);
    assert.equal(opened, 1);
  } finally { unregister(); globalThis.fetch = original; }
});

test("transfer deadlines belong to each fetch, never to typing the password or other writes", async (context) => {
  const deadlines: AbortController[] = [];
  context.mock.method(AbortSignal, "timeout", (ms: number) => {
    assert.equal(ms, 20_000);
    const clock = new AbortController();
    deadlines.push(clock);
    return clock.signal;
  });
  const path = "https://router.invalid/v1/market-wallet/";
  const seen: AbortSignal[] = [];
  context.mock.method(globalThis, "fetch", async (input: RequestInfo, init: RequestInit) => {
    const request = new Request(input, init);
    if (request.url.endsWith("/transfer-quotes")) return Response.json({});
    request.signal.throwIfAborted();
    seen.push(request.signal);
    if (request.url.endsWith("/security/confirm")) return Response.json({ stepupId: "proof" });
    if (request.headers.get("x-router-stepup") === "proof") return Response.json({ id: "sent" });
    return Response.json({
      code: "FINANCIAL_STEPUP_REQUIRED", details: { method: "password", challengeId: "challenge" },
    }, { status: 428 });
  });
  const unregister = registerFinancialConfirmHost({
    askPassword: async () => {
      assert.equal(deadlines.length, 1);
      // More than 20 seconds pass while the dialog is open.
      deadlines[0].abort(new DOMException("Timed out", "TimeoutError"));
      assert.equal(seen[0].aborted, true);
      return "correct";
    },
    requirePassword: () => {},
  });
  const post = (endpoint: string) => signedFinancialFetch(path + endpoint,
    { method: "POST", body: "{}" }, "token", device, () => {});
  try {
    await post("transfer-quotes");
    assert.equal(deadlines.length, 0);
    assert.deepEqual(await (await post("transfers")).json(), { id: "sent" });
    assert.equal(deadlines.length, 3);
    assert.equal(seen.length, 3);
    deadlines[1].abort();
    assert.equal(seen[1].aborted, true);
    assert.equal(seen[2].aborted, false);
    deadlines[2].abort();
    assert.equal(seen[2].aborted, true);
  } finally { unregister(); }
});
