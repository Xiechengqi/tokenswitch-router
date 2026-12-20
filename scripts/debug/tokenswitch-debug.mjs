import { randomUUID } from "node:crypto";
import { writeFile } from "node:fs/promises";
import { isDeepStrictEqual, parseArgs } from "node:util";
import { pathToFileURL } from "node:url";
import { config, connect } from "./auth.mjs";

function checkId(s) {
  if (!/^[a-z0-9_-]{1,128}$/i.test(s ?? ""))
    throw Error("Missing or invalid ID");
  return s;
}
function seconds(input) {
  const m = /^(\d+)([ms]?)$/.exec(input);
  if (!m || !Number(m[1])) throw Error("Expected seconds or minutes, e.g. 15m");
  return Number(m[1]) * (m[2] === "m" ? 60 : 1);
}

export async function paired(peers, fn) {
  const results = await Promise.allSettled(peers.map(fn));
  const errors = results
    .filter((r) => r.status === "rejected")
    .map((r) => r.reason.message);
  if (errors.length) throw Error(errors.join(", "));
  return { client: results[0].value, router: results[1].value };
}

export async function start(peers, settings, agent) {
  const path = "sessions/" + checkId(settings.sessionId);
  const armed = [];
  try {
    const out = {};
    for (const [i, peer] of peers.entries()) {
      const name = i === 0 ? "client" : "router";
      const selector = !agent
        ? {}
        : i === 0
          ? { clientFamily: agent }
          : { userAgentContains: agent };
      // Only roll back a newly generated ID, never a pre-existing session.
      armed.push(peer);
      const s = await peer.debug("sessions", { ...settings, ...selector });
      if (s.status !== "active" || s.sessionId !== settings.sessionId)
        throw Error(name + " did not arm");
      out[name] = s;
    }
    return out;
  } catch (e) {
    const failed = [];
    for (const peer of armed.reverse()) {
      try {
        await peer.debug(path + "/stop", {});
      } catch (err) {
        if (err.status !== 404) failed.push(err.message);
      }
    }
    throw Error(
      e.message +
        " session=" +
        settings.sessionId +
        (failed.length
          ? " rollback failed: " + failed.join(", ")
          : " rollback complete"),
    );
  }
}

async function boundShare(router, client, cfg, label) {
  const dashboard = await router.api("/v1/dashboard");
  const share = dashboard.shares.find(
    (s) => s.subdomain === label || s.shareId === label,
  );
  const tunnel = dashboard.clients.find((c) =>
    c.shareIds?.includes(share?.shareId),
  )?.clientTunnel;
  if (
    !share ||
    !tunnel?.online ||
    new URL(tunnel.tunnelUrl).origin !== cfg.client
  )
    throw Error("Share is offline or bound to a different Client");
  const methods = await client.api("/web-api/auth/methods");
  if (methods.ownerEmail?.toLowerCase() !== cfg.email)
    throw Error("Client and caller owners differ");
  return share;
}

async function binding(...args) {
  const share = await boundShare(...args);
  return {
    shareId: share.shareId,
    subdomain: share.subdomain,
    provider: share.providerIdentity?.familyId,
  };
}

