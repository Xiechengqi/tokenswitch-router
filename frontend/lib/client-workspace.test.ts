import test from "node:test";
import assert from "node:assert/strict";
import { canEnter, workspaceEntry, workspaceHref, workspaceIntent, workspaceWindow } from "./client-workspace";
import type { OnlineLease } from "./online-client-market";

const lease = { state: "active", alias: "tenant", clientUrl: "https://tenant.example.org",
  leaseId: "rented", installationId: "physical", canOpen: true } as OnlineLease;

test("workspace navigation keeps lease identity separate from physical Client and Share", () => {
  const id = "rental/a&tab=all";
  assert.equal(workspaceIntent(new URL(workspaceHref(id), "https://router.test").search), id);
  assert.equal(workspaceEntry(id), "/client-market/leases/rental%2Fa%26tab%3Dall/open");
  assert.equal(workspaceWindow(lease).clientId, "rented");
  assert.equal(workspaceWindow(lease).url, lease.clientUrl);
  assert.equal(new URL(workspaceWindow(lease, true).url).searchParams.get("add"), "1");
  for (const kind of ["client", "share", "request"]) {
    assert.equal(workspaceIntent("?tab=mine&focusKind=" + kind + "&focusId=a&action=workspace"), null);
  }
});

test("only a live lease and matching host can launch, including legacy alias leases", () => {
  assert.ok(canEnter(lease));
  assert.ok(canEnter({ ...lease, canOpen: undefined, alias: "rent-a", clientUrl: "https://rent-a.test" }));
  for (const patch of [{ canOpen: false }, { cutoffAt: 1 }, { releasedAt: 2 }, { endedAt: 1 },
    { state: "starting" }, { state: "ending" }, { state: "released" }, { alias: "" },
    { clientUrl: "https://tenant:password@tenant.test" }, { clientUrl: "https://other.test" },
    { clientUrl: "javascript:void(0)" }, { clientUrl: "broken" }]) {
    assert.equal(canEnter({ ...lease, ...patch }), false, JSON.stringify(patch));
  }
});
