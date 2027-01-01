import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type AppLocale, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { MetricEvent, MetricsUser, MetricsUsersResponse } from "@/lib/types";
import { MetricEventRow } from "./metric-event-row";
import { UsersPanel } from "./metrics-users";

const event: MetricEvent = {
  timestamp: 100, severity: "warning", kind: "host_cpu_pressure", message: "Legacy CPU message",
  copy: {
    titleZh: "主机 CPU 负载过高", titleEn: "Host CPU pressure",
    summaryZh: "已恢复正常。", summaryEn: "Back to normal.",
  },
  details: { transition: "resolved", incidentId: "incident-7" },
};

function render(locale: AppLocale, full: boolean, row = event) {
  return renderToStaticMarkup(
    <MetricEventRow event={row} full={full} locale={locale} t={(key) => messages[locale][key]} />,
  );
}

test("overview and event rows localize the transition and keep raw details collapsed", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    for (const full of [false, true]) {
      const html = render(locale, full);
      const visible = html.split("<details")[0];
      assert.match(visible, locale === "zh-CN" ? /主机 CPU 负载过高.*已恢复.*已恢复正常。/ : /Host CPU pressure.*Resolved.*Back to normal\./);
      assert.doesNotMatch(visible, /host_cpu_pressure|incident-7|Legacy CPU message/);
      if (full) {
        assert.match(html, /<details><summary[^>]*>(详情|Details)<\/summary>.*host_cpu_pressure.*incident-7.*<\/details>/s);
      } else {
        assert.doesNotMatch(html, /<details|<pre/);
      }
      assert.match(render(locale, full, { ...event, copy: undefined }), /Legacy CPU message/);
    }
  }
});

test("live rows use snapshot status and historical rows prefer their own transition", () => {
  const row = { ...event, copy: undefined, details: { status: "firing" } };
  assert.match(render("zh-CN", false, row), /触发中/);
  assert.match(render("en", true, { ...row, details: { status: "firing", transition: "escalated" } }), /Escalated/);
});

test("actions without a summary name the Share or model outside the details", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    for (const [entityKind, entityId, transition] of [
      ["share", "night-pro", "acknowledged"],
      ["model", "model-x", "silenced"],
    ] as const) {
      const row = {
        ...event,
        kind: entityKind === "share" ? "llm_target_failing" : "token_model_unavailable",
        copy: { ...event.copy!, summaryZh: "", summaryEn: "" },
        details: { entityKind, entityId, transition },
      };
      const label = entityKind === "share" ? "Share" : locale === "en" ? "Model" : "模型";
      assert.ok(render(locale, true, row).split("<details")[0].includes(`${label} ${entityId}`));
    }
  }
});

