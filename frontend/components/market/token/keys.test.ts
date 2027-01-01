import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AccountLimits } from "./keys";

test("the keys page uses the account limits returned by the server in both languages", () => {
  const limits = { perMinute: 960, parallel: 80 };
  const zh = renderToStaticMarkup(createElement(AccountLimits, { limits, w: (text) => text }));
  const en = renderToStaticMarkup(createElement(AccountLimits, { limits, w: (_, text) => text }));
  assert.ok(zh.includes("每个账号每分钟最多 960 个请求、同时 80 个，超出的会先排队。"));
  assert.ok(en.includes("Each account can send up to 960 requests a minute, 80 at a time. Extra requests wait in line."));
});

test("old keys responses leave the account limits line out", () => {
  assert.equal(renderToStaticMarkup(createElement(AccountLimits, { w: (text) => text })), "");
});
