import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { scrollInModalBody } from "./scroll-in-modal";

test("aligns the heading with the modal body without scrolling the dialog", () => {
  const dialog = { scrollTop: 17 };
  const body = {
    parentElement: dialog,
    scrollTop: 40,
    getBoundingClientRect: () => ({ top: 100 }),
  };
  const heading = {
    parentElement: body,
    closest: (selector: string) => selector === ".modal__body" ? body : null,
    getBoundingClientRect: () => ({ top: 250 }),
  };

  scrollInModalBody(heading as unknown as Element);
  assert.equal(body.scrollTop, 40 + (250 - 100));
  assert.equal(dialog.scrollTop, 17);
});

test("does nothing when the heading has no modal body", () => {
  const heading = { closest: () => null } as unknown as Element;
  assert.doesNotThrow(() => scrollInModalBody(heading));
});

test("the share edit dialog avoids scrolling ancestor containers", () => {
  const source = readFileSync(new URL("../components/dashboard/share-edit-dialog.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(source, /scrollIntoView/);
});
