/* Which coding tools a Share works in, for display and filtering only. Never
 * use it to route, authorise or accept an order: the gateway knows a tool by
 * its fingerprint alone. */
import catalog from "../../../lib/generated/agent-client-compatibility.json";
import { compatibilityFor, isUsableClientStatus, type ClientVerificationLevel, type Review } from "../../../lib/agent-client-compatibility";
import type { Item, Offered, Words } from "./model";

export type Tool = { key: string; name: string };
/** A group has no account yet, so only its `appType` is known. */
export type ToolSource = Pick<Offered, "appType"> & Partial<Pick<Offered, "providerType" | "providerIdentity">>;
export type ToolFit = Tool & {
  /** One of the tool's protocols is the one this Share answers. */
  matches: boolean;
  /** `matches`, and no review says it does not work. */
  fits: boolean;
  /** The best current verdict. None does not mean it fails. */
  review: Review | null;
  limits: Review["publicLimitations"][];
};

export const TOOLS: Tool[] = catalog.families.map(({ key, displayName }) => ({ key, name: displayName }));
export const toolName = (key: string) => TOOLS.find((tool) => tool.key === key)?.name ?? "";

const APPS = new Set<string>(Object.values(catalog.protocols));
const STRENGTH: ClientVerificationLevel[] = ["live_verified", "controlled_verified", "replay_verified", "fixture_verified"];
const reviewed = (tool: ToolFit) => tool.fits && !!tool.review && isUsableClientStatus(tool.review.status);
/** Tests against our own fixtures never met the tool, so they prove nothing to a buyer. */
export const verified = (tool: ToolFit) => reviewed(tool) && tool.review!.verificationLevel !== "fixture_verified";

function fitsOf({ appType: app, providerType, providerIdentity }: ToolSource, records?: readonly Review[]): ToolFit[] {
  if (!APPS.has(app)) return [];
  const { clients } = compatibilityFor({ app, providerType, familyId: providerIdentity?.familyId }, records);
  const tools = catalog.families.map(({ key, displayName: name, protocols }) => {
    const answered = protocols.filter((protocol) => catalog.protocols[protocol as keyof typeof catalog.protocols] === app);
    const rows = clients
      .filter((row) => row.client === key)
      .sort((a, b) => Number(a.status === "unsupported") - Number(b.status === "unsupported") || STRENGTH.indexOf(a.verificationLevel) - STRENGTH.indexOf(b.verificationLevel));
    const refused = (protocol: string) => rows.some((row) => row.protocol === protocol && row.status === "unsupported");
    return {
      key,
      name,
      matches: answered.length > 0,
      fits: answered.some((protocol) => !refused(protocol)),
      review: rows[0] ?? null,
      limits: rows.map((row) => row.publicLimitations).filter((limit, index, all) => limit.zh && all.findIndex((other) => other.zh === limit.zh) === index),
    };
  });
  const rank = (tool: ToolFit) => (reviewed(tool) ? 0 : tool.fits ? 1 : 2);
  return tools.sort((a, b) => rank(a) - rank(b));
}

const known = new Map<string, ToolFit[]>();
/** Every tool of the catalog, the ones that work first and of those the
 * reviewed ones. Empty for an interface nobody knows: say nothing then. */
export function toolsFor(offered: ToolSource, records?: readonly Review[]): ToolFit[] {
  if (records) return fitsOf(offered, records);
  const key = [offered.appType, offered.providerType, offered.providerIdentity?.familyId].join("\n");
  let tools = known.get(key);
  if (!tools) known.set(key, (tools = fitsOf(offered)));
  return tools;
}

/** Whether the shop keeps it for this tool. No tool and no verdict hide nothing. */
export function worksIn(offered: ToolSource, tool: string) {
  if (!tool) return true;
  const tools = toolsFor(offered);
  return !tools.length || tools.some((one) => one.key === tool && one.fits);
}

/** What the shop shows for a tool. An offer somebody was sent stays in sight
 * as `guest`, but never counts as one the buyer can use. */
export function toolShelf<T extends ToolSource & Pick<Item, "id">>(items: T[], tool: string, linked?: string) {
  const usable = items.filter((item) => worksIn(item, tool));
  const guest = items.find((item) => item.id === linked && !worksIn(item, tool));
  return { usable, guest, hidden: items.length - usable.length - (guest ? 1 : 0) };
}

/** Anything that is no tool of the catalog counts as none. */
export const toolOf = (value: string | null | undefined) => (value && toolName(value) ? value : "");
/** A link names the tool before the browser remembers one. */
export const openingTool = (search: URLSearchParams, remembered: string | null) => toolOf(search.has("tool") ? search.get("tool") : remembered);

export type Order = "buy" | "rent" | "trial" | "join";
/** What to say before somebody pays for a Share their tool cannot use, else null. */
export function toolWarning(offered: ToolSource, tool: string, order: Order, w: Words) {
  if (worksIn(offered, tool)) return null;
  const usable = toolsFor(offered).filter((one) => one.fits);
  if (!usable.length) return null;
  const mine = toolName(tool);
  const first = usable[0].name;
  const many = usable.length > 1;
  const end = {
    buy: [w("买了接不上", "it won't connect if you buy it"), w("我知道，仍要购买", "I understand, buy it anyway")],
    rent: [w("租了接不上", "it won't connect if you rent it"), w("我知道，仍要整租", "I understand, rent it anyway")],
    trial: [w("试用也接不上", "the trial won't connect either"), w("我知道，仍要试用", "I understand, try it anyway")],
    join: [w("参团后接不上", "it won't connect if you join"), w("我知道，仍要参团", "I understand, join anyway")],
  }[order];
  return {
    text: w(
      `你选的是 ${mine}，这份 Share 只能用在 ${first} ${many ? "等工具" : ""}里，${end[0]}。`,
      `You picked ${mine}. This Share only works in ${first}${many ? " and similar tools" : ""}, so ${end[0]}.`,
    ),
    agree: end[1],
  };
}
