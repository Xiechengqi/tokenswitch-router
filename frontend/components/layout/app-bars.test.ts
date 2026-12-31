import "@/lib/heroui-test-stub";
import "@/lib/i18n-all";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AuthProvider } from "@/components/auth/auth-provider";
import { ClientChatProvider, ClientChatTrigger } from "@/components/chat/client-chat";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { stickyHeight, topbarPosition } from "./app-bars";

test("chat has no inline fallback and uses one header trigger at every width", () => {
  const render = (children: ReactNode) => renderToStaticMarkup(
    createElement(LocaleProvider, { children: createElement(AuthProvider, { children }) }),
  );
  const trigger = createElement(ClientChatTrigger);
  assert.equal(render(trigger), "");
  assert.equal(render(createElement(ClientChatProvider, { children: null })), "");
  const html = render(createElement(ClientChatProvider, { children: trigger }));
  assert.equal(html.match(/<button\b/g)?.length, 1);
  assert.match(html, /aria-label="Open chats"/);
  assert.match(html, /class="[^"]*size-11/);
  assert.doesNotMatch(html, /class="[^"]*\b(fixed|hidden|lg:)/);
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
