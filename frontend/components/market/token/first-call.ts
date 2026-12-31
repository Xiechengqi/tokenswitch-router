import type { KeyInfo } from "./common";

export type Step = "key" | "funds" | "connect";
export type Progress = { done: Step[]; current: Step; /** The key to connect a tool with. */ key?: KeyInfo };

/** How far a buyer is from a first call through a key. Null once a key has been
 * used: whoever got that far needs no guide. `low` is too little to call with. */
export function firstCall(keys: KeyInfo[], low: boolean, trial = false): Progress | null {
  keys = keys.filter((key) => !key.subscriptionId);
  if (keys.some((key) => key.lastUsedMs)) return null;
  const key = keys.find((one) => one.state === "active");
  const done: Step[] = [];
  if (key) done.push("key");
  if (!low && !trial) done.push("funds");
  return { done, current: !key ? "key" : low && !trial ? "funds" : "connect", key };
}
