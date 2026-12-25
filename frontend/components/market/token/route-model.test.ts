import assert from "node:assert/strict";
import test from "node:test";
import {
  moveReasons,
  band,
  flowLayout,
  hopState,
  MOST_NODES,
  supplyByModel,
  throughNode,
  type Candidate,
  type Flow,
  type Hop,
} from "./route-model";

const flow = (model: string, supplier: string, shareId: string, attempts: number, failed = 0): Flow => ({
  model,
  supplier,
  shareId,
  attempts,
  failed,
  active: 0,
  firstMs: null,
});

test("bands stay inside their nodes and every column carries all traffic", () => {
  const layout = flowLayout([flow("a", "x", "1", 30, 6), flow("a", "y", "2", 10), flow("b", "x", "2", 60)], {
    a: 3,
    c: 2,
  });
  const of = (kind: string) => layout.nodes.filter((n) => n.kind === kind);
  assert.deepEqual(
    of("model").map((n) => [n.id, n.attempts, n.refused]),
    [
      ["b", 60, 0],
      ["a", 40, 3],
      ["c", 0, 2],
    ],
  );
  for (const kind of ["model", "supplier", "share"])
    assert.equal(
      of(kind).reduce((n, x) => n + x.attempts, 0),
      100,
    );
  for (const l of layout.links)
    for (const [i, y] of [
      [l.from, l.y0],
      [l.to, l.y1],
    ]) {
      const n = layout.nodes[i];
      assert.ok(y - l.width / 2 >= n.y - 0.01 && y + l.width / 2 <= n.y + n.height + 0.01);
    }
  assert.ok(layout.nodes.every((n) => n.y >= 0 && n.y + n.height <= layout.height + 0.01));
  const failing = layout.links.find((l) => l.failed)!;
  assert.ok(Math.abs(failing.failedWidth / failing.width - 0.2) < 1e-9);
});

test("a Share stands beside its supplier and the quiet ones fold together", () => {
  const flows = [
    flow("a", "x", "x1", 50),
    flow("a", "y", "y1", 40),
    ...Array.from({ length: MOST_NODES + 2 }, (_, i) => flow("a", "x", "s" + i, 9 - i / 10)),
  ];
  const { nodes } = flowLayout(flows, {});
  const shares = nodes.filter((n) => n.kind === "share");
  assert.equal(shares.length, MOST_NODES);
  assert.deepEqual([shares.at(-1)!.id, shares.at(-1)!.folded], ["", 5]);
  // y1 is the second busiest, yet comes after all of x's.
  assert.equal(shares.at(-2)!.id, "y1");
  assert.deepEqual(flowLayout([], {}), { nodes: [], links: [], height: 0 });
});

test("choosing a node keeps only the paths through it", () => {
  const layout = flowLayout([flow("a", "x", "1", 3), flow("b", "x", "1", 2), flow("b", "y", "2", 2)], {});
  const at = layout.nodes.findIndex((n) => n.id === "2");
  const ids = [...throughNode(layout, at).nodes].map((i) => layout.nodes[i].id).sort();
  assert.deepEqual(ids, ["2", "b", "y"]);
  assert.match(band(10, 20, 4), /^M0 8C.5 8 .5 18 1 18V22/);
});

test("a hop tells waiting, silent, answering and failed apart", () => {
  const hop = (v: Partial<Hop>) =>
    ({ startedMs: 1000, headMs: null, outputMs: null, finishedMs: null, effect: null, ...v }) as Hop;
  assert.deepEqual(hopState(hop({}), 5000), { kind: "waiting", silent: false, ms: 4000 });
  assert.equal(hopState(hop({}), 40_000).silent, true);
  assert.deepEqual(hopState(hop({ headMs: 1100, outputMs: 2800 }), 90_000), {
    kind: "answering",
    silent: false,
    ms: 1800,
  });
  assert.equal(hopState(hop({ finishedMs: 2, effect: "success" }), 3).kind, "done");
  assert.equal(hopState(hop({ finishedMs: 2, effect: "neutral" }), 3).kind, "neutral");
  assert.equal(hopState(hop({ finishedMs: 2, effect: "share" }), 3).kind, "failed");
});

test("APIs with the same supply are one list, and a model without any comes first", () => {
  const share = (id: string, state: Candidate["state"]) => ({ share: id, state }) as Candidate;
  const list = supplyByModel([
    { model: "a", api: "responses", shares: [share("1", "ready"), share("2", "busy")] },
    { model: "a", api: "chat", shares: [share("1", "ready"), share("2", "busy")] },
    { model: "a", api: "messages", shares: [share("1", "cooldown")] },
    { model: "z", api: "responses", shares: [share("2", "busy")] },
  ]);
  assert.deepEqual(
    list.map((m) => [m.model, m.ready, m.groups.map((g) => g.apis.join("+"))]),
    [
      ["z", 0, ["responses"]],
      ["a", 1, ["responses+chat", "messages"]],
    ],
  );
});

test("moves that need not have happened come first", () => {
  const v = moveReasons({ busy: 9, cheaper: 2, unpinned: 3 });
  assert.deepEqual(
    v.list.map((x) => x.why),
    ["unpinned", "cheaper", "busy"],
  );
  assert.deepEqual([v.total, v.avoidable], [14, 5]);
  assert.equal(moveReasons({}).total, 0);
});
