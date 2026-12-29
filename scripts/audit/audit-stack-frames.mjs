#!/usr/bin/env node
// GNU objdump, x86-64 AT&T syntax. Stream the disassembly: the release binary
// includes the whole dependency tree and handler names can be very long.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const limit = 160 * 1024;

export async function parseStackFrames(lines) {
  const frames = [];
  let frame;
  let probe = 0;
  for await (const line of lines) {
    const label = /^[\da-f]+ <(.+)>:$/i.exec(line);
    if (label) {
      frame = { name: label[1], bytes: 0 };
      frames.push(frame);
      probe = 0;
      continue;
    }
    if (!frame) {
      if (line === "no symbols") throw new Error("use the executable before stripping symbols");
      if (/file format (?!elf64-x86-64)/.test(line)) throw new Error("expected an x86-64 ELF executable");
      continue;
    }

    const op = line.replace(/^\s*[\da-f]+:\s*(?:[\da-f]{2}\s+)*/i, "").trim();
    if (/^pushq?\s/.test(op)) {
      frame.bytes += 8;
      continue;
    }
    const sub = /^subq?\s+\$(0x[\da-f]+|\d+),\s*%(rsp|r11)\b/i.exec(op);
    if (sub) {
      const bytes = Number(sub[1]);
      // LLVM computes the bottom in r11, then touches each 4 KiB page.
      // Count the loop once and still add the final partial page.
      if (sub[2] === "r11") {
        probe = bytes;
      } else {
        frame.bytes += probe && bytes === 4096 ? probe : bytes;
        probe = 0;
      }
      continue;
    }
    if (/^(?:endbr64|nop\w*|movq?\s+%rsp,\s*%(?:rbp|r11)|andq?\s+\$[^,]+,\s*%rsp)\b/.test(op)) continue;
    if (/^(?:(?:mov|or)q?\s+\$(?:0x)?0,\s*\(%rsp\)|cmpq?\s+%r11,\s*%rsp|jn[ez]\s)/.test(op)) continue;
    frame = undefined; // Ignore pushes and temporary allocations in the body.
  }
  return frames;
}

export function report(frames, log = console.log) {
  if (!frames.length) throw new Error("no named functions found");
  frames.sort((a, b) => b.bytes - a.bytes);
  const over = frames.filter(f => f.bytes > limit);
  for (const { name, bytes } of over.length ? over : frames.slice(0, 10)) {
    log(`${bytes} bytes (${(bytes / 1024).toFixed(1)} KiB)  ${name}`);
  }
  if (over.length) {
    throw new Error(`${over.length} stack frame(s) exceed 160 KiB. Move large locals to the heap or return Box::pin(child(...)) from a regular BoxFuture function.`);
  }
}

async function audit(binary) {
  if (!binary) throw new Error("usage: node scripts/audit/audit-stack-frames.mjs EXECUTABLE");
  const child = spawn("objdump", ["-d", "-t", "-C", "--no-show-raw-insn", "--", binary], {
    env: { ...process.env, LC_ALL: "C" }, stdio: ["ignore", "pipe", "inherit"],
  });
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  try {
    const [[code], frames] = await Promise.all([once(child, "close"), parseStackFrames(lines)]);
    if (code !== 0) throw new Error(`objdump failed for ${binary}`);
    report(frames);
  } finally {
    if (child.exitCode === null) child.kill();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  audit(process.argv[2]).catch(error => {
    console.error(`audit-stack-frames: ${error.message}`);
    process.exitCode = 1;
  });
}
