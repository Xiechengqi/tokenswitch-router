import test from "node:test";
import assert from "node:assert/strict";
import { run } from "./tokenswitch-debug.mjs";

function fixture({
  status = "valid",
  wrapped = false,
  clientFailed = false,
  terminal = "message_stop",
  mismatch = false,
  rebind = false,
} = {}) {
  const args = ["test-deepseek", "--share", "demo", "--provider", "p"];
  const cfg = { client: "https://client.example", email: "owner@example" };
  const familyId = "family.deepseek_account";
  const calls = [],
    logouts = [];
  let accountId = "private-account";
  const login = async (_, side) => ({
    logout: async () => logouts.push(side),
    async api(path, body) {
      if (path === "/v1/dashboard")
        return {
          clients: [
            {
              shareIds: ["s"],
              clientTunnel: { online: true, tunnelUrl: cfg.client },
            },
          ],
          shares: [
            {
              shareId: "s",
              subdomain: "demo",
              canManage: true,
              providerIdentity: { familyId },
              configuredSupport: { codex: true, claude: true },
              bindings: { codex: "p", claude: mismatch ? "other" : "p" },
            },
          ],
        };
      if (path === "/web-api/auth/methods") return { ownerEmail: cfg.email };
      if (path === "/web-api/invoke/get_providers")
        return {
          p: {
            id: "p",
            familyId,
            surfaceEnabled: true,
            meta: { authBinding: { accountId } },
          },
        };
      if (path === "/web-api/invoke/deepseek_account_verify") {
        assert.deepEqual(body, { accountId });
        calls.push("verify");
        return { status, needsNormalization: wrapped };
      }
      if (path === "/web-api/invoke/model_test_provider") {
        assert.equal(body.providerId, "p");
        calls.push(side + " " + body.appType);
        if (rebind) accountId = "other";
        return {
          success: !(clientFailed && body.appType === "codex"),
          httpStatus: 200,
          message: "private",
        };
      }
      assert.equal(path, "/v1/shares/s/test-connection");
      assert.deepEqual(body, { app: body.app, timeoutMs: 30000 });
      calls.push(side + " " + body.app);
      return {
        success: true,
        response: { statusCode: 200, bodyText: "private" },
        terminalEvent: body.app === "codex" ? "response.completed" : terminal,
      };
    },
  });
  return { execute: () => run(args, async () => cfg, login), calls, logouts };
}

test("DeepSeek validates both apps without echoing private data", async () => {
  const f = fixture();
  const result = await f.execute();
  assert.equal(result.ready, true);
  assert.doesNotMatch(JSON.stringify(result), /private/);
  assert.deepEqual(f.calls, [
    "verify",
    "client codex",
    "router codex",
    "client claude",
    "router claude",
  ]);
  assert.equal(f.logouts.length, 2);
});

test("DeepSeek stops before generation on invalid, uncertain or wrapped credentials", async () => {
  for (const options of [
    { status: "invalid" },
    { status: "network_error" },
    { status: "private" },
    { wrapped: true },
  ]) {
    const f = fixture(options);
    const result = await f.execute();
    assert.equal(result.ready, false);
    assert.doesNotMatch(JSON.stringify(result), /private/);
    assert.deepEqual(f.calls, ["verify"]);
  }
});

test("DeepSeek refuses a different provider or a changed binding and logs out", async () => {
  for (const options of [{ mismatch: true }, { rebind: true }]) {
    const f = fixture(options);
    await assert.rejects(f.execute(), /mismatch|binding changed/);
    assert.deepEqual(
      f.calls,
      options.mismatch ? [] : ["verify", "client codex"],
    );
    assert.equal(f.logouts.length, 2);
  }
});

test("DeepSeek rejects incomplete streams and partial success even with HTTP 200", async () => {
  for (const options of [
    { terminal: null },
    { terminal: "response.completed" },
    { clientFailed: true },
  ]) {
    const f = fixture(options);
    assert.equal((await f.execute()).ready, false);
    if (options.clientFailed) assert.ok(!f.calls.includes("router codex"));
  }
});
