"use client";
/* Everything here reads `toolsFor`, so a row, its details and the checkout
 * never disagree about the tools of a Share. */
import * as React from "react";
import { Wrench } from "lucide-react";
import { AgentClientLogo } from "@/components/common/agent-client-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { field } from "@/components/market/token/common";
import { cn } from "@/lib/utils";
import { sub, useWords } from "./common";
import { TOOLS, toolName, toolsFor, toolWarning, verified, type Order, type Tool, type ToolSource } from "./tools";

function Named({ tool, children }: { tool: Tool; children?: React.ReactNode }) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1">
      <AgentClientLogo client={tool.key} />
      <span className="min-w-0">{tool.name}{children}</span>
    </span>
  );
}

/** The tools as a sentence that wraps, each with its mark. */
function Names({ tools, tail }: { tools: Tool[]; tail?: React.ReactNode }) {
  const w = useWords();
  return (
    <>
      {tools.map((tool, index) => (
        <React.Fragment key={tool.key}>
          <Named tool={tool}>{index < tools.length - 1 ? w("、", ",") : null}</Named>{" "}
        </React.Fragment>
      ))}
      {tail}
    </>
  );
}

const flow = "flex min-w-0 flex-wrap items-center gap-x-1.5";

/** One quiet line on a row or card. With a tool picked it only speaks of that one. */
export function ToolLine({ offered, tool = "", className }: { offered: ToolSource; tool?: string; className?: string }) {
  const w = useWords();
  const all = toolsFor(offered);
  const usable = all.filter((one) => one.fits);
  if (!usable.length) return null;
  const mine = all.find((one) => one.key === tool);
  const shown = mine?.fits ? [mine] : usable.slice(0, 3);
  const more = mine?.fits ? 0 : usable.length - shown.length;
  return (
    <span className={cn(sub, flow, className)}>
      {mine && !mine.fits ? <span className="font-medium text-amber-800">{w(`用不了 ${mine.name}。`, `Not for ${mine.name}.`)}</span> : null}
      <span className="max-sm:sr-only">{w("能用在", "Works in")}</span>
      <Names tools={shown} tail={more > 0 ? <span>{w(`等 ${usable.length} 种`, `and ${more} more`)}</span> : null} />
    </span>
  );
}

/** All of them, with what was checked and what was not. */
export function ToolDetail({ offered }: { offered: ToolSource }) {
  const w = useWords();
  const { locale } = useLocaleText();
  const all = toolsFor(offered);
  if (!all.length) return null;
  const usable = all.filter((one) => one.fits);
  const other = all.filter((one) => !one.matches);
  const refused = all.filter((one) => one.matches && !one.fits);
  const notes = all.filter((one) => one.matches && one.limits.length);
  return (
    <div className="grid min-w-0 gap-1">
      {usable.length ? (
        <div className={cn(flow, "gap-y-0.5")}>
          <span>{w("能用在：", "Works in: ")}</span>
          {usable.map((one) => (
            <span key={one.key} className="mr-1.5 inline-flex min-w-0 flex-wrap items-center gap-x-1.5">
              <Named tool={one} />
              {verified(one) ? (
                <span className="text-xs text-emerald-800">{w("已验证", "Verified")} <time dateTime={one.review!.verifiedAt} className="tabular-nums">{one.review!.verifiedAt}</time></span>
              ) : one.review?.status === "known_issue" ? (
                <span className="text-xs text-amber-800">{w("有已知问题", "Known issue")}</span>
              ) : null}
            </span>
          ))}
        </div>
      ) : null}
      {notes.map((one) => (
        <p key={one.key} className={sub}>
          {one.name}{w("：", ": ")}{one.limits.map((limit) => limit[locale === "zh-CN" ? "zh" : "en"]).join(" ")}
        </p>
      ))}
      {refused.length ? <p className={sub}>{w("用不了：", "Does not work in: ")}{refused.map((one) => one.name).join(w("、", ", "))}</p> : null}
      {other.length ? (
        <p className={sub}>
          {w("用不了：", "Does not work in: ")}{other.map((one) => one.name).join(w("、", ", "))}{w("（接口不同）", " (different API)")}
        </p>
      ) : null}
    </div>
  );
}

/** The line in a checkout: every tool, no shortening. */
export function ToolSentence({ offered }: { offered: ToolSource }) {
  const w = useWords();
  const usable = toolsFor(offered).filter((one) => one.fits);
  if (!usable.length) return null;
  return <p className={cn(sub, flow, "gap-y-0.5")}><span>{w("能用在", "Works in")}</span><Names tools={usable} /></p>;
}

/** Holds a payment back until the buyer has read that their tool will not
 * connect. Without a picked tool there is nothing to hold. */
export function useToolCheck(offered: ToolSource, tool: string, order: Order) {
  const w = useWords();
  const id = React.useId();
  const [agreed, agree] = React.useState(false);
  const warning = toolWarning(offered, tool, order, w);
  return {
    held: !!warning && !agreed,
    /** Puts the warning right above the buttons, where a long form cannot scroll it away. */
    footer: (buttons: React.ReactNode) =>
      warning ? (
        <div className="grid w-full min-w-0 gap-3">
          <div className="grid min-w-0 gap-1 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-950 [overflow-wrap:anywhere]">
            <p id={id} role="status">{warning.text}</p>
            <label className="flex min-h-9 w-fit cursor-pointer items-center gap-2 rounded-md pr-2 font-semibold has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring">
              <input type="checkbox" aria-describedby={id} className="size-4 shrink-0 accent-sky-700" checked={agreed} onChange={(event) => agree(event.target.checked)} />
              {warning.agree}
            </label>
          </div>
          <div className="flex flex-wrap justify-end gap-2">{buttons}</div>
        </div>
      ) : buttons,
  };
}

/** Counts are what the page would list for that tool. */
export function ToolPicker({ value, change, count }: { value: string; change: (tool: string) => void; count: (tool: string) => number }) {
  const w = useWords();
  return (
    <span className="relative flex min-w-0 flex-1 lg:flex-none">
      <span aria-hidden className="pointer-events-none absolute inset-y-0 left-1.5 inline-flex items-center text-slate-500 lg:left-2.5">
        {value ? <AgentClientLogo client={value} /> : <Wrench className="size-4" />}
      </span>
      <select aria-label={w("我用的工具", "My tool")} title={value ? toolName(value) : undefined} className={cn(field, "w-full pl-6 pr-3 text-xs lg:pl-8 lg:pr-8")} value={value} onChange={(event) => change(event.target.value)}>
        <option value="">{w("全部工具", "All tools")} · {count("")}</option>
        {TOOLS.map(({ key, name }) => <option key={key} value={key}>{name} · {count(key)}</option>)}
      </select>
    </span>
  );
}
