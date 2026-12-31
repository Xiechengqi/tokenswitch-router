import assert from "node:assert/strict";
import test from "node:test";
import { chatButtonPosition } from "../chat/client-chat-helpers";
import { stickyHeight, topbarPosition } from "./app-bars";

test("the chat trigger switches from the header to the floating button at lg", () => {
  const header = chatButtonPosition("header").split(" ");
  const floating = chatButtonPosition("floating").split(" ");
  assert.ok(header.includes("flex") && header.includes("size-11"));
  assert.ok(!header.includes("fixed") && !header.includes("hidden"));
  assert.ok(floating.includes("fixed") && floating.includes("hidden"));
  assert.deepEqual(header.filter(c => c.startsWith("lg:")), ["lg:hidden"]);
  assert.deepEqual(floating.filter(c => c.startsWith("lg:")), ["lg:block"]);
});

test("a footer in the document flow reserves no space, even if it wraps", () => {
  assert.equal(stickyHeight("static", 90), "0px");
  assert.equal(stickyHeight("relative", 70), "0px");
  assert.equal(stickyHeight("sticky", 48), "48px");
  assert.equal(stickyHeight("sticky", 90), "90px");
});

test("only a header with a second row scrolls away below xl", () => {
  assert.equal(topbarPosition(true), "-top-16 xl:top-0");
  assert.equal(stickyHeight("sticky", 124, -64), "60px");
  assert.equal(topbarPosition(false), "top-0");
  assert.equal(stickyHeight("sticky", 72, 0), "72px");
});

test("a page bar adds only its own height when pinned below the header", () => {
  assert.equal(stickyHeight("static", 106), "0px");
  assert.equal(stickyHeight("sticky", 106, 72), "106px");
});
