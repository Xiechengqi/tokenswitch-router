import assert from "node:assert/strict";
import test from "node:test";
import { diffOf } from "./settings-diff";
import type { Editable } from "./settings-draft";

const stored: Editable = {
  suppliers: { codex_oauth: 100000, openrouter: 200000 },
  apiRules: { codex_oauth: ["responses"], openrouter: ["chat"] },
  products: [{ model: "m", priceKey: "m", enabled: true, sources: { codex_oauth: null } }],
};

test("saving unchanged settings lists nothing", () => {
  assert.deepEqual(diffOf(stored, structuredClone(stored)), []);
});

test("an API-only edit is listed", () => {
  const next = structuredClone(stored);
  next.apiRules.codex_oauth = ["messages"];
  assert.deepEqual(diffOf(stored, next), [
    {
      kind: "supplier",
      id: "codex_oauth",
      edits: [
        { what: "api", supplier: undefined, api: "messages", on: true },
        { what: "api", supplier: undefined, api: "responses", on: false },
      ],
    },
  ]);
});

test("a model edit names every value with what it was", () => {
  const next = structuredClone(stored);
  next.products[0] = {
    model: "m",
    priceKey: "n",
    enabled: false,
    sources: { codex_oauth: 50000, openrouter: null },
    apiRules: { openrouter: ["chat"] },
  };
  assert.deepEqual(diffOf(stored, next)[0].edits, [
    { what: "status", from: true, to: false },
    { what: "priceKey", from: "m", to: "n" },
    { what: "discount", supplier: "codex_oauth", from: null, to: 50000 },
    { what: "discount", supplier: "openrouter", from: undefined, to: null },
    { what: "rules", supplier: "openrouter", own: true },
  ]);
});

test("a removed supplier and a new model are one line each", () => {
  const next = structuredClone(stored);
  delete next.suppliers.openrouter;
  delete next.apiRules.openrouter;
  next.products.push({ model: "new", priceKey: "new", enabled: true, sources: { codex_oauth: null } });
  assert.deepEqual(
    diffOf(stored, next).map((c) => [c.id, c.edits.map((e) => e.what)]),
    [
      ["openrouter", ["discount"]],
      ["new", ["status", "discount"]],
    ],
  );
});
