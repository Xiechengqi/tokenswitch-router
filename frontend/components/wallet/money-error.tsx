"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { moneyErrorText } from "@/lib/money-errors";

/** A stable reader for failures caught inside effects and loaders. Text that
 * arrives late changes `t`; that must not reload a list or reset a choice. */
export function useMoneyErrorText() {
  const { t } = useLocaleText();
  const latest = React.useRef(t);
  latest.current = t;
  return React.useCallback((cause: unknown) => moneyErrorText(cause, latest.current), []);
}

/** Keep the original server message readable even inside a narrow dialog. */
export function MoneyError({ children }: { children: string }) {
  const [message, ...original] = children.split("\n");
  return (
    <span className="min-w-0 max-w-full whitespace-normal break-words [overflow-wrap:anywhere]">
      {message}
      {original.length ? <small className="mt-1 block break-words text-xs">{original.join(" ")}</small> : null}
    </span>
  );
}
