import assert from "node:assert/strict";
import test from "node:test";
import type { Supply } from "./common";
import type { Schedule } from "./schedule";
import { trialDismissed, trialFailureText, trialState, updateTrials, type SupplyFeed } from "./selling-trials";
import { supplyGroups } from "./supply-state";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const applied = { status: "applied" };
const row = (shareId: string, patch: Partial<Supply> = {}) => ({
  shareId, name: "Share " + shareId, subdomain: shareId, authorized: true, reason: "ready",
  model: "one", configRevision: 1, grantRevision: 2, ...patch,
}) as Supply;
const schedule = (patch: Partial<Schedule> = {}): Schedule => ({
  confirmed: true, allowTrial: false, scheduleRevision: 1, plan: { mode: "always" },
  open: true, windows: [{ startMs: 0, endMs: null, clipped: false }], ...patch,
});
const feed = (...items: Supply[]): SupplyFeed => ({
  items, serverNowMs: 100, revision: 1, scheduleVersion: 1, trialsEnabled: true,
  schedules: Object.fromEntries(items.map((s) => [s.shareId, s.schedule ?? schedule()])),
});
const groups = (...items: Supply[]) => [...supplyGroups(feed(...items)).values()];

test("one listing per Share, one daily total per seller, no invented total", () => {
  const on = schedule({ allowTrial: true, trialTodayUnits: "1036800" });
  const all = groups(row("a", { schedule: on }), row("a", { model: "two", schedule: on }),
    row("b", { schedule: on }), row("c", { reason: "schedule_waiting" }));
  const state = trialState(all, true, false)!;
  assert.deepEqual(state.on.map((s) => s.shareId), ["a", "b"]);
  assert.deepEqual(state.off.map((s) => s.shareId), ["c"]);
  assert.equal(state.today, "1036800");
  assert.equal(trialState(groups(row("a", { schedule: schedule({ allowTrial: true }) })), true, false)?.today, undefined);
  assert.equal(trialState(all, false, false), undefined);
  assert.equal(trialState([], true, false), undefined);
});

test("an offer, pending edit, stopped listing or expired window cannot have its trial changed alone", () => {
  const excluded = groups(
    row("a", { authorized: false }), row("b", { needsConsent: true }), row("c", { stopped: true }),
    row("d", { reason: "syncing" }), row("e", { schedule: schedule({ confirmed: false }) }),
    row("f", { reason: "schedule_ended" }), row("g", { schedule: schedule({ windows: [] }) }),
    row("h", { schedule: schedule({ problem: "schedule_unconfirmed" }) }),
    row("i", { schedule: schedule({ ended: { reason: "expired", atMs: 90 } }) }),
    row("j", { policy: { tokenPeriod: "lifetime", expiresAt: 100 } }),
  );
  assert.equal(trialState(excluded, true, false), undefined);
});

test("dismissal belongs to one seller and only hides the invitation, even with blocked storage", () => {
  const values = new Map<string, string>();
  const browser = { localStorage: {
    getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => values.set(key, value),
  } };
  const off = groups(row("a"));
  assert.equal(trialState(off, true, false)?.off.length, 1);
  trialDismissed("seller", true, browser);
  const dismissed = trialDismissed("seller", false, browser);
  assert.equal(trialState(off, true, dismissed), undefined);
  assert.equal(trialDismissed("other", false, browser), false);
  const on = groups(row("a", { schedule: schedule({ allowTrial: true }) }));
  assert.equal(trialState(on, true, dismissed)?.on.length, 1);
  const blocked = { get localStorage(): Storage { throw Error("denied"); } };
  assert.equal(trialDismissed("seller", false, blocked), false);
  assert.equal(trialDismissed("seller", true, blocked), true);
});

test("serial updates continue after a lost response and retry only that Share with its original operation", async () => {
  const targets = ["a", "b", "c", "d"].map((id) => row(id));
  const calls: string[] = [];
  const progress: number[] = [];
  const load = async () => feed(...targets);
  const result = await updateTrials(zh, targets, true, load, async (id, edit) => {
    calls.push(edit.operationId);
    const step = calls.length;
    assert.deepEqual(edit, { configRevision: 1, grantRevision: 2, operationId: edit.operationId, allowTrial: true });
    await Promise.resolve();
    assert.equal(progress.length, step);
    if (id === "b") throw Error("断网");
    return applied;
  }, (step) => progress.push(step));
  assert.deepEqual(progress, [1, 2, 3, 4]);
  assert.equal(new Set(calls).size, 4);
  assert.equal(trialFailureText(zh, result), "3 份已打开，1 份没成功：Share b，断网");
  assert.equal(trialFailureText(en, result), "3 enabled, 1 failed: Share b, 断网");
  const retried = await updateTrials(zh, result.failed, true, load, async (id, edit) => {
    assert.equal(id, "b");
    assert.equal(edit.operationId, calls[1]);
    return applied;
  }, () => {});
  assert.deepEqual(retried, { allowTrial: true, done: 1, failed: [] });
});

test("each close reads fresh revisions, retries changed once and stops on the second conflict", async () => {
  let reads = 0;
  const revisions: number[][] = [];
  const load = async () => {
    const scheduleOn = schedule({ allowTrial: true });
    const patch = { schedule: scheduleOn, configRevision: ++reads, grantRevision: reads + 10 };
    return feed(row("a", patch), row("b", patch));
  };
  const result = await updateTrials(zh, [row("a"), row("b")], false, load, async (id, edit) => {
    assert.equal(edit.allowTrial, false);
    revisions.push([edit.configRevision, edit.grantRevision]);
    if (id === "b" || reads === 1) throw Object.assign(Error("schedule_changed"), { status: 409 });
    return applied;
  }, () => {});
  assert.deepEqual(revisions, [[1, 11], [2, 12], [3, 13], [4, 14]]);
  assert.equal(trialFailureText(zh, result), "1 份已关闭，1 份没成功：Share b，时段或授权再次变化");
});

test("recheck consent, site setting and current choice before writing", async () => {
  const target = row("a");
  for (const latest of [
    feed(row("a", { stopped: true })), { ...feed(target), trialsEnabled: false },
    feed(row("a", { schedule: schedule({ allowTrial: true }) })),
  ]) {
    let writes = 0;
    await updateTrials(zh, [target], true, async () => latest, async () => { writes++; return applied; }, () => {});
    assert.equal(writes, 0);
  }
});