// Only emit allowlisted diagnostics. Connection tests echo request and response bodies.
async function testDeepSeek(router, client, lookup, providerId) {
  const invoke = (name, args) => client.api("/web-api/invoke/" + name, args);
  const terminals = { codex: "response.completed", claude: "message_stop" };
  async function target() {
    const share = await lookup();
    const support = share.configuredSupport ?? share.support;
    const apps = Object.keys(terminals).filter(
      (app) => support?.[app] === true,
    );
    const family = "family.deepseek_account";
    if (
      !share.canManage ||
      share.providerIdentity?.familyId !== family ||
      !apps.length
    )
      throw Error("Expected a managed DeepSeek Account Share");
    let accountId, generation;
    for (const appType of apps) {
      if (share.bindings?.[appType] !== providerId)
        throw Error("Share provider mismatch");
      const providers = await invoke("get_providers", { appType });
      const p = providers[providerId];
      const binding = p?.meta?.authBinding;
      const id = binding?.accountId;
      if (
        p?.id !== providerId ||
        p.familyId !== family ||
        !p.surfaceEnabled ||
        typeof id !== "string" ||
        !id.trim() ||
        (accountId &&
          (id !== accountId || generation !== binding.authIdentityGeneration))
      )
        throw Error("Expected one explicitly bound DeepSeek account");
      accountId = id;
      generation = binding.authIdentityGeneration;
    }
    return { shareId: checkId(share.shareId), apps, accountId, generation };
  }
  const initial = await target();
  const { shareId, apps, accountId } = initial;
  const auth = await invoke("deepseek_account_verify", { accountId });
  const credential = ["valid", "invalid", "blocked", "network_error"].includes(
    auth.status,
  )
    ? auth.status
    : "unknown";
  const report = {
    ready: false,
    credential,
    needsNormalization:
      typeof auth.needsNormalization === "boolean"
        ? auth.needsNormalization
        : null,
    checks: [],
  };
  if (credential !== "valid" || auth.needsNormalization !== false)
    return report;

  function record(side, app, success, status, terminal) {
    const http = Number.isInteger(status) ? status : null;
    const passed =
      success === true &&
      http >= 200 &&
      http < 300 &&
      (side === "client" || terminal === terminals[app]);
    const check = { side, app, http, passed };
    if (side === "router") check.terminalMatched = terminal === terminals[app];
    report.checks.push(check);
    return passed;
  }
  // Text tests do not accept expectedProviderId. Check the binding around them.
  async function ensureUnchanged() {
    if (!isDeepStrictEqual(await target(), initial))
      throw Error("DeepSeek binding changed during tests");
  }
  for (const app of apps) {
    const probe = await invoke("model_test_provider", {
      appType: app,
      providerId,
    });
    if (!record("client", app, probe.success, probe.httpStatus)) continue;
    await ensureUnchanged();
    const result = await router.api(
      "/v1/shares/" + shareId + "/test-connection",
      {
        app,
        timeoutMs: 30000,
      },
    );
    record(
      "router",
      app,
      result.success,
      result.response?.statusCode,
      result.terminalEvent,
    );
  }
  await ensureUnchanged();
  report.ready = report.checks.every((c) => c.passed);
  return report;
}

