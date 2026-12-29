import assert from "node:assert/strict";
import test from "node:test";
import type { ShareView } from "@/lib/types";
import { requestFilterSummary, shareInterfaceGroups } from "@/lib/provider-request-filter";
import { mergePolicyNotices, policyReviewPlan, readPolicyNotice } from "./share-policy-review";

test("an empty published denylist has the same passthrough summary as an omitted filter", () => {
  assert.equal(requestFilterSummary({ mode: "denylist", models: [] }), requestFilterSummary());
  assert.equal(requestFilterSummary({ mode: "denylist", models: ["Model-A"] }), "denylist · Model-A");
});

test("groups interfaces by their signed bound Bundle while preserving different and unreported policies", () => {
  const share = {
    bindings: { claude: "p1", codex: "p2", gemini: "p3" },
    appProviders: {
      claude: [{ id: "decoy", bundleId: "wrong", isCurrent: true }, { id: "p1", name: "Same", bundleId: "b", modelPolicyScope: "global" }],
      codex: [{ id: "p2", name: "Same", bundleId: "b", modelPolicyScope: "per_app" }],
      gemini: [{ id: "p3", name: "Same", bundleId: "c" }],
    },
  } as unknown as ShareView;
  const groups = shareInterfaceGroups(share);
  assert.deepEqual([...groups.keys()], ["bundle:b", "bundle:c"]);
  assert.deepEqual(groups.get("bundle:b")?.map(({app, scope}) => [app, scope]), [["claude", "global"], ["codex", "per_app"]]);
  assert.equal(groups.get("bundle:c")?.[0].scope, undefined);
  delete share.bindings!.codex;
  share.appRuntimes = { codex: { modelPolicy: { mode: "passthrough" } } };
  const unbound = shareInterfaceGroups(share, ["claude", "codex"]).get("app:codex")![0];
  assert.equal(unbound.bound, undefined);
  assert.equal(unbound.policy, undefined);
});

const enabled = { claude: true, codex: true, gemini: false };
const first = async () => undefined;
const second = async () => undefined;

test("policy review skips legacy editors, unchanged models and newly opened interfaces", () => {
  const editors = [{ dirty: true }, { dirty: false, review: first }];
  assert.deepEqual(policyReviewPlan(editors, enabled, enabled), { closing: [], reviewers: [] });
  assert.deepEqual(policyReviewPlan(editors, enabled, { ...enabled, gemini: true }), { closing: [], reviewers: [] });
});

test("policy review asks only changed editors unless an interface is closing", () => {
  const editors = [{ dirty: true, review: first }, { dirty: true }, { dirty: false, review: second }];
  assert.deepEqual(policyReviewPlan(editors, enabled, enabled), { closing: [], reviewers: [first] });
  assert.deepEqual(policyReviewPlan(editors, enabled, { claude: false, codex: false, gemini: true }), {
    closing: ["claude", "codex"], reviewers: [first, second],
  });
});

test("policy review keeps the first title, ordered lines and distinct details", () => {
  assert.equal(mergePolicyNotices([undefined]), undefined);
  assert.deepEqual(mergePolicyNotices([
    undefined, { title: "First", lines: ["A"], details: ["One"] },
    { title: "Second", lines: ["B", "A"], details: ["One", "Two"] },
  ]), { title: "First", lines: ["A", "B", "A"], details: ["One", "Two"] });
});

test("policy review accepts plain text up to 1000 characters and 20 body lines", () => {
  const text = "字".repeat(1000);
  const notice = { title: text, lines: Array(19).fill(text), details: ["<b>text</b>"] };
  assert.deepEqual(readPolicyNotice({ ...notice, extra: "ignored" }), notice);
  assert.deepEqual(readPolicyNotice({ ...notice, details: [] })?.details, []);
});

test("policy review discards malformed, empty or oversized notices", () => {
  const notice = { title: "Title", lines: ["Line"], details: [] };
  const long = "x".repeat(1001);
  for (const invalid of [null, "text", [], {}]) assert.equal(readPolicyNotice(invalid), undefined);
  for (const invalid of [{ title: 3 }, { title: " " }, { title: long },
    { lines: [] }, { lines: "text" }, { lines: [null] }, { lines: [long] }, { lines: ["a\nb"] },
    { details: {} }, { details: [false] }, { details: [long] }, { details: Array(20).fill("x") },
    { lines: Array(21).fill("x") }, { lines: new Array(2) }]) {
    assert.equal(readPolicyNotice({ ...notice, ...invalid }), undefined);
  }
});
