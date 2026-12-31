// Where the Shares of a seller go in the routing table, without React.
import type { Supply } from "./common";
import type { RouteTable } from "./route-table-model";
import { byAvailableRequests, isListed } from "./supply-state";

export function trialDefault(s: Supply) {
  if (s.authorized || s.needsConsent || s.stopped || s.schedule?.ended) return s.schedule?.allowTrial === true;
  return true;
}

export type SellingModel = {
  model: string;
  /** Missing until the market has a place for one of the Shares. */
  table?: RouteTable;
  listed: Supply[][];
  /** Can be listed for this model, including a Share that sells only others. */
  open: Supply[][];
  blocked: Supply[][];
};

/** The models a listed Share sells. One that ended keeps what it sold before. */
export function soldModels(list: Supply[]) {
  const of = (rows: { model?: string }[]) => [...new Set(rows.flatMap((x) => (x.model ? [x.model] : [])))];
  const chosen = of(list.filter((x) => x.selected));
  if (chosen.length) return chosen;
  const before = of(list[0].schedule?.listedScope ?? []);
  return before.length ? before : of(list);
}

/** One entry per model the seller sells, first in the order of the tables. */
export function sellingModels(groups: Supply[][], tables: RouteTable[]): SellingModel[] {
  const listed = groups.filter(isListed).map((list) => ({ list, sold: soldModels(list) }));
  const names = [...new Set([...tables.map((x) => x.model), ...listed.flatMap((x) => x.sold)])];
  return names.map((model) => {
    const table = tables.find((x) => x.model === model);
    const placed = (list: Supply[]) => !!table?.shares.some((x) => x.share === list[0].shareId);
    const sells = (list: Supply[]) => placed(list) || !!listed.find((x) => x.list === list)?.sold.includes(model);
    const rows = (list: Supply[]) => list.filter((x) => x.model === model);
    const free = groups.filter((list) => rows(list).length && !sells(list));
    const open = free.filter((list) => rows(list).some((x) => (isListed(list) ? x.eligible && !x.stopped : x.available)));
    return {
      model,
      table,
      listed: groups.filter(sells),
      open: open.sort((a, b) => byAvailableRequests(rows(a), rows(b))),
      // A listed Share may leave models out. That needs no word here.
      blocked: free.filter((list) => !open.includes(list) && !isListed(list)),
    };
  });
}
