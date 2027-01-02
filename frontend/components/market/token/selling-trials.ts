import type { Supply, Words } from "./common";
import type { ScheduleFeed } from "./schedule";
import { canKeepGrant, lead, mustRenew, supplyGroups } from "./supply-state";

export type SupplyFeed = ScheduleFeed & { items: Supply[]; revision: number; trialsEnabled: boolean };

export function trialDismissed(
  seller: string, dismiss = false, browser: { localStorage: Pick<Storage, "getItem" | "setItem"> } = globalThis,
) {
  const key = "tokenswitch_token_market_trial_dismissed_" + seller;
  try {
    if (!dismiss) return browser.localStorage.getItem(key) === "1";
    browser.localStorage.setItem(key, "1");
  } catch {
    // Storage may be blocked. Dismiss for this visit anyway.
  }
  return dismiss;
}

function editable(s: Supply) {
  const hours = s.schedule;
  if (!canKeepGrant(s) || mustRenew(s) || s.stopped || !hours || hours.ended || hours.problem) return false;
  if (["syncing", "stopped", "reconfirm", "rental", "schedule_unconfirmed", "schedule_ended", "grant_expired", "listing_ended"].includes(s.reason))
    return false;
  // A future window still counts, even outside today's selling hours.
  return hours.windows?.some((x) => x.endMs == null || x.endMs > (s.serverNowMs ?? Date.now()));
}

/** me/supply is scoped to the seller. Each group contains all models of one Share. */
export function trialState(groups: Supply[][], enabled: boolean, dismissed: boolean) {
  if (!enabled) return;
  const listings = groups.map(lead).filter(editable);
  const on = listings.filter((s) => s.schedule?.allowTrial);
  if (!listings.length || (!on.length && dismissed)) return;
  const off = listings.filter((s) => !s.schedule?.allowTrial);
  // Every opted-in Share repeats the same seller-wide UTC total.
  const today = on.find((s) => s.schedule?.trialTodayUnits != null)?.schedule?.trialTodayUnits;
  return { on, off, today };
}

export type TrialTarget = Pick<Supply, "shareId" | "name" | "subdomain"> & { operationId?: string };
type Edit = Pick<Supply, "configRevision" | "grantRevision"> & { operationId: string; allowTrial: boolean };
export type TrialResult = { allowTrial: boolean; done: number; failed: (TrialTarget & { reason: string })[] };

export function trialFailureText(w: Words, { allowTrial, done, failed }: TrialResult) {
  const action = allowTrial ? w("打开", "enabled") : w("关闭", "disabled");
  const details = failed.map(({ name, subdomain, reason }) =>
    (name && !name.includes("@") ? name : subdomain) + w("，", ", ") + reason,
  );
  return w(
    `${done} 份已${action}，${failed.length} 份没成功：${details.join("；")}`,
    `${done} ${action}, ${failed.length} failed: ${details.join("; ")}`,
  );
}

export async function updateTrials(
  w: Words,
  targets: TrialTarget[],
  allowTrial: boolean,
  load: () => Promise<SupplyFeed>,
  put: (shareId: string, edit: Edit) => Promise<{ status: string }>,
  progress: (step: number) => void,
): Promise<TrialResult> {
  const failed: TrialResult["failed"] = [];
  for (const [index, target] of targets.entries()) {
    progress(index + 1);
    const { shareId, name, subdomain } = target;
    let { operationId } = target;
    try {
      for (let attempt = 0; ; attempt++) {
        const feed = await load();
        const group = supplyGroups(feed).get(shareId);
        const s = group && lead(group);
        if (!feed.trialsEnabled || !s || !editable(s))
          throw Error(w("挂售已无法单独设置试用", "Trials can no longer be changed for this listing"));
        if (!!s.schedule?.allowTrial === allowTrial) break;
        operationId ??= crypto.randomUUID();
        try {
          const { configRevision, grantRevision } = s;
          const reply = await put(shareId, { configRevision, grantRevision, operationId, allowTrial });
          if (reply?.status !== "applied") throw Error(w("未收到确认", "No confirmation received"));
          break;
        } catch (error) {
          const e = error as { code?: string; message?: string; status?: number };
          if (e?.status && e.status < 500 && e.status !== 408) operationId = undefined;
          if (e?.code !== "schedule_changed" && e?.code !== "changed" &&
              !e?.message?.includes("schedule_changed") && e?.message !== "changed" &&
              !(e?.status === 409 && e.message?.includes("changed"))) throw error;
          if (attempt) throw Error(w("时段或授权再次变化", "Hours or grant changed again"));
        }
      }
    } catch (error) {
      const reason = error instanceof Error && !(error instanceof TypeError) && error.message
        ? error.message : w("网络异常，结果未确认", "Network error, result unknown");
      failed.push({ shareId, name, subdomain, operationId, reason });
    }
  }
  return { allowTrial, done: targets.length - failed.length, failed };
}
