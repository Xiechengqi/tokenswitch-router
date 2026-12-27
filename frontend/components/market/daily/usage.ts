import { formatQuotaPicos } from "../../../lib/share-value-quota";
import { compactTokens } from "../../../lib/utils";
import { modelName } from "../token/model-groups";
import type { Call } from "./connection";
import type { Words } from "./model";

/** All amounts, including the model and request rows, are decimal pico-USD. */
type Cost = { model: string; amount: string | null };
type Tokens = { input: number; cached: number; output: number };
type Model = Cost & { requests: number };
type Request = Cost & Tokens & Pick<Call, "atMs" | "tool" | "status">;
export type DayUsage = { usedPicos: string } & ({ expired: true } | {
  expired: false;
  otherPicos: string;
  models: (Model & Tokens)[];
  requests: { latest: Request[]; expensive: Request[] };
});

export const dollars = (picos: string | null) => formatQuotaPicos(picos).replace("US$", "$");

export function modelRows(models: Model[], w: Words) {
  const rows = models.slice(0, 5);
  const rest = models.slice(5);
  if (rest.length) {
    const n = rest.length;
    rows.push({
      model: w(`其他 ${n} 个模型`, `${n} other ${n === 1 ? "model" : "models"}`),
      requests: rest.reduce((sum, row) => sum + row.requests, 0),
      amount: rest.some((row) => row.amount != null)
        ? String(rest.reduce((sum, row) => sum + BigInt(row.amount ?? 0), 0n)) : null,
    });
  }
  return rows;
}

export function largestRequest(call: Pick<Request, "amount" | "model" | "atMs" | "output"> | undefined, used: string, time: (ms: number) => string, w: Words) {
  if (!call?.amount || BigInt(used) <= 0n || BigInt(call.amount) * 4n < BigInt(used)) return;
  const percent = Math.round(100 * Number(call.amount) / Number(used));
  const output = compactTokens(call.output, w("zh-CN", "en"));
  const at = time(call.atMs);
  return w(
    `最贵的一次占 ${percent}%：${modelName(call.model)}，${at}，输出 ${output} Token`,
    `The largest request used ${percent}% of the day’s total. ${modelName(call.model)} at ${at}, ${output} output tokens.`,
  );
}

export function usageNotes(day: DayUsage, whole: boolean, w: Words) {
  if (day.expired) return [w("这天的请求记录已过期", "Request logs for this day have expired.")];
  const notes = [];
  if (day.models.some((m) => m.amount == null)) notes.push(whole
    ? w("标为 — 的模型没有定价", "Models marked — have no price.")
    : w("标为 — 的模型没有定价，不占额度", "Models marked — have no price and use no quota."));
  if (BigInt(day.otherPicos) > 0n) {
    const amount = dollars(day.otherPicos);
    notes.push(w(`还有 ${amount} 没对上请求`, `${amount} hasn’t been matched to a request yet.`));
  }
  return notes;
}
