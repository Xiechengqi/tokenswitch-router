// Check the frozen Client export offline. The Client owns the review policy.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (file) => readFileSync(new URL("../../" + file, import.meta.url));
const hash = (input) => createHash("sha256").update(input).digest("hex");

function checkExport(load) {
  const dir = "docs/assets/compatibility/";
  const manifest = JSON.parse(load(dir + "manifest.json"));
  for (const [name, version] of [
    ["agent-client-compatibility", manifest.catalogVersion],
    ["provider-presentation", manifest.presentationVersion],
  ]) {
    const { catalogVersion, ...payload } = JSON.parse(load("frontend/lib/generated/" + name + ".json"));
    assert.equal(hash(JSON.stringify(payload)), catalogVersion, name + " digest");
    assert.equal(catalogVersion, version, name + " differs from README export");
  }

  const text = load("README.md").toString().replaceAll("\r\n", "\n");
  const markers = [...text.matchAll(/<!-- (BEGIN|END) GENERATED AGENT COMPATIBILITY -->/g)];
  assert.deepEqual(markers.map((m) => m[1]), ["BEGIN", "END"]);
  const block = text.slice(markers[0].index, markers[1].index + markers[1][0].length);
  assert.equal(hash(block), manifest.blockSha256, "README Validator block has changed");
  assert.equal(text.split("https://validator.tokenswitch.org/embed/matrix.svg?theme=auto").length, 2);
  assert.equal(text.split("## Agent 兼容性实测").length, 2);
  assert.doesNotMatch(text, /^## 供应商与 Agent 客户端兼容性|下表汇总项目已审核/m);
  for (const [name, sha] of Object.entries(manifest.icons)) {
    assert.match(name, /^[a-z0-9-]+\.(?:svg|png)$/);
    assert.equal(hash(load(dir + name)), sha, name + " digest");
  }
}

test("README Validator block, both catalogs and local logos match the same release export", () => {
  checkExport(read);
});

test("README edits, stale catalogs and replaced icons cannot pass the export check", () => {
  const override = (file, edit) => (name) => name === file ? edit(read(name).toString()) : read(name);
  assert.throws(() => checkExport(override("README.md", (s) =>
    s.replace("## Agent 兼容性实测", "## Changed"))), /block has changed/);
  assert.throws(() => checkExport(override("docs/assets/compatibility/manifest.json", (s) =>
    JSON.stringify({ ...JSON.parse(s), catalogVersion: "old" }))), /differs from README/);
  const [icon] = Object.keys(JSON.parse(read("docs/assets/compatibility/manifest.json")).icons);
  if (icon) assert.throws(() => checkExport(override("docs/assets/compatibility/" + icon, () => "")), /digest/);
});
