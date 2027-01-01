import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { interpolate, messages, type AppLocale } from "./i18n-all";
import {
  isRouterUpgradeTerminal, mergeRouterUpgradeLogs, mergeRouterUpgradeTask, routerUpgradeDismissedKey,
  SINA_GITHUB_PROXY, upgradeDownloadOptions, upgradeIdleMinutes, upgradeIdleWaitText, upgradeRateInput,
} from "./router-upgrade";
import type { RouterUpgradeIdleWait, RouterUpgradeLog, RouterUpgradeTask } from "./types";

function task(id: string, revision = 1, startedAt = "2026-11-27T00:00:00Z"): RouterUpgradeTask {
  return { schemaVersion: 1, taskId: id, revision, status: "running", phase: "downloading", canCancel: true,
    actor: "admin@example.test", sourceInstanceId: "old", target: null, targetSha256: null,
    binaryReplaced: false, restartConfirmed: false, startedAt, updatedAt: startedAt, finishedAt: null,
    downloadedBytes: 0, totalBytes: null, progress: null, error: null, persistenceError: false,
    lastSeq: 0, logsTruncated: false, logs: [] };
}

function log(taskId: string, seq: number): RouterUpgradeLog {
  return { taskId, seq, step: 2, totalSteps: 7, level: "info", message: String(seq), progress: null, at: "2026-11-27T00:00:00Z" };
}

test("replayed logs are deduplicated, ordered, scoped and bounded", () => {
  const lines = mergeRouterUpgradeLogs([log("a", 2)], [log("a", 1), log("a", 2), log("b", 3)], "a");
  assert.deepEqual(lines.map((line) => line.seq), [1, 2]);
  const bounded = mergeRouterUpgradeLogs([], Array.from({ length: 1010 }, (_, index) => log("a", index + 1)), "a");
  assert.equal(bounded.length, 1000);
  assert.equal(bounded[0].seq, 11);
});

test("an older status response cannot regress a completed SSE state", () => {
  const completed = { ...task("a", 5), status: "cancelled" as const, canCancel: false, logs: [log("a", 2)] };
  const latePoll = { ...task("a", 3), logs: [log("a", 1)] };
  const merged = mergeRouterUpgradeTask(completed, latePoll);
  assert.equal(merged.status, "cancelled");
  assert.equal(merged.canCancel, false);
  assert.deepEqual(merged.logs.map((line) => line.seq), [1, 2]);
});

test("a late previous-task response cannot replace the next upgrade", () => {
  const newer = task("new", 1, "2026-11-27T00:01:00Z");
  assert.equal(mergeRouterUpgradeTask(newer, task("old", 99)).taskId, "new");
  assert.equal(mergeRouterUpgradeTask(task("old"), newer).taskId, "new");
});

test("upgrade settings use decimal MB/s and normalized proxy prefixes", () => {
  assert.deepEqual(upgradeDownloadOptions("", null), { options: {}, invalidRate: false, invalidProxy: false });
  assert.deepEqual(upgradeDownloadOptions("1", SINA_GITHUB_PROXY).options,
    { maxDownloadBytesPerSecond: 1_000_000, githubProxyBaseUrl: "https://sina.dev" });
  assert.deepEqual(upgradeDownloadOptions(".5", " https://MIRROR.example:8443/gh/ ").options,
    { maxDownloadBytesPerSecond: 500_000, githubProxyBaseUrl: "https://mirror.example:8443/gh" });
  for (const rate of [".", "0", "-1", "1e2", "1.0000001", "0.0000001", "9007199254.740992"]) {
    assert.equal(upgradeDownloadOptions(rate, null).invalidRate, true, rate);
  }
  for (const proxy of ["", "https:mirror.test", "https:///mirror.test", "http://mirror.test", "https://@mirror.test",
    "https://me:pw@mirror.test", "https://mirror.test/gh?", "https://mirror.test/#", "https://mirror.test:0",
    "https://mirror.test/" + "镜".repeat(230)]) {
    assert.equal(upgradeDownloadOptions("", proxy).invalidProxy, true, proxy);
  }
});

test("the idle wait takes whole minutes from 1 to 1440 and blank upgrades right away", () => {
  assert.deepEqual(upgradeIdleMinutes(""), { minutes: null, invalid: false });
  assert.deepEqual(upgradeIdleMinutes("  "), { minutes: null, invalid: false });
  assert.deepEqual(upgradeIdleMinutes(" 15 "), { minutes: 15, invalid: false });
  assert.deepEqual(upgradeIdleMinutes("1440"), { minutes: 1440, invalid: false });
  for (const input of ["0", "1441", "1.5", "-3", "1e2", "ten", "00000"]) {
    assert.equal(upgradeIdleMinutes(input).invalid, true, input);
    assert.equal(upgradeIdleMinutes(input).minutes, null, input);
  }
});

const busy: RouterUpgradeIdleWait = {
  minutes: 1, since: "2027-01-01T12:00:00Z", inFlight: 3, lastActivityAt: null, readyAt: null, skipped: false,
};

function idleText(locale: AppLocale, at: string, wait = busy) {
  return upgradeIdleWaitText(wait, Date.parse(`2027-01-01T${at}Z`), locale,
    (key, values) => interpolate(messages[locale][key], values));
}

