import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages } from "@/lib/i18n-all";
import { LatestBinaryError } from "./latest-binary-error";

for (const locale of ["zh-CN", "en"] as const) {
  test(`latest binary failures keep the original error in collapsed details in ${locale}`, () => {
    for (const error of ["HTTP 404 Not Found", "connection failed at https://example.test/" + "x".repeat(500)]) {
      const html = renderToStaticMarkup(<LatestBinaryError error={error} t={key => messages[locale][key]} />);
      const [visible, details] = html.split("<details>");
      assert.match(visible, /wrap-anywhere/);
      assert.ok(visible.includes(locale === "zh-CN"
        ? "暂时查不到最新版本，可能是连不上 GitHub。"
        : "Can&#x27;t check the latest version right now. GitHub may be unreachable."));
      assert.ok(!visible.includes(error));
      assert.match(details, locale === "zh-CN" ? /<summary[^>]*>详情<\/summary>/ : /<summary[^>]*>Details<\/summary>/);
      assert.ok(details.includes(error));
    }
  });
}
