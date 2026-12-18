import assert from "node:assert/strict";
import test from "node:test";

import { AGENT_DISPLAY_NAMES, AGENT_KEYS } from "./agent-detection";
import { agentLogo } from "./agent-logos";

// docs/legal/third-party-notices.md records the same hash.
const FREEHAND_SVG_SHA256 = "d1dc05d0a29946bf085045cfd2bbff9a8d1a21503de9ae9b83263462e5611077";

test("every recognised Agent has a catalog image or currentColor logo with its display name", () => {
  for (const key of AGENT_KEYS) {
    const logo = agentLogo(key);
    assert.ok(logo, `missing logo for ${key}`);
    assert.equal(logo.label, AGENT_DISPLAY_NAMES[key]);
    if ("image" in logo) {
      if (key === "freehand") {
        // A same-origin static file, never a remote URL.
        assert.equal(logo.image, "/agent-icons/freehand.svg");
        continue;
      }
      assert.ok(key === "codebuddy" || key === "workbuddy");
      assert.match(logo.image, /^data:image\/svg\+xml;base64,/);
      continue;
    }
    assert.match(logo.svg, /^<svg[\s>]/);
    assert.match(logo.svg, /currentColor/);
    // No fixed brand colours, sizes or embedded titles survive.
    assert.doesNotMatch(logo.svg, /fill="#/);
    assert.doesNotMatch(logo.svg, /\s(?:width|height|style)="/);
    assert.doesNotMatch(logo.svg, /<title>/);
  }
});

test("Claude Code keeps its catalog brand orange; the other Agents inherit the text colour", () => {
  assert.equal(agentLogo("claude-code")?.color, "#D4915D");
  for (const key of AGENT_KEYS.filter((key) => key !== "claude-code")) {
    assert.equal(agentLogo(key)?.color, undefined, key);
  }
});

test("unknown or missing Agent keys have no logo", () => {
  for (const value of [undefined, null, "", "claude", "CODEX", "cursor", 42]) {
    assert.equal(agentLogo(value), null);
  }
});

test("the bundled FreeHand mark is the unmodified upstream favicon", async () => {
  const { readFile } = await import("node:fs/promises");
  const { createHash } = await import("node:crypto");
  const svg = await readFile(new URL("../public/agent-icons/freehand.svg", import.meta.url));
  assert.equal(createHash("sha256").update(svg).digest("hex"), FREEHAND_SVG_SHA256);
  assert.doesNotMatch(svg.toString("utf8"), /<script|href=|url\(\s*['"]?https?:/i);
});
