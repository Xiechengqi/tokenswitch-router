import test from "node:test";
import assert from "node:assert/strict";
import { canEnter, workspaceEntry, workspaceHref, workspaceIntent, workspaceStep, workspaceWindow } from "./client-workspace";
import type { OnlineLease } from "./online-client-market";

const lease = { state: "active", alias: "tenant", clientUrl: "https://tenant.example.org",
  leaseId: "rented", installationId: "physical", canOpen: true } as OnlineLease;

test("a paused contract blocks the workspace while the local grant is still valid", () => {
  assert.equal(canEnter({ ...lease, contractStatus: "suspended" }), false);
});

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

test("a new rental has one current setup step until its first successful call", () => {
  const empty = { account: false, pending: false, connected: false, called: false };
  const step = (setup?: OnlineLease["setup"], patch: Partial<OnlineLease> = {}, offline = false) =>
    workspaceStep({ ...lease, setup, ...patch }, offline);
  assert.equal(step(empty), "add");
  assert.equal(step(empty, { selfRental: true }), "add");
  assert.equal(step({ ...empty, pending: true }), "pending");
  assert.equal(step({ ...empty, account: true }), "connect");
  assert.equal(step({ ...empty, account: true, connected: true }), "test");
  for (const done of [step({ account: true, connected: true, called: true, pending: false }), step(undefined),
    step(empty, {}, true), step(empty, { state: "ending" }), step(empty, { reclaimEffectiveAt: 1 }), step(empty, { cutoffAt: 1 })]) {
    assert.equal(done, undefined);
  }
});
