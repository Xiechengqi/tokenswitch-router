"use client";
import { UsageLine } from "../usage-comparison";

import * as React from "react";
import { KeyRound } from "lucide-react";
import { searchText } from "./search";
import { billOf, microsOf, microsText } from "./bill";
import { listPriceText } from "./pricing";
import { heading, money, muted, Provider, useWords, type Order } from "./common";
import { estimated, keyText, names } from "./order-text";

/** Usage, price and amount per item, down to what was paid or earned. */
export function BillTable({
  o,
  seller,
  admin,
  children,
}: {
  o: Order;
  seller: boolean;
  admin: boolean;
  children?: React.ReactNode;
}) {
  const w = useWords();
  const labels = names(w);
  const bill = billOf(o);
  const reported = o.evidence?.shadow ? o.usage : (o.evidence?.usage ?? o.usage);
  const search = searchText(w, o);
  const due = BigInt(o.dueUnits);
  const paid = BigInt(o.paidUnits);
  // The rows in millionths, so that what is printed adds up.
  const missing = microsOf(due) - microsOf(paid);
  const fee = microsOf(paid) - microsOf(paid - BigInt(o.feeUnits));
  const totals: [label: string, amount: bigint, strong?: boolean][] = [
    ...(bill && bill.adjustment !== 0n
      ? [
          [
            o.status === "buyer_cancelled" ? w("停止规则调整", "Stop rule") : w("计费规则调整", "Billing rule"),
            bill.adjustment,
          ] as [string, bigint],
        ]
      : []),
    ...(o.trialValueUnits != null ? [[w("卖家承担", "Covered by seller"), -microsOf(o.trialValueUnits)] as [string, bigint]] : []),
    ...(missing > 0n ? [[w("余额不足未收", "Not collected"), -missing] as [string, bigint]] : []),
    [w("实付", "Paid"), microsOf(paid), !seller],
    ...(seller || admin
      ? ([
          [w("服务费", "Fee") + " " + o.price.commissionBps / 100 + "%", -fee],
          [w("净收益", "Net income"), microsOf(paid) - fee, seller],
        ] as [string, bigint, boolean?][])
      : []),
  ];
  return (
    <section aria-labelledby="tm-bill" className="grid min-w-0 gap-2">
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <h3 id="tm-bill" className={heading}>
          {w("账单", "Bill")}
          {estimated(o) ? <span className="ml-1.5 text-slate-600">{w("估算", "Estimate")}</span> : null}
        </h3>
        <span className="ml-auto flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-slate-700">
          {o.supplier ? <Provider id={o.supplier} /> : null}
          <span className="tabular-nums">
            {listPriceText(o.price.coefficientPpm, w)}
          </span>
          {seller || admin ? null : (
            <span title="API Key" className="inline-flex min-w-0 items-center gap-1.5">
              <KeyRound aria-hidden className="h-3.5 w-3.5 shrink-0 text-slate-500" />
              <span className="min-w-0 truncate">{keyText(w, o)}</span>
            </span>
          )}
        </span>
      </div>
      {search && !o.searchCount && <p className={muted}>{search}</p>}
      {bill || due > 0n ? (
        <div className="overflow-hidden rounded-xl border border-slate-300">
          <table className="w-full text-xs tabular-nums text-slate-700">
            {bill ? (
              <>
                <thead className="bg-slate-50 text-slate-600">
                  <tr>
                    <th scope="col" className="py-2 pl-3 text-left font-normal">
                      {w("Token", "Tokens")}
                    </th>
                    <th scope="col" className="py-2 pl-2 text-right font-normal">
                      {w("用量", "Used")}
                    </th>
                    <th scope="col" className="py-2 pl-2 text-right font-normal">
                      {w("单价 / 百万", "Per 1M")}
                    </th>
                    <th scope="col" className="py-2 pl-2 pr-3 text-right font-normal">
                      {w("金额", "Amount")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {bill.lines.map((line) => (
                    <tr key={line.field} className="border-t border-slate-200">
                      <th scope="row" className="py-2 pl-3 text-left font-normal">
                        {line.field === "webSearch" ? w("联网搜索", "Web search") : labels[line.field]}
                      </th>
                      <td className="py-2 pl-2 text-right">
                        {line.field === "webSearch" ? w(`${o.searchCount} 次`, `${o.searchCount}`) : line.tokens.toLocaleString()}
                      </td>
                      <td className="py-2 pl-2 text-right">
                        {line.rate}{line.field === "webSearch" ? w("/次", " each") : null}
                      </td>
                      <td className="py-2 pl-2 pr-3 text-right text-slate-900">{microsText(line.amount)}</td>
                    </tr>
                  ))}
                </tbody>
              </>
            ) : null}
            <tfoot className="[&>tr:first-child]:border-slate-300">
              {totals.map(([label, amount, strong]) => (
                <tr key={label} className="border-t border-slate-200 first:border-t">
                  <th
                    scope="row"
                    colSpan={3}
                    className={"py-2 pl-3 text-left " + (strong ? "font-semibold text-slate-900" : "font-normal")}
                  >
                    {label}
                  </th>
                  <td
                    title={strong ? money(seller ? paid - BigInt(o.feeUnits) : paid) : undefined}
                    className={"py-2 pl-2 pr-3 text-right text-slate-900" + (strong ? " font-semibold" : "")}
                  >
                    {microsText(amount)}
                  </td>
                </tr>
              ))}
            </tfoot>
          </table>
        </div>
      ) : null}
      {o.status === "success" && (
        <UsageLine estimate={o.routerEstimate} output={reported?.output ?? 0}
          input={Object.entries(reported ?? {}).reduce((sum, [key, n]) => key === "output" ? sum : sum + n, 0)} />
      )}
      {bill?.long ? (
        <p className={muted}>
          {w("总输入超过 ", "Total input is above ")}
          {o.price.price.longContextThreshold?.toLocaleString()}
          {w(" Token，按长上下文单价计费。", " tokens, so long-context prices apply.")}
        </p>
      ) : null}
      {children}
    </section>
  );
}
