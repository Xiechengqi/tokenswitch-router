import assert from "node:assert/strict";
import test from "node:test";
import type { ShareView } from "@/lib/types";
import { requestFilterSummary, shareInterfaceGroups } from "@/lib/provider-request-filter";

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