export async function run(args, loadConfig = config, login = connect) {
  const flags = [
    "env",
    "share",
    "agent",
    "provider",
    "duration",
    "level",
    "max-requests",
    "max-storage",
    "retention",
    "session",
    "request-id",
    "after",
    "timeout",
    "finish-reason",
    "min-history-tool-calls",
    "published-tool-calls",
    "output",
    "stage",
  ];
  const {
    values: v,
    positionals: [cmd, unexpected],
  } = parseArgs({
    args,
    allowPositionals: true,
    options: {
      ...Object.fromEntries(flags.map((k) => [k, { type: "string" }])),
      "progress-only": { type: "boolean" },
    },
  });
  if (unexpected) throw Error("Unexpected argument");
  if (
    ![
      "doctor",
      "test-deepseek",
      "status",
      "start",
      "stop",
      "extend",
      "sessions",
      "requests",
      "wait",
      "inspect",
      "timeline",
      "artifacts",
      "export",
      "replay",
      "delete",
      "stop-all",
    ].includes(cmd)
  )
    throw Error(
      "Use doctor, test-deepseek, status, start, sessions, requests, wait, inspect, timeline, artifacts, export, replay, extend, stop, stop-all or delete",
    );
  if (v["progress-only"] && cmd !== "wait")
    throw Error("--progress-only is a wait filter");
  if (cmd === "test-deepseek") {
    checkId(v.share);
    checkId(v.provider);
    if (Object.keys(v).some((k) => !["env", "share", "provider"].includes(k)))
      throw Error("Use test-deepseek --share LABEL --provider PROVIDER_ID");
  }
  const cfg = await loadConfig(v.env);
  const peers = [];
  try {
    if (["stop", "stop-all", "delete"].includes(cmd)) {
      const path =
        cmd === "stop-all"
          ? cmd
          : "sessions/" + checkId(v.session) + (cmd === "stop" ? "/stop" : "");
      // Stopping must work on the healthy side even if the other host is down.
      return await paired(["client", "router"], async (side) => {
        const peer = await login(cfg, side);
        peers.push(peer);
        return cmd === "delete"
          ? peer.debug(path, undefined, "DELETE")
          : peer.debug(path, {});
      });
    }
    const client = await login(cfg, "client");
    peers.push(client);
    const router = await login(cfg, "router");
    peers.push(router);
    const both = (...a) => paired(peers, (p) => p.debug(...a));
    if (cmd === "test-deepseek") {
      const lookup = () => boundShare(router, client, cfg, v.share);
      return await testDeepSeek(router, client, lookup, v.provider);
    }
    if (cmd === "doctor") {
      const share = v.share
        ? await binding(router, client, cfg, v.share)
        : undefined;
      const debug = await paired(peers, async (p) => {
        try {
          return await p.debug("status");
        } catch (e) {
          return { unavailable: e.message };
        }
      });
      return {
        authenticated: true,
        ready:
          debug.client.schemaVersion === 1 && debug.router.schemaVersion === 1,
        share,
        debug,
      };
    }
    if (cmd === "status" || cmd === "sessions") return await both(cmd);
    if (cmd === "start") {
      if (!v.share) throw Error("--share required");
      if (
        !v["finish-reason"] &&
        (v["min-history-tool-calls"] || v["published-tool-calls"])
      )
        throw Error("stopWhen requires --finish-reason");
      const b = await binding(router, client, cfg, v.share);
      if (
        b.provider !== "family.devin_oauth" ||
        (v.provider && v.provider !== "devin_oauth")
      )
        throw Error("Requires a Devin OAuth Share");
      if (v.agent && v.agent !== "codebuddy")
        throw Error("Only --agent codebuddy is supported for paired filtering");
      return await start(
        peers,
        {
          sessionId: randomUUID(),
          shareId: b.shareId,
          level: v.level ?? "summary",
          durationSeconds: seconds(v.duration ?? "15m"),
          maxRequests: Number(v["max-requests"] ?? 50),
          maxStorageMiB: Number(v["max-storage"] ?? 512),
          retentionSeconds: seconds(v.retention ?? "86400"),
          ...(v["finish-reason"] && {
            stopWhen: {
              finishReason: v["finish-reason"],
              minHistoryToolCalls: Number(v["min-history-tool-calls"] ?? 0),
              publishedToolCalls: Number(v["published-tool-calls"] ?? 0),
            },
          }),
        },
        v.agent,
      );
    }
    if (["extend", "requests", "wait"].includes(cmd)) {
      const path = "sessions/" + checkId(v.session);
      if (cmd === "requests") return await both(path + "/requests");
      if (cmd !== "wait") return await both(path + "/" + cmd, {});
      let after = Number(v.after ?? 0);
      const until = Date.now() + seconds(v.timeout ?? "30") * 1000;
      do {
        const timeout = Math.min(
          20,
          Math.max(1, Math.ceil((until - Date.now()) / 1000)),
        );
        const rows = await client.debug(
          path + "/requests/wait?after=" + after + "&timeout=" + timeout,
        );
        for (const row of rows) {
          after = row.sequence;
          if (
            v["progress-only"] &&
            (!row.captureComplete ||
              row.summary.diagnosis !== "possible_progress_only_stop")
          )
            continue;
          if (
            v["finish-reason"] &&
            row.summary.finishReason !== v["finish-reason"]
          )
            continue;
          if (
            Number(v["min-history-tool-calls"] ?? 0) >
            (row.summary.historyToolCalls ?? 0)
          )
            continue;
          if (
            v["published-tool-calls"] &&
            row.summary.publishedToolCalls !== Number(v["published-tool-calls"])
          )
            continue;
          return row;
        }
      } while (Date.now() < until);
      return { timedOut: true, after };
    }
    const path = "requests/" + checkId(v["request-id"]);
    if (cmd === "inspect") {
      const result = await both(path);
      const a = result.client.summary,
        b = result.router.summary;
      return {
        ...result,
        sameInput: a.sha256 && a.sha256 === b.sha256,
        sameOutput: a.outputSha256 && a.outputSha256 === b.outputSha256,
      };
    }
    if (cmd === "replay") {
      const recorded = await client.debug(path);
      const replay = await client.debug(path + "/replay", {});
      const match =
        !replay.error &&
        [
          "nativeStop",
          "nativeToolCalls",
          "parsedToolCalls",
          "finishReason",
        ].every((k) => replay[k] === recorded.summary[k]);
      return { match, recorded: recorded.summary, replay };
    }
    if (cmd === "timeline" || (cmd === "artifacts" && !v.stage))
      return await both(path + "/" + cmd);
    if (!v.output) throw Error("--output required for sensitive data");
    const data = await both(
      path + (cmd === "export" ? "/export" : "/artifacts/" + checkId(v.stage)),
    );
    await writeFile(v.output, JSON.stringify(data), {
      flag: "wx",
      mode: 0o600,
    });
    return { saved: v.output };
  } finally {
    await Promise.allSettled(peers.map((p) => p.logout()));
  }
}
if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  run(process.argv.slice(2))
    .then((result) => {
      console.log(JSON.stringify(result, null, 2));
      if (result.ready === false) process.exitCode = 1;
    })
    .catch((e) => {
      console.error(e.message);
      process.exitCode = 1;
    });
}
