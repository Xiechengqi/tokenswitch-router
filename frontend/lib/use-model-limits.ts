"use client";

import * as React from "react";
import { getShareCatalog } from "./api";
import { smallestLimits, type ShareCatalog } from "./share-catalog";

export type ModelTarget = { shareId: string; model: string };

// An optional hint for OpenCode. Changing the model within a Share reuses its list.
export function useModelLimits(app: string, targets: ModelTarget[]) {
  const ids = JSON.stringify([...new Set(targets.map(t => t.shareId))]);
  const [catalogs, setCatalogs] = React.useState<ShareCatalog[]>([]);
  React.useEffect(() => {
    const controller = new AbortController();
    const shares: string[] = JSON.parse(ids);
    setCatalogs([]);
    if (shares.length) {
      void Promise.all(shares.map(id => getShareCatalog(id, false, controller.signal).catch(() => undefined)))
        .then(rows => {
          if (!controller.signal.aborted) setCatalogs(rows.filter((c): c is ShareCatalog => !!c));
        });
    }
    return () => controller.abort();
  }, [ids]);
  return smallestLimits(targets.map(({ shareId, model }) =>
    catalogs.find(c => c.shareId === shareId)?.apps.find(a => a.app === app)?.models.find(m => m.id === model)));
}
