"use client";

import { useState } from "react";
import { Button } from "@heroui/react";
import { PERIOD } from "../daily/model";
import { DEFAULT_SHARE_RATE_MILLI } from "../daily/spare";
import type { Words } from "../token/common";
import { sellerPrice } from "../token/pricing";
import type { GuidePlan } from "./compare";
import type { NetworkSite } from "./use-market-guide";

export type SellerPlansProps = {
  market: "share" | "token";
  plans: GuidePlan[];
  sites?: NetworkSite[];
  bps?: number;
  w: Words;
};

const usd = (value: number | bigint) => "$" + value.toLocaleString("en-US");

function estimates({ market, plans, sites, bps, w }: SellerPlansProps) {
  const seen = new Set<string>();
  const peers = Array.isArray(sites) ? sites.flatMap(site =>
    (site.plans ?? []).map(plan => ({ ...plan, host: site.origin.replace(/^https:\/\//, "") }))
  ).sort((a, b) => b.dailyUsd - a.dailyUsd) : [];
  // Local readings win, then the highest reading for each missing tier.
  const all: (GuidePlan & { host?: string })[] = [...plans, ...peers];
  return all.flatMap(({ provider, plan, label, host, dailyUsd, shareRateMilli, tokenRatePpm }) => {
    const key = provider + "/" + plan;
    if (seen.has(key) || !Number.isSafeInteger(dailyUsd) || dailyUsd <= 0) return [];
    seen.add(key);
    const row = { key, label, host, daily: usd(dailyUsd) };
    const ppm = market === "share" ? (shareRateMilli ?? DEFAULT_SHARE_RATE_MILLI) * 1000 : tokenRatePpm;
    if (ppm == null || !Number.isSafeInteger(ppm) || ppm <= 0 ||
        bps == null || !Number.isInteger(bps) || bps < 0 || bps > 10000)
      return [{ ...row, monthly: "", basis: "" }];
    // Keep ppm and basis points exact until rounding down to a multiple of $10.
    const net = BigInt(dailyUsd) * BigInt(ppm) * BigInt(PERIOD) * BigInt(10000 - bps);
    const monthly = usd(net / (1_000_000n * 10_000n * 10n) * 10n);
    const price = sellerPrice(ppm, 0, w);
    const basis = market === "share" && shareRateMilli == null
      ? w(`按新挂售默认的 ${price}`, `at the new listing default of ${price}`)
      : w(`按 ${price}`, `at ${price}`);
    return [{ ...row, monthly, basis }];
  });
}

export function SellerPlans(props: SellerPlansProps) {
  const { w } = props;
  const [expanded, expand] = useState(false);
  const rows = estimates(props);
  if (!rows.length) return null;
  const visible = expanded ? rows : rows.slice(0, 4);
  const common = visible.every(row => row.basis === visible[0].basis) ? visible[0].basis : "";
  const source = visible.every(row => row.host) ? w("按标注站点的账号实测", "Measured on the sites shown")
    : visible.some(row => row.host) ? w("按本站和标注站点的账号实测", "Measured here and on the sites shown")
    : w("按本站账号实测", "Measured on this site");
  const sold = common ? w(`，${common}全部卖完计算`, `. Monthly figures assume all quota sells ${common}`)
    : visible.some(row => row.monthly) ? w("，按各行折扣全部卖完计算", ". Monthly figures assume all quota sells at the prices shown") : "";
  const title = w("你的账号能卖多少", "How much could your account sell?");

  return (
    <section aria-label={title} className="animate-fade-in-up grid min-w-0 gap-2 rounded-xl border border-input bg-white px-3 py-4 shadow-sm sm:px-4">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{title}</h3>
        {rows.length > 4 && (
          <Button size="sm" variant="outline" className="h-9 bg-white" aria-expanded={expanded} onPress={() => expand(!expanded)}>
            {expanded ? w("收起", "Show less") : w(`全部 ${rows.length} 种`, `All ${rows.length} plans`)}
          </Button>
        )}
      </div>
      <ul className="min-w-0 divide-y divide-slate-200 text-xs leading-5 tabular-nums text-slate-700 sm:text-sm">
        {visible.map(row => (
          <li key={row.key} className="grid min-w-0 items-baseline gap-x-3 gap-y-0.5 py-2 wrap-anywhere md:grid-cols-3">
            <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
              <span className="font-semibold text-slate-900">{row.label}</span>
              {row.host && <span className="text-xs text-slate-600">{w(`${row.host} 实测`, `Measured at ${row.host}`)}</span>}
              {!common && row.basis && <span className="text-xs text-slate-600">{row.basis}</span>}
            </div>
            <div className="flex min-w-0 flex-wrap justify-between gap-x-2 md:contents">
              <span>{w(`每天约能供 ${row.daily}（官方价）`, `~${row.daily}/day at list price`)}</span>
              {row.monthly && <span className="font-medium text-slate-900">{w(`每月最多到手约 ${row.monthly}`, `Up to ~${row.monthly}/month net`)}</span>}
            </div>
          </li>
        ))}
      </ul>
      <p className="text-xs leading-5 text-slate-600">
        {source}{sold}{w("。自己要用的先扣掉，卖多少取决于买家。", ". Set aside what you need first. Actual sales depend on buyers.")}
      </p>
    </section>
  );
}
