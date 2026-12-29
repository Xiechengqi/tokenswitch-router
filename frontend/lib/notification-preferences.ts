import { updateMarketNotificationPreferences, type MarketNotificationPreference as Preference } from "./market-wallet-api";
import definitions from "./notification-groups.json";

export function groupPreferences(items: Preference[]) {
  const optional = new Map<string, Preference>();
  const mandatory: Preference[] = [];
  const inAppOnly: Preference[] = [];
  for (const item of items) {
    if (item.inAppOnly) inAppOnly.push(item);
    else if (item.mandatory) mandatory.push(item);
    else optional.set(item.eventKind, item);
  }
  const groups = definitions.map(({ id, bell, kinds }) => {
    const entries = kinds.flatMap((kind) => {
      const item = optional.get(kind);
      optional.delete(kind);
      return item ? [item] : [];
    });
    return { id, bell, items: entries };
  }).filter((group) => group.items.length);
  if (optional.size) groups.push({ id: "other", bell: true, items: [...optional.values()] });
  return { groups, always: [...mandatory, ...inAppOnly] };
}

export function groupState(items: Preference[]) {
  const off = items.filter((item) => !item.enabled).length;
  return { enabled: off < items.length, off };
}

export function preferenceUpdates(items: Preference[]) {
  const enabled = !groupState(items).enabled;
  return items
    .filter((item) => !item.mandatory && !item.inAppOnly && item.enabled !== enabled)
    .map(({ eventKind }) => ({ eventKind, enabled }));
}

export async function savePreferences(
  items: Preference[],
  selection: Preference[],
  setItems: (items: Preference[]) => void,
  update = updateMarketNotificationPreferences,
) {
  const updates = preferenceUpdates(selection);
  if (!updates.length) return;
  const changes = new Map(updates.map((update) => [update.eventKind, update.enabled]));
  setItems(items.map((item) => {
    const enabled = changes.get(item.eventKind);
    return enabled === undefined ? item : { ...item, enabled };
  }));
  try {
    setItems(await update(updates));
  } catch (cause) {
    setItems(items);
    throw cause;
  }
}
