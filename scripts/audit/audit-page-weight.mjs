import { existsSync, readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { join } from "node:path";

const out = join(process.cwd(), "frontend/out");
if (!existsSync(out)) {
  console.error("frontend/out is missing; run cd frontend && npm run build first");
  process.exit(1);
}

// Home and market budgets use the measured gzip total for initial scripts
// and styles in a production export plus 5%. The vouchers budget is unchanged.
// Never loosen these budgets to hide a regression.
const budgets = {
  "/": 735000,
  "/share-market/": 545000,
  "/token-market/": 532000,
  "/client-market/": 560000,
  "/vouchers/": 524264,
};

const gzipSize = (bytes) => gzipSync(bytes, { level: 6 }).length;
const assetBytes = (url) => {
  const file = join(out, decodeURIComponent(url.replace(/^\//, "")));
  return existsSync(file) ? readFileSync(file) : null;
};
const refs = (html, pattern) => [...html.matchAll(pattern)].map((m) => m[1] || m[2]).filter((u) => u?.startsWith("/_next/"));

let failed = false;
for (const [page, budget] of Object.entries(budgets)) {
  const file = join(out, page.replace(/^\//, ""), "index.html");
  if (!existsSync(file)) {
    console.error(`missing ${file}`);
    failed = true;
    continue;
  }
  const html = readFileSync(file, "utf8");
  const scripts = [...new Set(refs(html, /<script[^>]+src="([^">]+\.js)"/g))];
  const styles = [...new Set(refs(html, /<link[^>]+href="([^">]+\.css)"[^>]*rel="stylesheet"|<link[^>]+rel="stylesheet"[^>]+href="([^">]+\.css)"/g))];
  const rows = [];
  let scriptGzip = 0;
  let styleGzip = 0;
  for (const url of scripts) {
    const bytes = assetBytes(url);
    if (!bytes) continue;
    const gzip = gzipSize(bytes);
    scriptGzip += gzip;
    rows.push({ type: "script", url, bytes: bytes.length, gzip });
  }
  for (const url of styles) {
    const bytes = assetBytes(url);
    if (!bytes) continue;
    const gzip = gzipSize(bytes);
    styleGzip += gzip;
    rows.push({ type: "style", url, bytes: bytes.length, gzip });
  }
  const total = scriptGzip + styleGzip;
  console.log(`${page} scripts ${scriptGzip} B gzip, styles ${styleGzip} B gzip, total ${total} B gzip; budget ${budget} B`);
  for (const row of rows.sort((a, b) => b.gzip - a.gzip).slice(0, 8)) {
    console.log(`  ${row.gzip} B gzip (${row.bytes} B raw) ${row.type} ${row.url}`);
  }
  if (total > budget) {
    console.error(`page weight budget exceeded for ${page}`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
