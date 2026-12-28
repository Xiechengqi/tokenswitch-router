import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const hash = (bytes) => createHash("sha256").update(bytes).digest("hex");

export function presentationViolations(catalog) {
  const errors = [];
  const { catalogVersion, ...payload } = catalog;
  if (catalogVersion !== hash(JSON.stringify(payload))) errors.push("catalog content hash mismatch");
  if (catalog.schemaVersion !== 1) errors.push("unsupported catalog schema");
  for (const [id, icon] of Object.entries(catalog.icons ?? {})) {
    const image = icon.mode === "image";
    const bytes = image ? Buffer.from(icon.content.split(",")[1] ?? "", "base64") : Buffer.from(icon.content);
    if (!["inline", "image"].includes(icon.mode) || hash(bytes) !== icon.sha256) errors.push(`${id}: asset hash/mode mismatch`);
    if (image && !/^data:image\/(png|svg\+xml);base64,/.test(icon.content)) errors.push(`${id}: invalid image data URL`);
    const svg = !image || icon.content.startsWith("data:image/svg+xml;");
    if (svg && (/<(?:script|foreignObject)\b|\bon\w+\s*=|(?:href|src)\s*=\s*["'](?:https?:|\/\/|javascript:)/i.test(bytes.toString()))) errors.push(`${id}: active/external SVG`);
  }
  for (const [id, family] of Object.entries(catalog.families ?? {})) {
    if (!Object.hasOwn(catalog.categories ?? {}, family.category)) errors.push(`${id}: missing category`);
    if (!Object.hasOwn(catalog.icons ?? {}, family.icon)) errors.push(`${id}: missing icon`);
  }
  return errors;
}

const MARKS = "frontend/public/provider-marks";
const LITE = "frontend/lib/generated/provider-marks.json";
const AGENT_MARKS = "frontend/lib/generated/agent-marks.json";
const AGENT_ICONS = ["claude", "openai", "grok", "opencode"];

/** The browser loads one small file per logo instead of the whole catalog.
 * Every file and index comes from the frozen catalog, never from hand edits. */
export function providerMarks(catalog) {
  const files = new Map();
  const icons = {};
  for (const [id, icon] of Object.entries(catalog.icons)) {
    const type = icon.mode === "image" ? icon.content.match(/^data:image\/(png|svg\+xml);base64,/)[1] : "svg+xml";
    let bytes = icon.mode === "image" ? Buffer.from(icon.content.split(",")[1], "base64") : icon.content;
    let mode = "image";
    if (icon.mode === "inline" && bytes.includes("currentColor")) {
      const fixed = /(?:fill|stroke|stop-color|color)(?:=["']|:)\s*#/i.test(bytes);
      // One colour: the page paints it. Several: paint the brand colour here.
      if (fixed) bytes = bytes.replaceAll("currentColor", icon.defaultColor);
      else mode = "mask";
    }
    const name = `${id}.${type === "png" ? "png" : "svg"}`;
    files.set(`${MARKS}/${name}`, Buffer.from(bytes));
    icons[id] = { mode, content: `/provider-marks/${name}`, ...(icon.defaultColor ? { defaultColor: icon.defaultColor } : {}) };
  }
  files.set(LITE, Buffer.from(`${JSON.stringify({ ...catalog, icons })}\n`));
  files.set(AGENT_MARKS, Buffer.from(`${JSON.stringify(Object.fromEntries(AGENT_ICONS.map((id) => [id, catalog.icons[id].content])))}\n`));
  return files;
}

function markViolations(repoRoot, catalog) {
  const files = providerMarks(catalog);
  const errors = [];
  for (const [file, bytes] of files) {
    const target = path.join(repoRoot, file);
    if (!fs.existsSync(target) || !fs.readFileSync(target).equals(bytes)) errors.push(`${file}: differs from the frozen catalog; run node scripts/audit/audit-provider-presentation.mjs --write`);
  }
  const folder = path.join(repoRoot, MARKS);
  for (const name of fs.existsSync(folder) ? fs.readdirSync(folder) : []) {
    if (!files.has(`${MARKS}/${name}`)) errors.push(`${MARKS}/${name}: not in the frozen catalog`);
  }
  return errors;
}

export function auditProviderPresentation(repoRoot = root) {
  const read = (file) => fs.readFileSync(path.join(repoRoot, file), "utf8");
  const backend = read("assets/provider-presentation.json");
  const frontend = read("frontend/lib/generated/provider-presentation.json");
  const errors = presentationViolations(JSON.parse(backend));
  if (backend !== frontend) errors.push("frontend/backend catalog mismatch");
  const fixtures = JSON.parse(read("assets/provider-identity-fixtures.json"));
  const catalog = JSON.parse(backend);
  if (fixtures.length !== Object.keys(catalog.families).length) errors.push("family fixtures incomplete");
  for (const fixture of fixtures) {
    if (fixture.expectedCategory !== catalog.families[fixture.name]?.category) errors.push(`${fixture.name}: fixture category mismatch`);
  }
  errors.push(...markViolations(repoRoot, catalog));
  return errors;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.includes("--write")) {
    const catalog = JSON.parse(fs.readFileSync(path.join(root, "assets/provider-presentation.json"), "utf8"));
    fs.mkdirSync(path.join(root, MARKS), { recursive: true });
    for (const [file, bytes] of providerMarks(catalog)) fs.writeFileSync(path.join(root, file), bytes);
  }
  const errors = auditProviderPresentation();
  if (errors.length) throw new Error(errors.join("\n"));
  console.log("provider presentation: independent frozen catalogs, asset hashes and family fixtures verified");
}
