import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages } from "@/lib/i18n-all";
import type { MetricsSnapshot } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { StoppedTasks } from "./stopped-tasks";

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const render = (stoppedTasks?: MetricsSnapshot["stoppedTasks"]) => renderToStaticMarkup(
    <StoppedTasks stoppedTasks={stoppedTasks} locale={locale} t={(key) => messages[locale][key]} />,
  );

  test(`Router hides stopped tasks for healthy and older snapshots in ${locale}`, () => {
    assert.equal(render(), "");
    assert.equal(render([]), "");
  });

  test(`Router shows the names and local stop times of failed tasks in ${locale}`, () => {
    const tasks = [
      { nameZh: "充值对账", nameEn: "Top-up reconciliation", stoppedAt: 1_798_309_380, autoRestart: false },
      { nameZh: "账目核对", nameEn: "Finance audit", stoppedAt: 1_798_309_390, autoRestart: false },
      { nameZh: "指标采集", nameEn: "Metrics collection", stoppedAt: 1_798_309_397, autoRestart: true },
    ];
    const html = render(tasks);
    assert.match(html, zh ? /后台任务已停止.*充值对账.*账目核对.*指标采集.*已自动重新启动/ :
      /Stopped background tasks.*Top-up reconciliation.*Finance audit.*Metrics collection.*Restarted automatically/);
    assert.doesNotMatch(html, zh ? /Top-up reconciliation|Finance audit/ : /充值对账|账目核对/);
    for (const task of tasks) assert.ok(html.includes(formatDateTime(task.stoppedAt * 1000, locale)));
    assert.doesNotMatch(render(tasks.slice(0, 1)), /自动|automatically/);
  });
}
