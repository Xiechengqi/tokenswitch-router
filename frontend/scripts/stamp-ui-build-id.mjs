import fs from "node:fs";
import path from "node:path";
import { require as loadTS } from "tsx/cjs/api";

const outDir = "out";
const { routeMessageRegions, SUPPORTED_LOCALES } = loadTS("../lib/i18n.ts", import.meta.url);
const chunkDir = path.join(outDir, "_next/static/chunks");
const chunks = fs.readdirSync(chunkDir).filter(name => name.endsWith(".js"))
  .map(name => [name, fs.readFileSync(path.join(chunkDir, name), "utf8")]);
const catalogs = new Map();

function catalogUrl(locale, region) {
  const id = `${locale}/${region}`;
  if (catalogs.has(id)) return catalogs.get(id);
  const messages = loadTS(`../lib/i18n-catalogs/${id}.ts`, import.meta.url).default;
  const pairs = Object.entries(messages).slice(0, 2).map(([key, text]) => JSON.stringify(key) + ":" + JSON.stringify(text));
  const matches = chunks.filter(([, source]) => pairs.every(pair => source.includes(pair)));
  if (matches.length !== 1)
    throw new Error(`Expected one chunk for ${id}, found ${matches.length}: ${matches.map(([name]) => name).join(", ")}`);
  const url = "/_next/static/chunks/" + encodeURIComponent(matches[0][0]);
  catalogs.set(id, url);
  return url;
}

function preloadScript(route) {
  const regions = routeMessageRegions(route);
  const urls = Object.fromEntries(SUPPORTED_LOCALES.map(locale => [locale, regions.map(region => catalogUrl(locale, region))]));
  return `<script>for(const href of ${JSON.stringify(urls)}[document.documentElement.lang]||[]){
    const link=document.createElement("link");link.rel="preload";link.as="script";link.href=href;document.head.appendChild(link)
  }</script>`;
}

const payload = fs.readFileSync(path.join(outDir, "__next._full.txt"), "utf8");
const match = payload.match(/"b":"([^"\\]+)"/);
const id = match?.[1] || "";
if (!id) {
  throw new Error("frontend export has no Next build id to stamp");
}
const meta = `<meta name="ccr-ui-build" content="${id}"/>`;

function stamp(file) {
  const source = fs.readFileSync(file, "utf8");
  if (source.includes(meta) || !source.includes("<head>")) return;
  const stamped = source.replace("<head>", `<head>${meta}`);
  if (stamped === source) throw new Error(`${file} has no head to stamp`);
  fs.writeFileSync(file, stamped);
}

function walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.name.endsWith(".html")) stamp(full);
  }
}

walk(outDir);

// The Rust binary embeds this export. Reject a broken document contract at
// build time, before it can turn public URLs into generic shells in production.
const pages = JSON.parse(fs.readFileSync("lib/public-pages.json", "utf8"));
const titles = new Set();
for (const [route, { title, description }] of Object.entries(pages)) {
  const file = path.join(outDir, route, "index.html");
  const html = fs.readFileSync(file, "utf8");
  const head = html.slice(0, html.indexOf("</head>"));
  const escape = (value) => value.replaceAll("&", "&amp;").replaceAll('"', "&quot;")
    .replaceAll("'", "&#x27;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  if (titles.has(title) || !head.includes(`<title>${escape(title)}</title>`) ||
      !head.includes(`name="description" content="${escape(description)}"`) ||
      head.match(/<title>/g)?.length !== 1 || head.match(/name="description"/g)?.length !== 1 ||
      /name="robots"[^>]*noindex|rel="canonical"|property="og:url"/.test(head)) {
    throw new Error(`Invalid static metadata for ${route}`);
  }
  titles.add(title);
  if (route === "/login/" ? !html.includes("<h1") : !html.includes('<div id="router-preview"></div>')) {
    throw new Error(`Missing public content or Router preview slot for ${route}`);
  }
  if (route !== "/login/") {
    const script = preloadScript(route);
    if (!head.includes(script)) fs.writeFileSync(file, html.replace("</head>", script + "</head>"));
  }
}
