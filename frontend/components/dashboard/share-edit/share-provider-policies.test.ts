import assert from "node:assert/strict";
import test from "node:test";
import type { ShareView } from "@/lib/types";
import { sharePolicyGroups } from "@/lib/provider-request-filter";

test("global scope groups the bound Bundle; independent policies and unknown scope keep App rows", () => {
  const share = {
    bindings: { claude: "p1", codex: "p2" },
    appProviders: {
      claude: [
        { id: "decoy", isCurrent: true },
        { id: "p1", bundleId: "b", modelPolicyScope: "global", modelPolicy: { mode: "passthrough" } },
      ],
      codex: [{ id: "p2", bundleId: "b", modelPolicyScope: "global", modelPolicy: { mode: "passthrough" } }],
    },
  } as unknown as ShareView;
  assert.deepEqual(
    sharePolicyGroups(share).map((row) => row.apps),
    [["claude", "codex"]],
  );
  share.appProviders!.codex![0].modelPolicyScope = "per_app";
  assert.equal(sharePolicyGroups(share).length, 2);
  delete share.appProviders!.codex![0].modelPolicyScope;
  assert.equal(sharePolicyGroups(share)[1].scope, undefined);
  delete share.bindings!.codex;
  delete share.appProviders!.codex;
  assert.equal(sharePolicyGroups(share)[0].scope, "global");
});
