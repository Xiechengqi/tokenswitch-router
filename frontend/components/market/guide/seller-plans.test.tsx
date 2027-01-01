import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { startTerms } from "../daily/spare";
import type { GuidePlan } from "./compare";
import { SellerPlans, type SellerPlansProps } from "./seller-plans";
import type { NetworkSite } from "./use-market-guide";

const local: GuidePlan = {
  provider: "claude_oauth", plan: "max_5x", label: "Claude Max 5x", dailyUsd: 430,
  shareRateMilli: null, tokenRatePpm: 100_000,
};
const other: GuidePlan = {
  provider: "codex_oauth", plan: "pro_20x", label: "ChatGPT Pro 20x", dailyUsd: 640,
  shareRateMilli: 75, tokenRatePpm: null,
};
const site: NetworkSite = {
  name: "us", origin: "https://ustokenswitch.cc", client: null, token: null, share: null,
  plans: [{ ...local, dailyUsd: 900 }, other],
};
const render = (props: Partial<SellerPlansProps> = {}) => renderToStaticMarkup(
  <SellerPlans market="share" plans={[local]} bps={800} w={zh => zh} {...props} />,
);
const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("the shared new listing rate and the current fee give a rounded-down net", () => {
  assert.equal(startTerms({ shareId: "s" }, { minDailyUsd: 15 }, []).rateMilli, 50);
  const html = render();
  assert.match(html, /每天约能供 \$430（官方价）/);
  assert.match(html, /每月最多到手约 \$590/);
  assert.match(html, /按本站账号实测，按新挂售默认的 0.5 折全部卖完计算/);
  assert.doesNotMatch(html, /赚|收益|保证/);
  assert.match(render({ market: "token", w: (_, en) => en }), /Up to ~\$1,180\/month net/);
  assert.match(render({ market: "token", bps: 0 }), /每月最多到手约 \$1,290/);
});

test("unknown prices or fees show only capacity and empty estimates add no markup", () => {
  for (const props of [{ bps: undefined }, { market: "token" as const, plans: [other] }]) {
    const html = render(props);
    assert.match(html, /每天约能供/);
    assert.doesNotMatch(html, /到手|全部卖完|折/);
  }
  assert.equal(render({ plans: [] }), "");
  assert.equal(render({ plans: [], sites: [{ ...site, plans: [] }] }), "");
});

test("official sites fill missing tiers once and individual rows explain different prices", () => {
  const html = render({ sites: [site, site] });
  assert.match(html, /\$430/);
  assert.doesNotMatch(html, /\$900/);
  assert.equal(html.match(/ustokenswitch.cc 实测/g)?.length, 1);
  assert.match(html, /Claude Max 5x.*按新挂售默认的 0.5 折.*ChatGPT Pro 20x.*按 0.75 折/);
  assert.match(html, /每月最多到手约 \$1,320/);
  const remote = render({ sites: [site], plans: [], w: (_, en) => en });
  assert.match(remote, /Measured at ustokenswitch.cc/);
  assert.doesNotMatch(remote, /Measured on this site/);
});

test("initially shows four tiers with an expansion button", () => {
  const plans = Array.from({ length: 6 }, (_, i) => ({ ...local, plan: String(i), label: "Plan " + i }));
  const html = render({ plans });
  assert.match(html, /aria-expanded="false".*全部 6 种/);
  assert.match(html, /Plan 3/);
  assert.doesNotMatch(html, /Plan 4/);
});

test("estimates precede install and Share steps, and the home example keeps the idle link first", () => {
  const start = source("../seller-start.tsx");
  assert.match(start, /market !== "client" && \(steps\[current\] === "install" \|\| steps\[current\] === "share"\)/);
  assert.match(start, /useMarketNetwork\(Array.isArray\(plans\) && plans.length < 3\)/);
  assert.match(start, /showPlans && [\s\S]*<SellerPlans [\s\S]*<SellerSteps /);
  const home = source("./market-guide.tsx");
  assert.match(home, /idle\?\.text \?\? example \?\?/);
  assert.match(home, /showPlan && !failed \? guide\?\.plans\?\.\[0\]/);
  assert.match(source("../../dashboard/clients-page.tsx"), /!session\?\.authenticated \|\| [\s\S]*personalClients\(data.clients, session.user.email, \[\]\).count === 0/);
});
