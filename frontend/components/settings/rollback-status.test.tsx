import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { RouterRollback } from "@/lib/types";
import { rollbackRefusal, rollbackStatus } from "./rollback-status";

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const rollbackPath = "/test/" + "r".repeat(500) + ".bak";
  function render(rollback?: RouterRollback, error = "") {
    const view = rollbackStatus({ rollback, rollbackPath }, error, { locale, t });
    const [visible, details] = renderToStaticMarkup(view.content).split("<details>");
    assert.match(visible, /wrap-anywhere/);
    assert.ok(!visible.includes(rollbackPath));
    assert.ok(details.includes(rollbackPath));
    assert.match(details, zh ? />详情<\/summary>/ : />Details<\/summary>/);
    return { ...view, visible, details };
  }

  test(`only a ready backup enables rollback and identifies the target in ${locale}`, () => {
    const ready = render({ state: "ready", commit: "1a2b3c4d", version: "1.0", buildTime: "2026-12-28T18:20:00" });
    assert.equal(ready.enabled, true);
    assert.match(ready.visible, zh ? /可以回滚到 1a2b3c4（12月28日.*18:20 构建）/ : /You can roll back to 1a2b3c4 \(built Dec 28.*18:20\)/);
    assert.match(ready.confirmation, zh ? /回滚到 1a2b3c4/ : /Roll back to 1a2b3c4/);
    assert.match(render({ state: "ready", version: "1.0", buildTime: "unknown" }).confirmation, /1\.0/);
    assert.match(render({ state: "ready" }).confirmation, zh ? /上一个版本/ : /the previous version/);
    assert.match(t("version.confirmUpgrade"), zh ? /新版本如果改了数据库，升级后就不能回滚。/ : /changes the database.*won’t be able to roll back/);
  });

  test(`missing backup and omitted preview keep rollback disabled in ${locale}`, () => {
    const missing = render({ state: "missing" });
    assert.equal(missing.enabled, false);
    assert.match(missing.visible, zh ? /没有找到可回滚的备份。/ : /No rollback backup found\./);
    const pending = render();
    assert.equal(pending.enabled, false);
    assert.match(pending.visible, zh ? /正在检查…/ : /Checking…/);
  });

  test(`a refusal shows the same advice as the preview and hides diagnostics in ${locale}`, () => {
    const error = "check-db exited with exit status: 1: " + "x".repeat(500);
    for (const [code, state, advice] of [
      ["ROLLBACK_DATABASE_INCOMPATIBLE", "incompatible", zh
        ? /不能回滚.*上一个版本打不开现在的数据库.*Router 会起不来。请等修好的新版本，再点升级。/
        : /can’t roll back.*can’t open the current database.*fail to start.*Wait for a fix, then upgrade/],
      ["ROLLBACK_CHECK_FAILED", "check_failed", zh
        ? /没能确认上一个版本能不能用。刷新后再试。/
        : /couldn’t confirm whether the previous version will work. Refresh and try again/],
    ] as const) {
      const refusal = rollbackRefusal(code);
      assert.equal(refusal, state);
      for (const view of [render({ state }), render({ state: refusal }, error)]) {
        assert.equal(view.enabled, false);
        assert.match(view.visible, advice);
        assert.doesNotMatch(view.visible, /check-db/);
      }
      assert.ok(render({ state: refusal }, error).details.includes(error));
    }
    assert.equal(rollbackRefusal("SERVICE_OPERATION_IN_PROGRESS"), undefined);
  });
}
