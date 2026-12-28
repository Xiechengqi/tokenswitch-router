"use client";

import * as React from "react";
import { getShareKeys } from "./api";
import { readAuthState, type AuthState } from "./auth";
import { sameLoginContext } from "./password-auth";
import type { ShareKey } from "./types";

let legacyLogin: AuthState | null = null;
let legacyRevision = 0;

export function shareConnectionActor(auth: AuthState = readAuthState()): string {
  if (!auth.accessToken || !auth.email) {
    legacyLogin = null;
    return "";
  }
  let epoch = auth.loginEpoch;
  if (!epoch) {
    // Older sessions have no login epoch. Conservatively invalidate on token
    // changes, like sameLoginContext, without putting raw tokens in React keys.
    if (!legacyLogin || legacyLogin.email !== auth.email || !sameLoginContext(legacyLogin, auth)) {
      legacyLogin = { email: auth.email, accessToken: auth.accessToken, refreshToken: auth.refreshToken };
      legacyRevision++;
    }
    epoch = `legacy:${legacyRevision}`;
  }
  return JSON.stringify([auth.email, epoch, auth.authDeviceId ?? ""]);
}

function subscribe(change: () => void) {
  window.addEventListener("router-auth-changed", change);
  window.addEventListener("storage", change);
  return () => {
    window.removeEventListener("router-auth-changed", change);
    window.removeEventListener("storage", change);
  };
}

type Secret = { value: string; tool: string; created: boolean };
type Snapshot = { identity: string; keys?: ShareKey[]; error?: boolean; secret?: Secret };

export function useShareConnectionToken(open: boolean, userId?: string, userEmail?: string, shareId?: string) {
  const actor = React.useSyncExternalStore(subscribe, shareConnectionActor, () => "");
  const identity = JSON.stringify([userId ?? "", actor, shareId]);
  const matchesActor = !!actor && !!userId && !!userEmail && readAuthState().email === userEmail;
  const enabled = open && matchesActor;
  const [snapshot, setSnapshot] = React.useState<Snapshot | null>(null);
  const [attempt, retry] = React.useReducer((value: number) => value + 1, 0);

  const lifetime = React.useMemo(() => ({ active: false }), [enabled, identity, attempt]);
  React.useEffect(() => {
    setSnapshot(null);
    if (!enabled) return;
    lifetime.active = true;
    const controller = new AbortController();
    void getShareKeys(controller.signal).then(value => {
      if (!controller.signal.aborted && actor === shareConnectionActor()) setSnapshot({ identity, keys: value.filter(k =>
        !k.management && k.status === "active" && (shareId ? !k.shareIds.length || k.shareIds.includes(shareId) : !k.clientBound)) });
    }).catch(() => {
      if (!controller.signal.aborted && actor === shareConnectionActor()) setSnapshot({ identity, error: true });
    });
    return () => { lifetime.active = false; controller.abort(); };
  }, [enabled, identity, actor, lifetime, shareId]);

  const current = enabled && actor === shareConnectionActor() && snapshot?.identity === identity ? snapshot : null;
  return {
    actor: identity,
    shareId,
    keys: current?.keys ?? [],
    secret: current?.secret,
    setSecret: (secret: Secret | undefined) => {
      if (lifetime.active && actor === shareConnectionActor()) setSnapshot(prev => prev?.identity === identity ? { ...prev, secret } : prev);
    },
    error: !!current?.error,
    loading: enabled && !current,
    matchesActor,
    isCurrent: () => lifetime.active && actor === shareConnectionActor(),
    retry,
  };
}
