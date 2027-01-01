import assert from "node:assert/strict";
import test from "node:test";
import { HOME_FRAME_KEY, readHomeFrame, writeHomeFrame } from "./home-mine-preview";

const logo = [16, 18, 32, 32];
const link = [150, 12, 90, 44];
const block = [16, 140, 358, 70];
const frame = [390, 4107, logo, [link], [block]];

test("home frames store only the visible geometry, even when controls include account text", () => {
  const bounds = ([left, top, width, height]: number[]) => ({ left, top, right: left + width, bottom: top + height });
  const control = { ...bounds(link), textContent: "seller@example.test", href: "/account/" };
  const entries = new Map<string, string>();
  const storage = { setItem: entries.set.bind(entries) };
  writeHomeFrame(390, 4107, 844, bounds(logo), [control, bounds([410, 12, 40, 44])],
    [bounds(block), bounds([16, 844, 358, 420])], storage);
  const raw = entries.get("tokenswitch.home-frame")!;
  assert.match(raw, /^[\d,\[\]]+$/);
  assert.deepEqual(readHomeFrame(raw, 390), frame);
  assert.equal(readHomeFrame(raw, 391), undefined);

  writeHomeFrame(390, 4107, 844, bounds(logo), Array(40).fill(control), [bounds(block)], storage);
  const saved = readHomeFrame(entries.get(HOME_FRAME_KEY)!, 390)!;
  assert.equal(saved[3].length, 28);
  assert.deepEqual(saved[4], [block]);
});

test("corrupt or out-of-range home frames are discarded as a whole", () => {
  for (const raw of [null, "{", "{}", "[]", "[390,1e999,[1,1,32,32],[],[[1,1,10,10]]]"])
    assert.equal(readHomeFrame(raw, 390), undefined);
  for (const bad of [
    [390, -1, logo, [], [block]], [390, 99999999, logo, [], [block]], [390, "4107", logo, [], [block]],
    [390, 4107, null, [], [block]], [390, 4107, logo, [], []], [...frame, "name"],
    [390, 4107, logo, Array(29).fill(link), [block]],
    ...[[-1, 0, 10, 10], [0, -1, 10, 10], [1, 2, 0, 10], [0, 0, 1, -1], [0, 0, 9999999, 10],
      ["0", 1, 2, 3], [0, null, 2, 3], [1, 2, "3px", 4], [0, 0, 10], [...link, "url"]]
      .map(rect => [390, 4107, logo, [rect], [block]]),
  ]) assert.equal(readHomeFrame(JSON.stringify(bad), 390), undefined);
});
