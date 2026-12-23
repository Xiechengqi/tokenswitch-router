import assert from "node:assert/strict";
import test from "node:test";
import { repairImageHistory, requestLogTabs, type RepairPage } from "./share-image-history";
import type { CodexImageSummary, ShareRequestLog } from "./types";

const log = (value: Partial<ShareRequestLog>) => ({ requestKind: "text", ...value }) as ShareRequestLog;
const chat = (value: Partial<CodexImageSummary>) => log({ imageSummary: value as CodexImageSummary });

test("only text shows until the Share has had an image or video request", () => {
  assert.deepEqual(requestLogTabs([]), ["text"]);
  assert.deepEqual(requestLogTabs([log({})]), ["text"]);
  assert.deepEqual(requestLogTabs([log({ requestKind: "video" })]), ["text", "video"]);
  assert.deepEqual(requestLogTabs([log({ requestKind: "image" })]), ["text", "image"]);
  assert.deepEqual(requestLogTabs([], { video: true, image: true }), ["text", "image", "video"]);
});

test("an offered but unused image tool and health checks are not image requests", () => {
  assert.deepEqual(requestLogTabs([chat({ status: "declared" }), chat({ status: "unused" })]), ["text"]);
  assert.deepEqual(requestLogTabs([log({ requestKind: "image", isHealthCheck: true })]), ["text"]);
  assert.deepEqual(requestLogTabs([chat({ status: "completed" })]), ["text", "image"]);
  assert.deepEqual(requestLogTabs([chat({ status: "unused", isTest: true })]), ["text", "image"]);
});

function run(pages: (RepairPage | Error)[], start = 0, extra = {}) {
  const calls: number[] = [];
  let saved = start;
  const done = repairImageHistory({
    load: () => saved,
    save: value => { saved = value; },
    fetchPage: async after => {
      calls.push(after);
      const page = pages.shift();
      if (!page || page instanceof Error) throw page ?? new Error("no page");
      return page;
    },
    stopped: () => false,
    ...extra,
  });
  return done.then(changed => ({ changed, calls, saved }));
}

test("repair follows pages, counts changes and resumes from the saved position", async () => {
  assert.deepEqual(await run([
    { changed: 1, hasMore: true, nextSequence: 51 },
    { changed: 2, hasMore: false, nextSequence: 80 },
  ], 7), { changed: 3, calls: [7, 51], saved: 80 });
});

test("repair is bounded per run and keeps its place", async () => {
  const pages = [1, 2, 3].map(n => ({ changed: 0, hasMore: true, nextSequence: n * 100 }));
  assert.deepEqual(await run(pages, 0, { maxPages: 2 }), { changed: 0, calls: [0, 100], saved: 200 });
});

test("a refused saved position is dropped, a later failure keeps progress", async () => {
  assert.deepEqual(await run([new Error("gone")], 90), { changed: 0, calls: [90], saved: 0 });
  assert.deepEqual(await run([{ changed: 1, hasMore: true, nextSequence: 40 }, new Error("offline")]),
    { changed: 1, calls: [0, 40], saved: 40 });
});

test("repair stops when the panel closes", async () => {
  assert.deepEqual(await run([], 5, { stopped: () => true }), { changed: 0, calls: [], saved: 5 });
});
