import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { basename, join, relative } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = fileURLToPath(new URL("../", import.meta.url));
const deferred = new Set([
  "share-market-workspace.tsx", "owner-workspace.tsx", "seller-workspace.tsx",
  "share-edit-dialog.tsx", "share-user-grants-editor.tsx", "drawer-panels.tsx",
  "share-connect-dialog.tsx", "share-connection-test.tsx", "client-after-trial-dialog.tsx",
  "share-seat-checkout.tsx", "client-checkout.tsx", "in-place-topup.tsx",
  "wallet-topup-form.tsx", "binance-pay-cashier.tsx", "direct-topup-cashier.tsx",
]);

// Follow runtime imports and re-exports, including barrels. Dynamic import()
// expressions and type-only dependencies do not load code on the first visit.
const graph = new Map<string, string[]>();
function dependencies(file: string) {
  const cached = graph.get(file);
  if (cached) return cached;
  const result: string[] = [];
  const source = ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest);
  for (const node of source.statements) {
    if (ts.isImportDeclaration(node)) {
      const clause = node.importClause;
      const names = clause?.namedBindings;
      if (clause?.isTypeOnly || (!clause?.name && names && ts.isNamedImports(names)
        && names.elements.length && names.elements.every(item => item.isTypeOnly))) continue;
    } else if (ts.isExportDeclaration(node)) {
      const names = node.exportClause;
      if (node.isTypeOnly || (names && ts.isNamedExports(names)
        && names.elements.length && names.elements.every(item => item.isTypeOnly))) continue;
    } else continue;
    if (!node.moduleSpecifier || !ts.isStringLiteral(node.moduleSpecifier)) continue;
    const name = node.moduleSpecifier.text;
    if (!name.startsWith(".") && !name.startsWith("@/")) continue;
    const path = name.startsWith("@/") ? join(root, name.slice(2)) : name;
    const { resolvedModule } = ts.resolveModuleName(path, file, { moduleResolution: ts.ModuleResolutionKind.Bundler }, ts.sys);
    if (resolvedModule) result.push(resolvedModule.resolvedFileName);
  }
  graph.set(file, result);
  return result;
}

for (const route of ["", "share-market", "client-market"]) {
  test("/" + route + " keeps workspaces, editors and checkout out of the initial import graph", () => {
    const entry = join(root, "app/(dashboard)", route, "page.tsx");
    const paths = new Map([[entry, relative(root, entry)]]);
    for (const [file, path] of paths) {
      assert.ok(!deferred.has(basename(file)), path);
      for (const dep of dependencies(file)) {
        if (!paths.has(dep)) paths.set(dep, path + " -> " + relative(root, dep));
      }
    }
    assert.ok(paths.size > 1, "Expected to resolve the dashboard entry");
  });
}
