import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages } from "@/lib/i18n-all";
import { MarketNotificationPreferenceRows } from "./market-notification-preferences";

test("in-app-only preferences have a label and no switch in either language", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const row = (eventKind: string, inAppOnly: boolean, mandatory = false) => renderToStaticMarkup(
      <MarketNotificationPreferenceRows
        items={[{ eventKind, enabled: true, inAppOnly, mandatory }]}
        t={(key) => messages[locale][key]}
        savingKind={null}
        toggle={() => assert.fail("Unexpected preference change")}
      />,
    );
    for (const event of ["share_daily_started", "share_daily_sold"]) {
      const html = row(event, true);
      assert.ok(html.includes(locale === "en" ? "In the bell only" : "只在站内"));
      assert.doesNotMatch(html, /<input|role="switch"|<label/);
    }
    assert.match(row("share_daily_failed", false), /role="switch"/);
    assert.match(row("share_daily_private_use", false, true), /disabled/);
  }
});
