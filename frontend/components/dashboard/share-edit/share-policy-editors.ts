"use client";

import * as React from "react";
import type { DashboardClient } from "@/lib/types";
import { clientOpsAccess } from "../client-ops";
import { clientTunnelDisplayUrl } from "../share-dashboard-utils";
import type { ShareEditDraft } from "./share-edit-draft";
import { mergePolicyNotices, policyReviewPlan, type PolicyReview } from "./share-policy-review";

export type PolicyClient = { clientId: string; url: string };
export type PolicyEditor = { dirty: boolean; valid: boolean; save: () => Promise<void>; review?: PolicyReview };

export function policyClientForShare(client?: DashboardClient): PolicyClient | undefined {
  if (!client || !clientOpsAccess(client, false).console) return;
  try {
    const url = new URL(clientTunnelDisplayUrl(client.clientTunnel?.tunnelUrl));
    if (url.protocol === "https:" || url.protocol === "http:") {
      return { clientId: client.rental?.controlId || client.installation.id, url: url.href };
    }
  } catch {
    // Older or incomplete tunnel records can still display their published policies.
  }
}

export function useSharePolicyEditors() {
  const editors = React.useRef(new Map<string, PolicyEditor>());
  const [, refresh] = React.useReducer((n: number) => n + 1, 0);
  const [generation, reset] = React.useReducer((n: number) => n + 1, 0);
  const register = React.useCallback((bundle: string, editor: PolicyEditor | null) => {
    const old = editors.current.get(bundle);
    if (editor) editors.current.set(bundle, editor);
    else editors.current.delete(bundle);
    if (Boolean(old?.dirty) !== Boolean(editor?.dirty) || old?.valid !== editor?.valid) refresh();
  }, []);
  const review = (before: ShareEditDraft["enabledApps"], after: ShareEditDraft["enabledApps"]) => {
    const { closing, reviewers } = policyReviewPlan(editors.current.values(), before, after);
    if (!reviewers.length) return;
    return Promise.all(reviewers.map((ask) => ask(closing).catch(() => undefined))).then(mergePolicyNotices);
  };
  const save = async (onApplied: (bundles: string[]) => void) => {
    const applied: string[] = [];
    // Each Bundle has its own revision. Successful writes are acknowledged individually.
    for (const [id, editor] of Array.from(editors.current)) {
      if (!editor.dirty) continue;
      if (editors.current.get(id)?.save !== editor.save) throw new Error("Provider editor changed");
      await editor.save();
      applied.push(id);
      onApplied([...applied]);
    }
  };
  const list = Array.from(editors.current.values());
  return { register, generation, reset, review, save,
    dirty: list.some((editor) => editor.dirty),
    invalid: list.some((editor) => !editor.valid),
  };
}

export const PolicyEditorContext = React.createContext<{
  client: PolicyClient;
  register: ReturnType<typeof useSharePolicyEditors>["register"];
  generation: number;
  disabled: boolean;
} | null>(null);
