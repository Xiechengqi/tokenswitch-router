import { formatQuotaPicos } from "../../../lib/share-value-quota";
import { compactTokens } from "../../../lib/utils";
import { modelName } from "../token/model-groups";
import type { Call } from "./connection";
import type { Words } from "./model";

/** Share usage is in pico-USD. Token Market charges use wallet units. */
type Cost = { model: string; amount: string | null };
type Tokens = { input: number; cached: number; output: number };
type Switched = { requests: number; extra: string | null; names: string[] };
type Model = Cost & { requests: number; switched?: Switched };
type Request = Cost & Tokens & { routerEstimate?: import("../usage-comparison").RouterEstimate } & Pick<Call, "atMs" | "tool" | "status"> & { requested?: string; reportedModel?: string };
export type DayUsage = { usedPicos: string; overflowUnits?: string } & ({ expired: true } | {
  expired: false;
  otherPicos: string;
  keys?: { id: string | null; name: string | null; amount: string; requests: number }[];
  models: (Model & Tokens)[];
  requests: { latest: Request[]; expensive: Request[] };
});

export const dollars = (picos: string | null) => formatQuotaPicos(picos).replace("US$", "$");

export function reportedText({ reportedModel }: Pick<Request, "reportedModel">, w: Words) {
  if (reportedModel) return w(`上游报告的模型：${reportedModel}`, `Upstream reported ${reportedModel}`);
}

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

/** Two-decimal money for a positive or negative pico-USD difference. */
function aboutDollars(picos: bigint) {
  const size = picos < 0n ? -picos : picos;
  const cents = (size + 5_000_000_000n) / 10_000_000_000n;
  if (!cents) return "<$0.01";
  return `$${(cents / 100n).toLocaleString("en-US")}.${String(cents % 100n).padStart(2, "0")}`;
}

/** A requested model without the release date tools add to its ID. */
export const askedFor = (id: string) => modelName(id.replace(/-\d{8}$/, ""));

/** Why requests under one model did not all ask for that model. */
export function switchedText(m: Model, w: Words) {
  const switched = m.switched;
  if (!switched?.requests) return;
  const names = [...new Set(switched.names.map(askedFor))].join(w("、", ", "));
  const base = w(
    `其中 ${switched.requests} 次请求的是 ${names}，由这个模型回答`,
    `${switched.requests} ${switched.requests === 1 ? "request" : "requests"} asked for ${names} and ${switched.requests === 1 ? "was" : "were"} answered by this model`,
  );
  if (!switched.extra || BigInt(switched.extra) === 0n) return base;
  const extra = BigInt(switched.extra);
  return w(
    `${base}，${extra > 0n ? "多用" : "少用"}约 ${aboutDollars(extra)}`,
    `${base}, ${extra > 0n ? "costing" : "saving"} about ${aboutDollars(extra)}`,
  );
}

/** The costly part of model switching, ignoring savings from other requests. */
export function switchedExtra(day: DayUsage) {
  if (day.expired) return 0n;
  return day.models.reduce((sum, m) => {
    const extra = BigInt(m.switched?.extra ?? 0);
    return sum + (extra > 0n ? extra : 0n);
  }, 0n);
}

export function warnsAboutSwitchedExtra(day: DayUsage) {
  const extra = switchedExtra(day);
  const used = BigInt(day.usedPicos);
  return extra > 500_000_000_000n && used > 0n && extra * 5n >= used;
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
