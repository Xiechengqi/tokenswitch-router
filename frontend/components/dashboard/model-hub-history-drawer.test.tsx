import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, type MessageKey, type MessageValues } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import { restoreRoutingVersion, routingEdits, routingHistoryDraft, routingHistoryRows } from "@/lib/model-routing-view";
import type { ModelRoutingHistoryPage, ModelRoutingVersion, UserModelRoutingShare } from "@/lib/types";
import { ModelHubHistoryView, modelRoutingHistory, type HistorySnapshot } from "./model-hub-history-drawer";
import { ModelHubSaveBar } from "./model-hub-save-bar";

const version = (revision: number, targetShareId: string): ModelRoutingVersion => ({
  revision, createdAt: "2026-12-01T12:30:00Z", agentLayers: [],
  routes: [{ appType: "codex", requestedModel: "*", targetShareId }],
});
const shares: UserModelRoutingShare[] = ["a", "b"].map(shareId => ({
  shareId, shareName: "", subdomain: `visible-${shareId}`, apps: ["codex"], access: "owner", directApiUrl: "", isOnline: true, freeAccess: false,
}));
const versions = [version(3, "a"), version(2, "b"), version(1, "private-id")];
const saved = routingHistoryDraft(versions[0]);
const never = () => assert.fail("render must not perform an action");
const protocolLabel = () => "OpenAI";

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (snapshot: HistorySnapshot, unsaved = false, layered = true) =>
    renderToStaticMarkup(<ModelHubHistoryView layer="default" saved={layered ? saved : { ...saved, agentLayers: null }}
      shares={shares} unsaved={unsaved} busy={false} conflict={false} onClose={never} onRestore={never}
      protocolLabel={protocolLabel} locale={locale} t={t} snapshot={snapshot} load={never} />);
  const ready = (rows = versions, next: number | null = null) => ({ page: { versions: rows, next }, error: null, loading: false });

  test(`${locale}: loads on demand, reports failure, retries and pages without discarding earlier rows`, async () => {
    const cursors: (number | null)[] = [];
    const history = modelRoutingHistory(async before => {
      cursors.push(before);
      if (cursors.length % 2) throw new Error("HTTP 503");
      return before == null ? ready(versions.slice(0, 2), 2).page : ready(versions.slice(2)).page;
    });
    assert.ok(render(history.snapshot()).includes(t("common.loading")));
    assert.equal(cursors.length, 0);
    await history.load();
    const failed = render(history.snapshot());
    assert.ok(failed.includes("HTTP 503") && failed.includes(t("common.retry")));
    await history.load();
    const first = render(history.snapshot());
    assert.ok(first.includes(t("gateway.history.older")));
    assert.ok(!first.includes(t("gateway.history.expired")));
    await history.load();
    const retained = render(history.snapshot());
    assert.ok(retained.includes(t("gateway.history.current")) && retained.includes(t("common.retry")));
    await history.load();
    assert.deepEqual(cursors, [null, null, 2, 2]);
    assert.deepEqual(history.snapshot().page.versions, versions);
    assert.ok(!render(history.snapshot()).includes(t("gateway.history.older")));
    const empty = render(ready([]), false, false);
    assert.ok(empty.includes(t("gateway.history.empty")));
    assert.ok(!empty.includes(t("gateway.requests.all")));
    const invalid = modelRoutingHistory(async () => ({ ...ready().page, versions: [{ ...versions[0], createdAt: "invalid" }] }));
    await invalid.load();
    assert.ok(render(invalid.snapshot()).includes(t("gateway.history.invalid")));
  });

  test(`${locale}: latest change, restore options, disabled explanations and private Share labels`, () => {
    const html = render(ready());
    for (const key of ["gateway.history.current", "gateway.history.undo", "gateway.history.restore",
      "gateway.history.missing", "gateway.history.unavailable", "gateway.requests.all"] as const) assert.ok(html.includes(t(key)));
    assert.ok(html.includes("visible-a") && !html.includes("private-id"));
    assert.match(html, /<time [^>]*title=/);
    assert.equal((html.match(/disabled=""/g) || []).length, 1);
    const blocked = render(ready(), true);
    assert.equal((blocked.match(/disabled=""/g) || []).length, 3);
    assert.ok(blocked.includes(t("gateway.history.unsaved")));
    const repeated = render(ready([versions[0], versions[1], version(1, "a")]));
    assert.ok(repeated.includes(t("gateway.history.same")));
    const retained = render(ready(versions.slice(0, 2)));
    assert.ok(retained.includes(t("gateway.history.expired")));
    const many = version(1, "a");
    many.routes = Array.from({ length: 6 }, (_, i) => ({ ...many.routes[0], requestedModel: `model-${i}` }));
    const folded = render(ready([many]));
    assert.ok(folded.includes(t("gateway.history.more", { count: 2 })));
    assert.ok(folded.includes("model-3") && !folded.includes("model-4"));
  });

  test(`${locale}: the save bar opens its edit list after restore and stays folded for ordinary edits`, () => {
    const target = routingHistoryRows({ versions, next: null }, "default")[0].target!;
    const { draft } = restoreRoutingVersion(saved, shares, target, "default");
    const edits = routingEdits(saved, draft);
    const bar = (restored: boolean) => renderToStaticMarkup(<ModelHubSaveBar edits={edits} restored={restored} t={t} problem={null}
      error="" conflict={false} busy={false} protocolLabel={protocolLabel} shareName={id => `visible-${id}`} onUndo={never}
      onUndoAll={never} onSave={never} onFix={never} onReload={never} />);
    assert.match(bar(false), /aria-expanded="false"/);
    const html = bar(true);
    assert.match(html, /aria-expanded="true"/);
    assert.ok(html.includes(t("gateway.save.edit.targets", { queue: "visible-b" })));
  });
}

test("closing or changing accounts drops late results even from a fetch that ignores cancellation", async () => {
  let resolve!: (page: ModelRoutingHistoryPage) => void;
  const old = modelRoutingHistory(() => new Promise(done => { resolve = done; }));
  const pending = old.load();
  old.cancel();
  const fresh = modelRoutingHistory(async () => ({ versions: [], next: null }));
  await fresh.load();
  resolve({ versions, next: null });
  await pending;
  assert.deepEqual(old.snapshot().page.versions, []);
  assert.deepEqual(fresh.snapshot().page.versions, []);
});
