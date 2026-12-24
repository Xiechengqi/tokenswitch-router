"use client";

import { useEffect, useReducer } from "react";
import type { ShareUpstreamProvider } from "./types";

type Quota = ShareUpstreamProvider["quota"];

// One visible-tab timer for all mounted credit and limit reset summaries.
// No quota fetch or balance mutation on a clock tick.
const listeners = new Map<() => void, number>();
let timer: number | undefined;
let scheduled = Infinity;

function wake() {
  for (const update of listeners.keys()) update();
  schedule();
}

function schedule() {
  const now = Date.now();
  let next = Infinity;
  if (listeners.size && document.visibilityState !== "hidden") {
    next = now + 60_000 - now % 60_000;
    for (const at of listeners.values()) {
      if (at > now) next = Math.min(next, at);
    }
  }
  if (scheduled === next) return;
  window.clearTimeout(timer);
  scheduled = next;
  if (Number.isFinite(next)) {
    timer = window.setTimeout(() => {
      scheduled = Infinity;
      wake();
    }, next - now);
  }
}

function visibilityChanged() {
  if (document.visibilityState === "hidden") schedule();
  else wake();
}

export function useBuddyCreditClock(quotas: Quota[]) {
  const [, update] = useReducer((n: number) => n + 1, 0);
  const now = Date.now();
  let next = Infinity;
  for (const quota of quotas) {
    for (const grant of quota?.claudeLimitResets ?? []) {
      for (const at of [grant.freshUntilMs, grant.expiresAtMs]) {
        if (at && at > now) next = Math.min(next, at);
      }
    }
    for (const tier of quota?.tiers ?? []) {
      if (!tier.buddyCreditBoundary && !/^credits?$/i.test(tier.unit?.trim() ?? "")) continue;
      for (const value of [tier.buddyCreditBoundary?.at, tier.expiresAt]) {
        const at = value && Date.parse(value);
        if (at && at > now) next = Math.min(next, at);
      }
    }
  }
  useEffect(() => {
    if (!Number.isFinite(next)) return;
    if (next <= Date.now()) {
      update();
      return;
    }
    listeners.set(update, next);
    if (listeners.size === 1) document.addEventListener("visibilitychange", visibilityChanged);
    schedule();
    return () => {
      listeners.delete(update);
      if (!listeners.size) document.removeEventListener("visibilitychange", visibilityChanged);
      schedule();
    };
  }, [next]);
}
