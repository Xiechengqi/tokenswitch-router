import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { crc32 } from "node:zlib";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { moveError, moveOptions, readBackup, type Move, type Moves } from "@/lib/client-moves";
import { interpolate, messages } from "@/lib/i18n-all";
import type { OnlineLease } from "@/lib/online-client-market";
import { MoveResult, useMoveCard } from "./workspace-move";

const lease = (alias: string) => ({ leaseId: alias, alias, state: "active" } as OnlineLease);
const rows = ["west", "east", "south"].map(lease);
const empty = { workspaceMoveV1: true, moveAccounts: 0, moveProviders: 0, moveShares: 0 };
const full = { ...empty, moveAccounts: 2, moveShares: 1 };
const job: Move = { id: "move", old: "east", new: "west", oldLeaseId: "east", newLeaseId: "west", backup: false, state: "holding" };
const refresh = () => {};

function Card({ data, index }: { data: Moves; index: number }) {
  const card = useMoveCard(rows[index], { data, rows, refresh });
  return <>{!card.blocked && card.actions(refresh)}{card.panel}</>;
}
function render(data: Moves, index = 0) {
  return renderToStaticMarkup(<LocaleProvider><Card data={data} index={index} /></LocaleProvider>);
}

test("first step offers add and backup, one source or a choice of eligible sources", () => {
  const data: Moves = { clients: { west: empty }, moves: [] };
  assert.match(render(data), /Add account.*Import a backup/);
  data.clients.east = full;
  assert.match(render(data), /Move from east.*Add account/);
  assert.doesNotMatch(render(data), /Import a backup/);
  data.clients.south = full;
  assert.deepEqual(moveOptions("west", rows, data).sources.map(l => l.alias), ["east", "south"]);
  assert.match(render(data), /Move from east.*Add account/);
  data.clients.west = { ...empty, workspaceMoveV1: false };
  assert.equal(moveOptions("west", rows, data).upgrade?.leaseId, "west");
  assert.doesNotMatch(render(data), /Move from|Import a backup/);
  data.clients.west = full;
  assert.doesNotMatch(render(data), /Move from|Import a backup/);
  data.moves = [{ ...job, state: "completed" }];
  assert.match(render(data, 1), /Your accounts were moved to west\./);
  assert.doesNotMatch(render(data, 1), /Add account/);
  data.moves = [{ ...job, state: "cleanup" }];
  assert.match(render(data, 1), /You can use the old Client again/);
});

test("progress, cancellation boundary, rejection and the final address list", () => {
  function step(fields: Partial<Move>) {
    return renderToStaticMarkup(<LocaleProvider><MoveResult job={{ ...job, ...fields }} end={false} refresh={refresh} /></LocaleProvider>);
  }
  for (const state of ["holding", "importing", "retrying", "restoring", "cleanup", "activating", "syncing"] as const) {
    const html = step({ state });
    assert.ok(html.includes(messages.en[`workspace.move.${state}`]));
    assert.ok(html.includes(messages.en["workspace.move.background"]));
    assert.equal(html.includes(messages.en["workspace.move.cancel"]), ["holding", "importing", "retrying"].includes(state));
  }
  assert.match(step({ state: "failed", error: "move_not_empty" }), /Choose an empty Client/);
  const result = { shares: [{ old: "a--east", new: "a--west", reauthorize: true }], relogin: [2], bound: ["device"], routes: 1, keys: 1 };
  assert.match(step({ state: "completed", result }), /a--east.*a--west.*Grant access again.*Gateway routes and keys.*Sign in again.*device/);
  const late = { ...result, shares: [{ ...result.shares[0], pending: true }] };
  assert.match(step({ state: "completed", result: late }), /reached the Router yet/);
  assert.doesNotMatch(step({ state: "completed", result }), /reached the Router yet/);
  assert.match(step({ state: "failed", backup: true, error: "move_invalid" }), /damaged or invalid|download it again/i);
  assert.ok(step({ state: "failed", error: "move_invalid" }).includes(messages.en["workspace.move.failed"]));
  const imported = step({ state: "completed", backup: true, result: { ...result, routes: 0, keys: 0 } });
  assert.match(imported, /Backup imported/);
  assert.doesNotMatch(imported, /Gateway routes/);
  const same = step({ state: "completed", backup: true, result: { ...result, shares: [{ ...result.shares[0], new: result.shares[0].old }] } });
  assert.match(same, /addresses did not change/);
  assert.ok(!same.includes(messages.en["workspace.move.direct"]));
  const zh = messages["zh-CN"];
  assert.equal(interpolate(zh["workspace.move.from"], { old: "east" }), "从 east 搬过来");
  assert.equal(interpolate(zh["workspace.move.old"], { new: "west" }), "账号已搬到 west。");
  assert.equal(zh["workspace.move.retrying"], "新 Client 没有回应，正在重试");
  assert.equal(zh["workspace.move.import"], "导入备份");
});

const portable = JSON.stringify({ version: 1, leaseId: "east", accounts: [{}, {}], providers: { providers: [] }, shares: [{}] });
function zip(name = "workspace.json", body = portable, corrupt = false, method = 0) {
  const header = new DataView(new ArrayBuffer(30));
  const data = new TextEncoder().encode(body);
  header.setUint32(0, 0x04034b50, true);
  header.setUint16(8, method, true);
  header.setUint32(14, crc32(data) + Number(corrupt), true);
  header.setUint32(18, data.length, true);
  header.setUint32(22, data.length, true);
  header.setUint16(26, name.length, true);
  return new Blob([header, name, data, "server-store.sqlite3"]);
}

test("only the first stored workspace is uploaded, never SQLite or a live lease", async () => {
  const backup = await readBackup(zip(), []);
  assert.equal(await backup.data.text(), portable);
  assert.equal(backup.shares, 1);
  assert.equal(backup.accounts, 2);
  await assert.rejects(readBackup(zip(), ["east"]), e => moveError(e) === "workspace.move.live");
  await assert.rejects(readBackup(zip("manifest.json"), []), e => moveError(e) === "workspace.move.legacy");
  for (const invalid of [new Blob(), zip("../workspace.json"), zip(undefined, "{"), zip(undefined, portable, true),
    zip(undefined, portable, false, 8), zip().slice(0, 50), zip(undefined, '{"version":2}')]) {
    await assert.rejects(readBackup(invalid, []), e => moveError(e) === "workspace.move.invalid");
  }
  assert.match(messages["zh-CN"]["workspace.move.legacy"], /旧版本导出/);
  assert.match(messages["zh-CN"]["workspace.move.live"], /搬过来/);
});
