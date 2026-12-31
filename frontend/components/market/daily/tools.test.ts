import assert from "node:assert/strict";
import test from "node:test";
import type { PublicProviderIdentity } from "@/lib/types";
import type { Review } from "../../../lib/agent-client-compatibility";
import { openingTool, TOOLS, toolOf, toolsFor, toolShelf, toolWarning, verified, worksIn, type ToolSource } from "./tools";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const source = (appType: string, providerType?: string, familyId?: string): ToolSource => ({
  appType, providerType, providerIdentity: familyId ? ({ schemaVersion: 1, familyId, category: "unknown", displayName: "", catalogVersion: "" } as PublicProviderIdentity) : null,
});
const names = (offered: ToolSource) => toolsFor(offered).filter((tool) => tool.fits).map((tool) => tool.name).sort();
const review = (over: Partial<Review>): Review => ({
  familyId: "family.openai_oauth", app: "codex", protocol: "responses", client: "opencode", clientVersion: "1.0.0", status: "supported",
  verificationLevel: "live_verified", verifiedAt: "2026-12-01", capabilities: [], publicLimitations: { en: "Note", zh: "说明" }, ...over,
});

test("a tool fits by its protocols, whoever is behind the Share", () => {
  const claude = ["Claude Code", "FreeHand", "Grok CLI", "OpenCode", "Pi Agent"];
  const codex = ["Antigravity CLI", "CodeBuddy Code", "Codex", "FreeHand", "Grok CLI", "OpenCode", "Pi Agent", "WorkBuddy"];
  const gemini = ["Antigravity CLI", "Gemini CLI", "OpenCode", "Pi Agent"];
  assert.deepEqual(names(source("claude")), claude);
  assert.deepEqual(names(source("claude", "claude", "family.custom_http")), claude);
  assert.deepEqual(names(source("codex", "codex_oauth", "family.openai_oauth")), codex);
  // Chat Completions and Responses are one interface for every supplier.
  assert.deepEqual(names(source("codex", "github_copilot", "family.github_copilot")), codex);
  assert.deepEqual(names(source("gemini")), gemini);
  for (const app of ["claude", "codex", "gemini"]) assert.equal(toolsFor(source(app)).length, TOOLS.length);
});

test("an interface nobody knows gives no verdict and hides nothing", () => {
  for (const app of ["", "images", "Claude"]) {
    assert.deepEqual(toolsFor(source(app)), []);
    assert.equal(worksIn(source(app), "codex"), true);
    assert.equal(toolWarning(source(app), "codex", "buy", zh), null);
  }
});

test("only a review with the real tool reads as verified, and reviewed tools come first", () => {
  const devin = toolsFor(source("codex", "devin_oauth", "family.devin_oauth"));
  const by = (key: string, list = devin) => list.find((tool) => tool.key === key)!;
  assert.equal(verified(by("codex")), true);
  assert.ok(by("codex").limits[0].zh);
  assert.equal(by("opencode").fits, true);
  assert.equal(by("opencode").review, null);
  assert.equal(verified(by("opencode")), false);
  // Tests against our own fixtures: a note, never "verified".
  assert.equal(by("pi").review?.verificationLevel, "fixture_verified");
  assert.equal(verified(by("pi")), false);
  assert.equal(by("pi").limits.length, 1);
  const order = devin.map((tool) => (tool.fits && tool.review ? 0 : tool.fits ? 1 : 2));
  assert.deepEqual(order, [...order].sort());
  assert.ok(order.includes(0) && order.includes(1) && order.includes(2));
  for (const tool of toolsFor(source("claude", "claude", "family.custom_http"))) assert.equal(tool.review, null);
});

test("a tool is out only when every protocol it could use is refused", () => {
  const offered = source("codex", "codex_oauth", "family.openai_oauth");
  const opencode = (rows: Review[]) => toolsFor(offered, rows).find((tool) => tool.key === "opencode")!;
  const refused = review({ status: "unsupported" });
  const one = opencode([refused]);
  assert.deepEqual([one.fits, one.limits.length], [true, 1]);
  assert.equal(verified(one), false);
  const both = opencode([refused, review({ status: "unsupported", protocol: "chat" })]);
  assert.deepEqual([both.matches, both.fits], [true, false]);
  const known = opencode([review({ status: "known_issue" })]);
  assert.deepEqual([known.fits, verified(known), known.limits[0].zh], [true, false, "说明"]);
  const mixed = opencode([refused, review({ protocol: "chat" })]);
  assert.deepEqual([mixed.fits, verified(mixed), mixed.review?.protocol], [true, true, "chat"]);
});

test("the shelf keeps an offer somebody was sent but does not count it", () => {
  const items = [["max", "claude"], ["plus", "codex"], ["ultra", "gemini"], ["odd", "images"]].map(([id, app]) => ({ id, ...source(app) }));
  const ids = (list: { id: string }[]) => list.map((item) => item.id);
  assert.deepEqual(toolShelf(items, ""), { usable: items, guest: undefined, hidden: 0 });
  const plain = toolShelf(items, "codex");
  assert.deepEqual([ids(plain.usable), plain.guest, plain.hidden], [["plus", "odd"], undefined, 2]);
  const linked = toolShelf(items, "codex", "max");
  assert.deepEqual([ids(linked.usable), linked.guest?.id, linked.hidden], [["plus", "odd"], "max", 1]);
  assert.equal(toolShelf(items, "codex", "plus").guest, undefined);
  assert.equal(toolShelf(items, "pi").hidden, 0);
  assert.deepEqual(ids(toolShelf(items, "gemini-cli").usable), ["ultra", "odd"]);
});

test("the address names the tool before the browser does, and nonsense names none", () => {
  const at = (query: string, remembered: string | null = "codex") => openingTool(new URLSearchParams(query), remembered);
  assert.equal(at("tool=claude-code"), "claude-code");
  assert.equal(at(""), "codex");
  assert.equal(at("", null), "");
  assert.equal(at("", "gone"), "");
  assert.equal(at("tool=xxx"), "");
  for (const value of ["constructor", "__proto__", "CODEX", " codex"]) assert.equal(toolOf(value), "");
});

test("a warning names both tools before the buyer pays, and only when one was picked", () => {
  const claude = source("claude");
  assert.equal(toolWarning(claude, "", "buy", zh), null);
  assert.equal(toolWarning(claude, "claude-code", "buy", zh), null);
  assert.deepEqual(toolWarning(claude, "codex", "buy", zh), {
    text: "你选的是 Codex，这份 Share 只能用在 Claude Code 等工具里，买了接不上。", agree: "我知道，仍要购买",
  });
  assert.match(toolWarning(claude, "codex", "join", en)!.text, /You picked Codex\. .*Claude Code.*if you join/);
  assert.equal(new Set((["buy", "rent", "trial", "join"] as const).map((order) => toolWarning(claude, "codex", order, zh)!.agree)).size, 4);
});
