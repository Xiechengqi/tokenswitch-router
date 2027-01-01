import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";

import { ShareUsageTrend } from "./drawer-panels";
import { ProviderCallerRow } from "./provider-usage-installations";
import { ShareUsageEquivalent, ShareUsageTable, usageRowHitRate, visibleShareEmailUsage } from "./share-email-usage-table";
import { scrolledAwayFromLatest } from "./use-start-at-latest";
import { buildClientInstallCommand } from "@/lib/client-install";
import { interpolate, messages } from "@/lib/i18n-all";
import { shareDisplayName } from "@/lib/share-display-name";
import type { ShareUsageByEmailResponse, UsageCallerRow } from "@/lib/types";

const t = (key: keyof typeof messages.en, values?: Record<string, string | number>) =>
  interpolate(messages.en[key], values);

test("provider Share titles prefer the address, then the name, then the ID", () => {
  const shareName = "seller@example.com";
  assert.equal(shareDisplayName({ subdomain: "small--node", shareName }, "share-a"), "small--node");
  assert.equal(shareDisplayName({ shareName }, "share-a"), shareName);
  assert.equal(shareDisplayName({ shareName: "" }, "share-a"), "share-a");
});

test("provider callers hide the market address and identify the owner in both languages", () => {
  for (const [locale, market, owner] of [
    ["zh-CN", "Token 市场", "seller@example.com（自己）"],
    ["en", "Token Market", "seller@example.com (you)"],
  ] as const) {
    const render = (email: string, kind?: UsageCallerRow["kind"]) => {
      const row = { email, kind, inputTokens: 1, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0, totalTokens: 1 };
      return renderToStaticMarkup(
        <ProviderCallerRow row={row} t={(key, values) => interpolate(messages[locale][key], values)} />,
      );
    };
    const marketRow = render("relay@internal.example", "tokenMarket");
    assert.ok(marketRow.includes(market));
    assert.doesNotMatch(marketRow, /relay@internal\.example/);
    assert.ok(render("seller@example.com", "owner").includes(owner));
    assert.ok(render("token@buyer.example").includes("token@buyer.example"));
  }
});

test("email usage total keeps tokens first and official-price equivalent below", () => {
  const usage: ShareUsageByEmailResponse = {
    shareId: "share-1",
    period: "24h",
    days: 1,
    totalTokens: 150,
    equivalentUsdMicros: "250000",
    pricedCoveragePercent: 80,
    rows: [
      {
        email: "owner@example.com", role: "owner",
        inputTokens: 90, outputTokens: 10, cacheReadTokens: 0,
        cacheCreationTokens: 0, totalTokens: 100, percent: 66.67,
        equivalentUsdMicros: "250000", pricedCoveragePercent: 80,
        daily: [],
      },
      {
        email: "other@example.com", role: "gateway",
        inputTokens: 50, outputTokens: 0, cacheReadTokens: 0,
        cacheCreationTokens: 0, totalTokens: 50, percent: 33.33,
        equivalentUsdMicros: null, pricedCoveragePercent: 0,
        daily: [],
      },
    ],
  };
  const html = renderToStaticMarkup(<ShareUsageTable usage={usage} t={t} locale="en" />);
  assert.match(html, /100<\/div><span[^>]*>≈ \$0\.25<span[^>]*> · 80%<\/span>/);
  assert.match(html, /50<\/div><span[^>]*>—<\/span>/);
  assert.match(html, /amount excludes unpriced usage/);
  assert.doesNotMatch(html, /\$0\.00/);
});

test("summary labels the equivalent and keeps partial coverage visible", () => {
  const html = renderToStaticMarkup(
    <ShareUsageEquivalent amount="$1.25" coverage={75} t={t} summary />,
  );
  assert.match(html, /Equivalent USD ≈ \$1\.25/);
  assert.match(html, /· 75%/);
  assert.match(renderToStaticMarkup(<ShareUsageEquivalent amount={null} coverage={0} t={t} summary />), /Equivalent USD —/);
});

test("switching Share or period never shows a stale equivalent", () => {
  const usage = {
    shareId: "share-1", period: "24h", totalTokens: 100,
    equivalentUsdMicros: "250000", pricedCoveragePercent: 100,
    days: 1, rows: [],
  } satisfies ShareUsageByEmailResponse;
  assert.equal(visibleShareEmailUsage(usage, "share-1", "24h", false, ""), usage);
  assert.equal(visibleShareEmailUsage(usage, "share-1", "1w", false, ""), null);
  assert.equal(visibleShareEmailUsage(usage, "share-2", "24h", false, ""), null);
  assert.equal(visibleShareEmailUsage(usage, "share-1", "24h", true, ""), null);
  assert.equal(visibleShareEmailUsage(usage, "share-1", "24h", false, "failed"), null);
});

test("the Hit column is the cache hit rate and two masked emails can share a value", () => {
  assert.equal(usageRowHitRate({ inputTokens: 25, cacheReadTokens: 75 }), 0.75);
  assert.equal(usageRowHitRate({ inputTokens: 0, cacheReadTokens: 0 }), null);
  const row = {
    email: "a***e@example.com", role: "shareto",
    inputTokens: 25, outputTokens: 0, cacheReadTokens: 75,
    cacheCreationTokens: 0, totalTokens: 100, percent: 50,
    equivalentUsdMicros: null, pricedCoveragePercent: 0, daily: [],
  };
  const usage: ShareUsageByEmailResponse = {
    shareId: "share-1", period: "24h", days: 1, totalTokens: 200,
    equivalentUsdMicros: null, pricedCoveragePercent: 0,
    rows: [row, { ...row, inputTokens: 0, cacheReadTokens: 0 }],
  };
  const html = renderToStaticMarkup(<ShareUsageTable usage={usage} t={t} locale="en" />);
  assert.match(html, />Hit<\/th>/);
  assert.match(html, />75%<\/td>/);
  assert.match(html, />-<\/td>/);
});

