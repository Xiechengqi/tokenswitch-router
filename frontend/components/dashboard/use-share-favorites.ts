"use client";

import * as React from "react";
import { toast } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getMyShareFavorites, setMyShareFavorite } from "@/lib/api";

/**
 * Account-level Share favorites (`/v1/me/share-favorites`). One module store
 * serves every card and filter, so a page loads the list once per account.
 */
type Snapshot = { actor: string; ids: ReadonlySet<string>; loaded: boolean };

const EMPTY: Snapshot = { actor: "", ids: new Set(), loaded: false };
let snapshot: Snapshot = EMPTY;
let loading: { actor: string; controller: AbortController } | null = null;
const listeners = new Set<() => void>();

function publish(next: Snapshot) {
  snapshot = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function load(actor: string) {
  if (snapshot.actor === actor && (snapshot.loaded || loading?.actor === actor)) return;
  loading?.controller.abort();
  const controller = new AbortController();
  loading = { actor, controller };
  publish({ actor, ids: new Set(), loaded: false });
  getMyShareFavorites(controller.signal).then(
    (data) => {
      if (controller.signal.aborted || snapshot.actor !== actor) return;
      publish({ actor, ids: new Set(data.shareIds), loaded: true });
    },
    () => {
      // A failed read leaves the list empty; the next page load retries.
      if (!controller.signal.aborted && snapshot.actor === actor) publish({ ...snapshot, loaded: true });
    },
  ).finally(() => {
    if (loading?.controller === controller) loading = null;
  });
}

export function useShareFavorites() {
  const { t } = useLocaleText();
  const { session } = useAuth();
  const actor = session?.authenticated ? String(session.user?.id || session.user?.email || "") : "";
  React.useEffect(() => {
    if (actor) load(actor);
  }, [actor]);
  const current = React.useSyncExternalStore(subscribe, () => snapshot, () => EMPTY);
  const ids = actor && current.actor === actor ? current.ids : EMPTY.ids;

  const toggle = React.useCallback(async (shareId: string) => {
    if (!actor || snapshot.actor !== actor) return;
    const favorite = !snapshot.ids.has(shareId);
    const optimistic = new Set(snapshot.ids);
    if (favorite) optimistic.add(shareId);
    else optimistic.delete(shareId);
    publish({ ...snapshot, ids: optimistic });
    try {
      const data = await setMyShareFavorite(shareId, favorite);
      if (snapshot.actor === actor) publish({ ...snapshot, ids: new Set(data.shareIds) });
    } catch {
      if (snapshot.actor === actor) {
        const reverted = new Set(snapshot.ids);
        if (favorite) reverted.delete(shareId);
        else reverted.add(shareId);
        publish({ ...snapshot, ids: reverted });
      }
      toast.danger(t("dashboard.favoriteFailed"));
    }
  }, [actor, t]);

  return { enabled: !!actor, ids, loaded: !!actor && current.actor === actor && current.loaded, toggle };
}
