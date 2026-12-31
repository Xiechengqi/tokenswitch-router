import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import "@/lib/i18n-all";
import { UsageTrend } from "../usage-comparison";

test("the purchase note can wrap both the high-input label and its cost explanation", () => {
  const value = { model: "example", hidden: null, inputHigh: true, outputHigh: false, ratio: 1.5, burn: 1.02 };
  const render = (wrap: boolean) => renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(UsageTrend, { value, showModel: true, wrap }),
  }));
  const note = render(true);
  assert.match(note, /High reported input/);
  assert.match(note, /adds less than 5% to the cost\./);
  assert.match(note, /whitespace-normal/);
  assert.doesNotMatch(note, /truncate|line-clamp/);
  assert.match(render(false), /truncate/);
});
