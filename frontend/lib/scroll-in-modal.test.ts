import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { scrollInModalBody } from "./scroll-in-modal";

function mockModal({ height = 400, offsetHeight = 400, headingTop = 250 } = {}) {
  const dialog = { scrollTop: 17 };
  const body = {
    parentElement: dialog,
    scrollTop: 40,
    offsetHeight,
    getBoundingClientRect: () => ({ top: 100, height }),
  };
  const heading = {
    parentElement: body,
    closest: (selector: string) => selector === ".modal__body" ? body : null,
    getBoundingClientRect: () => ({ top: headingTop }),
  };
  return { dialog, body, heading: heading as unknown as Element };
}

test("aligns the heading with the modal body without scrolling the dialog", () => {
  const { dialog, body, heading } = mockModal();
  scrollInModalBody(heading);
  assert.equal(body.scrollTop, 40 + (250 - 100));
  assert.equal(dialog.scrollTop, 17);
});

test("scrolls by the unscaled distance during a 1.05x modal entrance", () => {
  const { dialog, body, heading } = mockModal({ height: 400 * 1.05, headingTop: 100 + 800 * 1.05 });
  scrollInModalBody(heading);
  assert.ok(Math.abs(body.scrollTop - (40 + 800)) < 1e-6);
  assert.equal(dialog.scrollTop, 17);
});

test("uses scale 1 when either body height is zero", () => {
  for (const dimensions of [{ height: 0 }, { offsetHeight: 0 }, { height: 0, offsetHeight: 0 }]) {
    const { body, heading } = mockModal(dimensions);
    scrollInModalBody(heading);
    assert.equal(body.scrollTop, 40 + (250 - 100));
  }
});

test("does nothing when the heading has no modal body", () => {
  const heading = { closest: () => null } as unknown as Element;
  assert.doesNotThrow(() => scrollInModalBody(heading));
});

test("the share edit dialog avoids scrolling ancestor containers", () => {
  const source = readFileSync(new URL("../components/dashboard/share-edit-dialog.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(source, /scrollIntoView/);
});