const day = 86_400;
const now = 1_800_000_000;
const person: MetricsUser = {
  email: "person@example.test", registeredAt: now - 20 * day, lastLoginAt: now - day, lastTriedAt: now - day,
  lastSuccessAt: null, successCount: 0, failedCount: 12, lastFailure: "busy", spent: true,
};
const empty = { total: 0, items: [] };
const users: MetricsUsersResponse = {
  period: "7d", sampledAt: now, logsSince: now - 30 * day, totalUsers: 50, activeUsers: 9, unknownCallers: 0,
  steps: { registered: 12, tried: 8, succeeded: 5, cameBack: 3, tooEarly: 2, tooOld: 1, spent: 2 },
  daily: Array.from({ length: 7 }, (_, i) => ({ date: `2027-01-0${i + 1}`, activeUsers: i, newUsers: i + 1 })),
  lists: { notTried: empty, notWorking: { total: 1, items: [person] }, gone: empty },
};

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const renderUsers = (data: MetricsUsersResponse, failed = false) => renderToStaticMarkup(
    <UsersPanel period={data.period} onPeriod={() => {}} t={t} locale={locale}
      reading={{ scope: data.period, at: data.sampledAt, data, failed }} />,
  );

  test(`user steps, accessible daily bars and the first nonempty group in ${locale}`, () => {
    const html = renderUsers(users);
    assert.match(html, /<ol[^>]*grid-cols-1[^>]*sm:grid-cols-4/);
    assert.equal(html.match(/role="img"/g)?.length, 7);
    assert.equal(html.match(/tabindex="0"/gi)?.length, 7);
    assert.match(html, /aria-label="2027-01-01[^"]*0[^"]*1"/);
    assert.match(html, /aria-pressed="true"[^>]*>(试了没成功|Tried without success) 1/);
    assert.ok(html.includes(person.email) && html.includes("select-text") && html.includes("focus-visible:ring-inset"));
    assert.ok(html.includes(t("account.providerUsage.reason.busy")));
    assert.doesNotMatch(html.replace(/<[^>]+>/g, ""), /%|mailto:|undefined|\{\w+\}/);
    const stale = renderUsers(users, true);
    assert.ok(stale.includes(person.email) && stale.includes(t("metrics.refreshUnavailableAt").split("{")[0]));
  });

  test(`recent retries show the reason before the previous success in ${locale}`, () => {
    const last = locale === "zh-CN" ? "上次调通 12 天前" : "Last success 12 days ago";
    const again = { ...person, lastSuccessAt: now - 12 * day, successCount: 340 };
    for (const reason of ["busy", "noRecord", "cancelled", "interrupted", "pending"] as const) {
      const row = { ...again, lastFailure: reason, failedCount: reason === "busy" ? 2 : 0 };
      const html = renderUsers({ ...users, lists: { ...users.lists, notWorking: { total: 1, items: [row] } } });
      const text = html.replace(/<[^>]+>/g, "");
      const detail = reason === "busy"
        ? t("metrics.users.failures", { n: 2, reason: t("account.providerUsage.reason.busy") })
        : t(`metrics.users.${reason}`);
      assert.ok(text.includes(detail) && text.indexOf(last) > text.indexOf(detail));
      assert.ok(!text.includes("340"));
    }
    assert.ok(!renderUsers(users).includes(last));
  });

  test(`site-wide lists separate missing evidence, past successes and hidden rows in ${locale}`, () => {
    const items = Array.from({ length: 100 }, (_, i) => ({
      ...person, email: `user${i}@example.test`, failedCount: 0, lastFailure: "noRecord" as const,
    }));
    const html = renderUsers({ ...users, lists: { ...users.lists, notWorking: { total: 104, items } } });
    assert.equal(html.match(/user\d+@example\.test/g)?.length, 10);
    assert.ok(html.includes(t("account.usage.more")));
    assert.ok(html.includes(t("metrics.users.noRecord")) && html.includes(t("metrics.users.omitted", { n: 4 })));
    const gone = { ...person, lastSuccessAt: now - 12 * day, successCount: 340 };
    const old = renderUsers({ ...users, lists: { notTried: empty, notWorking: empty, gone: { total: 1, items: [gone] } } });
    assert.match(old, /12.*340/);
    assert.ok(!old.includes(t("account.providerUsage.reason.busy")));
    const noUsers = { ...users, activeUsers: 0, daily: users.daily.map(({ date }) => ({ date, activeUsers: 0, newUsers: 0 })),
      lists: { notTried: empty, notWorking: empty, gone: empty },
      steps: { registered: 0, tried: 0, succeeded: 0, cameBack: 0, tooEarly: 0, tooOld: 0, spent: 0 } };
    const blank = renderUsers(noUsers);
    assert.match(blank, /class="mr-auto">0</);
    assert.doesNotMatch(blank, /NaN|Infinity/);
    assert.ok(blank.includes("border-dashed") && blank.includes(t("metrics.users.noNew", { days: 7 })));
    const excluded = renderUsers({ ...noUsers, steps: { ...noUsers.steps, tooOld: 2 } });
    assert.ok(!excluded.includes(t("metrics.users.noNew", { days: 7 })));
    assert.ok(excluded.includes(t("metrics.users.tooOld", { n: 2 })));
  });
}

test("user copy distinguishes an unused account, a key without a receipt and unfinished requests", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const labels = messages[locale];
    const zh = locale === "zh-CN";
    assert.equal(labels["metrics.tab.users"], zh ? "用户" : "Users");
    assert.equal(labels["metrics.users.steps"], zh ? "新来的人走到哪一步" : "How far new users got");
    assert.equal(labels["metrics.users.people"], zh ? "可以问问的人" : "People to check in with");
    assert.match(labels["metrics.users.notTriedHint"], /24/);
    assert.match(labels["metrics.users.notWorkingHint"], /30/);
    assert.match(labels["metrics.users.goneHint"], /7/);
    assert.equal(labels["metrics.users.notWorkingHint"], zh
      ? "近 30 天试过，还没调通过；或者以前能用，最近 7 天试了都没成功。"
      : "Tried in the last 30 days and never succeeded, or succeeded before but tried without success in the last 7 days.");
    assert.equal(labels["metrics.users.goneHint"], zh
      ? "上次调通和上次尝试都超过 7 天。次数按保留的记录算。"
      : "Last success and last attempt were both over 7 days ago. Counts cover saved records.");
    assert.match(labels["metrics.users.noRecord"], zh ? /用过 Key，没有请求记录/ : /used a key.*no request record/i);
    assert.notEqual(labels["metrics.users.cancelled"], labels["metrics.users.pending"]);
    assert.equal(labels["metrics.users.interrupted"], zh ? "请求中断了" : "Request interrupted");
    assert.equal(labels["metrics.users.pending"], zh ? "请求还没结束" : "Request still in progress");
    for (const [key, text] of Object.entries(labels).filter(([key]) => key.startsWith("metrics.users."))) {
      const slots = (value: string) => value.match(/\{\w+\}/g)?.sort();
      assert.deepEqual(slots(text), slots(messages.en[key as MessageKey]));
      if (zh) assert.doesNotMatch(text, /\p{Script=Han}\s+\p{Script=Han}/u);
    }
  }
});
