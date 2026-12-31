import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, type MessageKey, type MessageValues } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import { ShareAccessModeField } from "./share-edit/share-access-quota";
import { ShareFreeUsers } from "./share-free-users";

test("only the new daily listing loads the chosen Share above the submit action", () => {
  const seller = readFileSync(new URL("../market/daily/selling.tsx", import.meta.url), "utf8");
  const create = seller.slice(seller.indexOf("function Create("), seller.indexOf("function Rents("));
  assert.match(create, /<ShareFreeUsers shareId=\{share.shareId\} action="list" \/>\s*<div[^>]*>\s*<Button variant="primary"/);
  assert.equal(seller.match(/<ShareFreeUsers/g)?.length, 1);
});

for (const locale of ["zh-CN", "en"] as const) {
  for (const action of ["list", "close"] as const) {
    test(`free user count for ${action} in ${locale} ignores stale, zero and failed reads`, async ctx => {
      const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
      const requests: { url: string; signal: AbortSignal; reply: (value: Response) => void }[] = [];
      ctx.mock.method(globalThis, "fetch", (url: string, init: RequestInit) =>
        new Promise<Response>(reply => requests.push({ url, signal: init.signal!, reply })));
      ctx.mock.method(React, "useContext", () => ({ t, locale }));
      let state: unknown;
      ctx.mock.method(React, "useState", () => [state, (value: unknown) => { state = value; }]);
      let key: string | undefined;
      let cleanup: (() => void) | undefined;
      ctx.mock.method(React, "useEffect", (effect: () => () => void, [share]: string[]) => {
        if (key === share) return;
        cleanup?.();
        key = share;
        cleanup = effect();
      });
      const edit = (id?: string, freeAccess = false, disabled = false) => renderToStaticMarkup(
        <ShareAccessModeField t={t} publicShareId={id} freeAccess={freeAccess} disabled={disabled} onChange={() => {}} />,
      );
      const render = (id: string) => action === "list"
        ? renderToStaticMarkup(<ShareFreeUsers action="list" shareId={id} />) : edit(id);
      const flush = () => new Promise<void>(resolve => setImmediate(resolve));
      if (action === "close") {
        edit();
        edit("public", true);
        edit("saved", false, true);
        assert.equal(requests.length, 0);
      }
      render("changed");
      render("a/b");
      assert.ok(requests[0].signal.aborted);
      assert.equal(requests[1].url, "/v1/shares/a%2Fb/free-users");
      requests[1].reply(Response.json({ count: 1 }));
      requests[0].reply(Response.json({ count: 999 }));
      await flush();
      const single = render("a/b");
      assert.ok(single.includes(locale === "en" ? "1 person used this Share" : "最近 30 天有 1 个人免费用过"));
      assert.doesNotMatch(single, /999|1 people/);
      assert.doesNotMatch(render("many"), /role="status"/);
      requests[2].reply(Response.json({ count: 22 }));
      await flush();
      const many = render("many");
      const expected = action === "list"
        ? locale === "en" ? "22 people used this Share for free in the last 30 days. We’ll notify them when you list it."
          : "最近 30 天有 22 个人免费用过这份 Share，上架后会通知他们。"
        : locale === "en" ? "22 people used this Share for free in the last 30 days. We’ll notify them when you turn off free access."
          : "最近 30 天有 22 个人免费用过，关掉后会通知他们。";
      assert.ok(many.includes(expected));
      if (action === "close") assert.doesNotMatch(edit("many", true), /role="status"/);
      for (const response of [Response.json({ count: 0 }), Response.json({ count: "22" }), new Response(null, { status: 503 })]) {
        const id = String(requests.length);
        render(id);
        requests.at(-1)!.reply(response);
        await flush();
        assert.doesNotMatch(render(id), /role="status"|503|22 people|22 个人/);
      }
      cleanup?.();
    });
  }
}
