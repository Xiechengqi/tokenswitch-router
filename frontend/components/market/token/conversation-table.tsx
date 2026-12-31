"use client";

import { ChevronRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { money, useWords, type KeyInfo } from "./common";
import { conversationText, type Conversation } from "./conversation";
import { historyRow, HistoryTable } from "./order-table";
import { keyText } from "./order-text";

const columns =
  "md:grid-cols-[8rem_minmax(0,1.3fr)_minmax(0,1fr)_4.5rem_4.5rem_6.5rem_1rem] md:items-center md:gap-x-4";

export function ConversationTable({ items, keys, model, select }: {
  items: Conversation[];
  keys?: KeyInfo[];
  model: string;
  select: (row: Conversation) => void;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const names = new Map(keys?.map((k) => [k.id, k.label]));
  return (
    <HistoryTable
      items={items}
      at={(c) => c.lastMs}
      columns={columns}
      stale={false}
      header={<>
        <span>{w("时间", "Time")}</span>
        <span>{w("对话", "Conversation")}</span>
        <span>Key</span>
        <span className="text-right">{w("请求数", "Requests")}</span>
        <span className="text-right">{w("Token", "Tokens")}</span>
        <span className="text-right">{w("实付", "Paid")}</span>
        <span />
      </>}
    >
      {(c) => {
        const text = conversationText(c, w, locale, model);
        const source = c.keyIds.map((keyId) =>
          keyText(w, { keyId, keyLabel: keys ? names.get(keyId) : "…" }),
        ).join(w("、", ", "));
        const status = <>
          {text.failed && <span className="text-amber-700 md:block"><span className="md:hidden"> · </span>{text.failed}</span>}
          {text.active && <span className="text-sky-800 md:block"><span className="md:hidden"> · </span>{text.active}</span>}
        </>;
        return (
          <li key={c.id}>
            <button
              type="button"
              id={"tm-conversation-" + c.id}
              onClick={() => select(c)}
              className={historyRow + " " + columns}
            >
              <span className="min-w-0 md:order-2">
                <span className="block truncate font-medium text-slate-900" title={text.title}>{text.title}</span>
                {text.note && <small className="text-xs text-slate-600">{text.note}</small>}
              </span>
              <span className="text-right font-medium tabular-nums text-slate-900 md:order-6" title={money(c.paidUnits)}>
                {text.paid}
              </span>
              <span className="col-span-2 flex min-w-0 flex-wrap items-center gap-x-1 gap-y-0.5 text-xs tabular-nums text-slate-600 md:contents">
                <span className="md:order-1">{text.time}</span>
                <span aria-hidden className="md:hidden">·</span>
                <span className="min-w-0 truncate max-md:max-w-28 md:order-3" title={source}>{source}</span>
                <span aria-hidden className="md:hidden">·</span>
                <span className="md:hidden">{text.requests}</span>
                <span className="hidden text-right md:order-4 md:block">{c.requests.toLocaleString()}{status}</span>
                <span aria-hidden className="md:hidden">·</span>
                <span className="md:order-5 md:text-right" title={c.tokens.toLocaleString() + " Token"}>
                  {text.tokens}<span className="md:hidden"> {w("Token", "tokens")}</span>
                </span>
                <span className="contents md:hidden">{status}</span>
              </span>
              <ChevronRight aria-hidden className="hidden size-4 text-slate-400 md:order-7 md:block" />
            </button>
          </li>
        );
      }}
    </HistoryTable>
  );
}