test("the idle panel counts elapsed minutes and time to relaxation in both languages", () => {
  assert.equal(idleText("zh-CN", "12:09:59"),
    "已等 9 分钟。有 3 个 AI 请求进行中。再过 1 分钟还等不到连续 1 分钟空闲，就在没有请求进行时安装。");
  assert.equal(idleText("en", "12:09:59", { ...busy, minutes: 30 }),
    "Waited 9 min. 3 AI request(s) running. If there’s no 30-minute gap in the next 21 min, installation starts as soon as no requests are running.");
  const quiet = { ...busy, inFlight: 0, lastActivityAt: busy.since, readyAt: "2027-01-01T12:01:00Z" };
  assert.match(idleText("zh-CN", "12:00:30", quiet), /已等 0 分钟。上次 AI 请求.*约 .* 安装。再过 10 分钟/);
});

test("the idle panel switches to the first gap only when the server reports relaxation", () => {
  assert.equal(idleText("zh-CN", "12:12:00"), "已等 12 分钟。有 3 个 AI 请求进行中。");
  const relaxed = { ...busy, relaxedAt: "2027-01-01T12:10:00Z" };
  assert.equal(idleText("zh-CN", "12:12:00", relaxed),
    "已等 12 分钟，一直没有连续 1 分钟的空闲。现在只要没有请求在进行就安装。目前有 3 个 AI 请求进行中。");
  assert.equal(idleText("en", "12:12:00", relaxed),
    "Waited 12 min without a 1-minute gap. Installation now starts as soon as no AI requests are running. 3 still running.");
});

test("stored download limits round-trip through MB/s to the same byte per second", () => {
  assert.equal(upgradeRateInput({ value: null, unit: "KiB/s" }), "");
  const cases = [
    [{ value: 256, unit: "KiB/s" }, "0.262144", 262_144],
    [{ value: 1, unit: "MiB/s" }, "1.048576", 1_048_576],
    [{ value: 1, unit: "B/s" }, "0.000001", 1],
    [{ value: Number.MAX_SAFE_INTEGER, unit: "B/s" }, "9007199254.740991", Number.MAX_SAFE_INTEGER],
  ] as const;
  for (const [stored, mb, bytes] of cases) {
    assert.equal(upgradeRateInput(stored), mb);
    assert.equal(upgradeDownloadOptions(mb, null).options.maxDownloadBytesPerSecond, bytes);
  }
});

test("progress-only revisions advance bytes and keep the same last log sequence across replays", () => {
  const first = { ...task("a", 1), logs: [log("a", 1)], lastSeq: 1 };
  const second = { ...task("a", 2), downloadedBytes: 2048, lastSeq: 1 };
  const merged = mergeRouterUpgradeTask(first, second);
  assert.equal(merged.downloadedBytes, 2048);
  assert.deepEqual(merged.logs, first.logs);
  assert.deepEqual(mergeRouterUpgradeTask(merged, first), merged);
});

test("only final results can be dismissed and dismissal scopes are per account", () => {
  for (const status of ["running", "restarting", "cancelling"] as const) assert.equal(isRouterUpgradeTerminal(status), false);
  for (const status of ["success", "failed", "cancelled", "interrupted"] as const) assert.equal(isRouterUpgradeTerminal(status), true);
  assert.notEqual(routerUpgradeDismissedKey("admin-a"), routerUpgradeDismissedKey("admin-b"));
});

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("a token rotation without a login epoch restarts the subscription and keeps the task", () => {
  const hook = read("../components/settings/use-router-upgrade.ts");
  assert.match(hook, /auth\.loginEpoch \? "" : `:\$\{auth\.accessToken \|\| ""\}:\$\{auth\.refreshToken \|\| ""\}`/);
  assert.match(hook, /let latest: RouterUpgradeTask \| null = carried\.current\.owner === owner \? carried\.current\.task : null;/);
});

test("a rejected start or cancel is an action error, not a status outage", () => {
  const hook = read("../components/settings/use-router-upgrade.ts");
  assert.doesNotMatch(hook, /actionError: [^}]*unavailable: true/);
});

test("status blips never trap the restart and rollback confirm dialog", () => {
  const panel = read("../components/settings/version-panel.tsx");
  assert.match(panel, /busy=\{!!busy\}/);
  assert.doesNotMatch(panel, /busy=\{serviceLocked\}/);
});

test("the progress panel uses the dashboard's h-9 controls", () => {
  const panel = read("../components/settings/upgrade-progress-panel.tsx");
  assert.doesNotMatch(panel, /min-h-11/);
});

test("the upgrade log keeps a fixed height instead of sharing the panel's", () => {
  const panel = read("../components/settings/upgrade-progress-panel.tsx");
  const css = read("../app/globals.css");
  assert.match(panel, /role="log"[\s\S]*?className="upgrade-progress-log [^"]*shrink-0[^"]*overflow-y-auto/);
  assert.doesNotMatch(panel, /minmax\(0,1fr\)/);
  assert.match(css, /\.upgrade-progress-log \{ height: var\(--size-upgrade-log\); \}/);
  assert.match(css, /\.upgrade-progress-log \{ height: var\(--size-upgrade-log-wide\); \}/);
});
