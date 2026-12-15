import test from "node:test";
import assert from "node:assert/strict";
import { start, paired, run } from "./tokenswitch-debug.mjs";
import { readFile } from "node:fs/promises";

const settings = { sessionId: "example", level: "wire", shareId: "test" };
test("both owners arm the same session, using side-specific filters", async () => {
  const calls = [];
  const p = {
    debug: async (path, body) => {
      calls.push([path, body]);
      return { ...body, status: "active" };
    },
  };
  const result = await start([p, p], settings, "codebuddy");
  assert.equal(result.client.sessionId, result.router.sessionId);
  assert.equal(calls[0][1].clientFamily, "codebuddy");
  assert.equal(calls[1][1].userAgentContains, "codebuddy");
  assert.equal(calls[1][1].clientFamily, undefined);
});
test("failure or lost response on second start disarms both sides", async () => {
  const log = [];
  const make = (side) => ({
    debug: async (path) => {
      log.push(side + " " + path);
      if (path === "sessions" && side === "router") throw Error("timeout");
      return { sessionId: "example", status: "active" };
    },
  });
  await assert.rejects(
    start([make("client"), make("router")], settings),
    /rollback complete/,
  );
  assert.deepEqual(log, [
    "client sessions",
    "router sessions",
    "router sessions/example/stop",
    "client sessions/example/stop",
  ]);
});
test("cleanup attempts both peers even after a failure", async () => {
  const log = [];
  await assert.rejects(
    paired(["client", "router"], async (side) => {
      log.push(side);
      if (side === "client") throw Error("offline");
    }),
    /offline/,
  );
  assert.deepEqual(log, ["client", "router"]);
});
test("the two capture engines match in a paired checkout", async (t) => {
  const router = await readFile(
    new URL("../../src/debug_capture.rs", import.meta.url),
  );
  const root = process.env.TOKENSWITCH_CLIENT_ROOT;
  const client = await readFile(
    root
      ? join(root, "src/debug_capture.rs")
      : new URL(
          "../../../tokenswitch-client/src/debug_capture.rs",
          import.meta.url,
        ),
  ).catch((error) => {
    if (!root && error.code === "ENOENT") return null;
    throw error;
  });
  if (!client) return t.skip("independent checkout");
  assert.ok(router.equals(client));
});

import { deviceKeys } from "./auth.mjs";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
test("concurrent logins reuse a private device per owner and origin", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "debug-keys-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const get = async (email = "one") =>
    (await deviceKeys("https://example.org", email, dir)).publicKey.export({
      format: "jwk",
    }).x;
  const keys = await Promise.all([get(), get(), get()]);
  assert.equal(new Set(keys).size, 1);
  assert.notEqual(await get("two"), keys[0]);
  await chmod(dir, 0o755);
  await assert.rejects(get(), /permissions/);
});
test("start keeps both sessions authenticated through the second acknowledgement", async () => {
  const log = [];
  const cfg = {
    email: "owner@example.org",
    client: "https://client.example.org",
  };
  const dashboard = {
    shares: [
      {
        shareId: "share",
        providerIdentity: { familyId: "family.devin_oauth" },
      },
    ],
    clients: [
      {
        shareIds: ["share"],
        clientTunnel: { online: true, tunnelUrl: cfg.client },
      },
    ],
  };
  const login = async (_, side) => ({
    api: async () =>
      side === "router" ? dashboard : { ownerEmail: cfg.email },
    debug: async (_, body) => {
      await new Promise((resolve) => setImmediate(resolve));
      log.push(side);
      return { ...body, status: "active" };
    },
    logout: async () => log.push("logout " + side),
  });
  await run(["start", "--share", "share"], async () => cfg, login);
  assert.deepEqual(log, ["client", "router", "logout client", "logout router"]);
});

test("wait --progress-only skips normal stops and incomplete traces", async () => {
  const signal = { diagnosis: "possible_progress_only_stop" };
  const login = async () => ({
    debug: async () => [
      {
        sequence: 1,
        captureComplete: true,
        summary: { diagnosis: "text_stop_no_published_tools" },
      },
      { sequence: 2, captureComplete: false, summary: signal },
      { sequence: 3, captureComplete: true, summary: signal },
    ],
    logout: async () => {},
  });
  const row = await run(
    ["wait", "--session", "example", "--progress-only"],
    async () => ({}),
    login,
  );
  assert.equal(row.sequence, 3);
  await assert.rejects(run(["start", "--progress-only"]), /wait filter/);
});
