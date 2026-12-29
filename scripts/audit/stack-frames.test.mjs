import assert from "node:assert/strict";
import test from "node:test";
import { parseStackFrames, report } from "./audit-stack-frames.mjs";

const parse = text => parseStackFrames(text.trim().split("\n"));

test("counts pushes and fixed allocations only in the prologue", async () => {
  assert.deepEqual(await parse(`
00000000 <small>:
   0: 55                  push   %rbp
   1: 48 89 e5            mov    %rsp,%rbp
   4: 41 56               push   %r14
   6: 48 83 ec 28         sub    $0x28,%rsp
   a: call   0 <other>
   f: push   %rax`), [{ name: "small", bytes: 56 }]);
});

test("counts the whole probe loop once, plus saved registers and tail", async () => {
  assert.deepEqual(await parse(`
1000 <big>:
  1000: push   %rbx
  1001: mov    %rsp,%r11
  1004: sub    $0x30000,%r11
  100b: sub    $0x1000,%rsp
  1012: movq   $0x0,(%rsp)
  101a: cmp    %r11,%rsp
  101d: jne    100b <big+0xb>
  101f: sub    $0x48,%rsp`), [{ name: "big", bytes: 0x30050 }]);
});

test("a leaf has no frame and unrolled probes add up", async () => {
  assert.deepEqual(await parse(`
1000 <leaf>:
  1000: ret
2000 <unrolled>:
  2000: subq $4096, %rsp
  2007: movq $0, (%rsp)
  200f: subq $32, %rsp`), [{ name: "leaf", bytes: 0 }, { name: "unrolled", bytes: 4128 }]);
});

test("generic and third-party names are preserved and subject to the same limit", async () => {
  const name = "<axum::handler::Handler<Vec<T>> as Trait<U>>::call";
  const frames = await parse(`
1234 <${name}>:
  1234: sub $0x28001,%rsp
abcd <zstd>:
  abcd: sub $0x28000,%rsp`);
  const logs = [];
  assert.throws(() => report(frames, s => logs.push(s)), /1 stack frame.*160 KiB/);
  assert.deepEqual(logs, [`163841 bytes (160.0 KiB)  ${name}`]);
  assert.doesNotThrow(() => report([frames[1]], () => {}));
});

test("an empty or stripped file cannot pass silently", async () => {
  await assert.rejects(parse("SYMBOL TABLE:\nno symbols"), /before stripping/);
  assert.throws(() => report([]), /no named functions/);
});