const usageByEmail: ShareUsageByEmailResponse = {
  shareId: "share-1", period: "24h", days: 1, totalTokens: 12_600_000,
  equivalentUsdMicros: "1230000", pricedCoveragePercent: 53.7,
  rows: [
    {
      email: "owner@example.com", role: "owner", inputTokens: 2_000_000, outputTokens: 300_000,
      cacheReadTokens: 6_000_000, cacheCreationTokens: 100_000, totalTokens: 8_400_000, percent: 66.67,
      equivalentUsdMicros: "1230000", pricedCoveragePercent: 80.56, daily: [],
    },
    {
      email: "other@example.com", role: "gateway", inputTokens: 0, outputTokens: 4_200_000,
      cacheReadTokens: 0, cacheCreationTokens: 0, totalTokens: 4_200_000, percent: 33.33,
      equivalentUsdMicros: null, pricedCoveragePercent: 0, daily: [],
    },
  ],
};

test("each mobile definition names the same value shown in its table row", () => {
  const text = (html: string) => html.replace(/<[^>]+>/g, "");
  for (const locale of ["en", "zh-CN"] as const) {
    const translate: typeof t = (key, values) => interpolate(messages[locale][key], values);
    const html = renderToStaticMarkup(<ShareUsageTable usage={usageByEmail} t={translate} locale={locale} />);
    const items = html.match(/<li\b.*?<\/li>/gs) ?? [];
    const rows = html.match(/<tr\b[^>]*><td\b.*?<\/tr>/gs) ?? [];
    assert.equal(items.length, 2);
    assert.equal(rows.length, items.length);
    const labels = [
      translate("dashboard.usageEmail.email"), translate("dashboard.usageEmail.role"),
      translate("dashboard.usageEmail.total"), translate("dashboard.usageEmail.percent"),
      translate("dashboard.usageEmail.equivalentUsd"), translate("dashboard.usageEmail.input"),
      translate("dashboard.usageEmail.output"), translate("dashboard.userLimit.byModel.cacheRead"),
      translate("dashboard.userLimit.byModel.cacheWrite"), translate("dashboard.usageEmail.hitHint"),
    ];
    items.forEach((item, i) => {
      const pairs = [...item.matchAll(/<dt\b[^>]*>(.*?)<\/dt><dd\b[^>]*>(.*?)<\/dd>/gs)];
      assert.equal(pairs.length, labels.length);
      assert.equal(item.match(/<dd\b/g)?.length, pairs.length);
      pairs.forEach(([, name], j) => assert.ok(text(name).includes(labels[j]), labels[j]));
      const [email, role, total, percent, usd, ...metrics] = pairs.map(([, , value]) => text(value));
      const cells = [...rows[i].matchAll(/<td\b[^>]*>(.*?)<\/td>/gs)].map(([, value]) => text(value));
      assert.deepEqual(cells, [email, role, ...metrics, total + usd, percent]);
      assert.equal(percent, i ? "33%" : "67%");
      assert.equal(usd, i ? "—" : "≈ $1.23 · 80.5%");
      assert.equal(metrics[4], i ? "-" : "75%");
      if (!i) assert.deepEqual([total, ...metrics.slice(0, 4)], locale === "en"
        ? ["8.4M", "2M", "300K", "6M", "100K"]
        : ["840万", "200万", "30万", "600万", "10万"]);
    });
  }
});

test("the expand button sits outside the scrolling trend plot", () => {
  const html = renderToStaticMarkup(<ShareUsageTrend usage={usageByEmail} t={t} />);
  assert.match(html, /<button\b[^>]*aria-label="Expand trend"/);
  assert.doesNotMatch(html.slice(0, html.indexOf("</button>")), /overflow-x-auto/);
  assert.match(html, /<\/button><div\b[^>]*overflow-x-auto[^>]*><svg\b/);
});

test("only moving away from the right edge stops following the latest data", () => {
  const moved = (scrollLeft: number, clientWidth = 324, scrollWidth = 668) =>
    scrolledAwayFromLatest(344, { scrollLeft, clientWidth, scrollWidth });
  assert.equal(scrolledAwayFromLatest(null, { scrollLeft: 120, clientWidth: 324, scrollWidth: 668 }), false);
  assert.equal(moved(344), false);
  assert.equal(moved(343.5), false);
  assert.equal(moved(0, 0), false);
  assert.equal(moved(0, 700), false);
  assert.equal(moved(344, 290), false);
  assert.equal(moved(300, 368), false);
  assert.equal(moved(344, 324, 720), false);
  assert.equal(moved(276, 324, 600), false);
  assert.equal(moved(215), true);
  assert.equal(moved(0), true);
});

test("the install command carries only the Router origin and the shell-quoted owner", () => {
  const origin = "https://router.example/";
  const command = buildClientInstallCommand({ origin, ownerEmail: " owner+vps@example.com " });
  assert.equal(command, "curl -fsSL 'https://router.example/install-client.sh' | bash -s -- 'https://router.example' 'owner+vps@example.com'");
  const special = buildClientInstallCommand({ origin, ownerEmail: "a'b@example.com" });
  assert.ok(special.endsWith(`'a'"'"'b@example.com'`));
  assert.doesNotMatch(t("dashboard.installClientHint"), /last value|web login password/i);
});
