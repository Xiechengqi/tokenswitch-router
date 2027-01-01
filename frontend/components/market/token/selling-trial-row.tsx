"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { api, money2, muted, useWords, type Supply, type useAction } from "./common";
import { trialDismissed, trialFailureText, trialState, updateTrials, type SupplyFeed, type TrialResult, type TrialTarget } from "./selling-trials";

export function SellingTrialRow({ seller, groups, enabled, submit, refresh }: {
  seller: string;
  groups: Supply[][];
  enabled: boolean;
  submit: ReturnType<typeof useAction>;
  refresh: () => void;
}) {
  const w = useWords();
  const [dismissed, dismiss] = React.useState(() => trialDismissed(seller));
  const [progress, setProgress] = React.useState("");
  const [failure, setFailure] = React.useState<TrialResult>();
  const state = trialState(groups, enabled, dismissed);
  if (!state) return null;
  const { on, off, today } = state;
  const total = on.length + off.length;
  const change = (allow: boolean, targets: TrialTarget[]) => submit.run(async () => {
    setFailure(undefined);
    try {
      const action = allow ? w("正在打开", "Enabling") : w("正在关闭", "Disabling");
      const result = await updateTrials(
        w, targets, allow,
        () => api<SupplyFeed>("me/supply"),
        (id, body) => api("me/supply/" + encodeURIComponent(id) + "/schedule", "PUT", body),
        (step) => setProgress(`${action} ${step}/${targets.length}`),
      );
      if (result.failed.length) setFailure(result);
    } finally {
      setProgress("");
      refresh();
    }
  });
  return (
    <div aria-live="polite" className={"flex min-w-0 flex-wrap items-center gap-2 " + muted}>
      <span className="min-w-0 tabular-nums">
        {on.length ? (
          <>
            {w(`${total} 份挂售里 ${on.length} 份给新买家试用`, `Free trials for new buyers on ${on.length} of ${total} ${total === 1 ? "listing" : "listings"}`)}
            {today != null && w(" · 今天送出 ", " · Given today ") + money2(today) + " / $1"}
          </>
        ) : w(
          "没有余额的新买家，第一个请求就会失败。让他们先免费试：每人一共最多 $0.10，你每天最多送出 $1。",
          "New buyers with no balance can’t make a first request. Offer a free trial of up to $0.10 each, capped at $1 a day for you.",
        )}
      </span>
      {progress ? <Button className="h-9" size="sm" variant="outline" isDisabled>{progress}</Button> : (
        <>
          {failure && (
            <>
              <span className="min-w-0 text-amber-800 [overflow-wrap:anywhere]">{trialFailureText(w, failure)}</span>
              <Button className="h-9" size="sm" variant="outline" isDisabled={submit.busy}
                onPress={() => change(failure.allowTrial, failure.failed)}>
                {w("重试", "Retry")}
              </Button>
            </>
          )}
          {off.length > 0 && !failure?.allowTrial && (
            <Button className="h-9" size="sm" variant="outline" isDisabled={submit.busy} onPress={() => change(true, off)}>
              {on.length
                ? w(`其余 ${off.length} 份也打开`, `Enable for ${off.length} more`)
                : total === 1 ? w("打开试用", "Enable trials") : w(`给 ${total} 份挂售打开试用`, `Enable trials for ${total} listings`)}
            </Button>
          )}
          {failure?.allowTrial !== false && (
            <Button className="h-9" size="sm" variant="ghost" isDisabled={submit.busy}
              onPress={() => on.length ? change(false, on) : dismiss(trialDismissed(seller, true))}>
              {on.length ? w("全部关闭", "Disable all") : w("不用了", "No thanks")}
            </Button>
          )}
        </>
      )}
    </div>
  );
}
