"use client";

import { isFinancialWrite, signedFinancialFetch } from "@/lib/financial-auth";

import type { AuthResult, SessionStatus } from "@/lib/types";
import { loginContextKey, sameLoginContext } from "@/lib/password-auth";

const AUTH_KEY = "tokenswitch_router_auth_v2";
const PROTOCOL_EPOCH = "namespace-flat-1";
const ACCESS_TOKEN_REFRESH_SKEW_MS = 10_000;
const AUTH_REFRESH_LOCK_NAME = "tokenswitch-router-auth-refresh-v2";
const AUTH_DEVICE_IDENTITY_LOCK_NAME = "tokenswitch-router-auth-device-identity-v1";
const FALLBACK_REFRESH_RECHECK_MS = 200;
const DASHBOARD_URL = "/v1/dashboard";
const SESSION_URL = "/v1/auth/session/me";
const SESSION_TIMEOUT_MS = 10_000;

let accessTokenRefresh: { token: string; promise: Promise<boolean | null> } | undefined;
let authDeviceIdentityInitialization: Promise<AuthDeviceIdentity> | null = null;
let loginRequests: { key: string; controller: AbortController } | undefined;

export type AuthState = {
  authDeviceId?: string | null;
  publicKey?: string | null;
  privateKey?: string | null;
  email?: string | null;
  loginEpoch?: string | null;
  accessToken?: string | null;
  refreshToken?: string | null;
  expiresAt?: string | null;
  refreshExpiresAt?: string | null;
};

export type AuthDeviceIdentity = {
  authDeviceId: string;
  publicKey: string;
  privateKey: string;
};

function isBrowser() {
  return typeof window !== "undefined" && typeof localStorage !== "undefined";
}

export function readAuthState(): AuthState {
  if (!isBrowser()) return {};
  try {
    return JSON.parse(localStorage.getItem(AUTH_KEY) || "{}") || {};
  } catch {
    return {};
  }
}

export function writeAuthState(state: AuthState) {
  if (!isBrowser()) return;
  localStorage.setItem(AUTH_KEY, JSON.stringify(state));
}

export function mergeAuthState(patch: AuthState) {
  const next = { ...readAuthState(), ...patch };
  writeAuthState(next);
  window.dispatchEvent(new CustomEvent("router-auth-changed", { detail: next }));
  return next;
}

export function clearSessionTokens({ preserveLoginEpoch = false }: { preserveLoginEpoch?: boolean } = {}) {
  const state = readAuthState();
  mergeAuthState({
    authDeviceId: state.authDeviceId || null,
    publicKey: state.publicKey || null,
    privateKey: state.privateKey || null,
    email: preserveLoginEpoch ? state.email : null,
    loginEpoch: preserveLoginEpoch ? state.loginEpoch : null,
    accessToken: null,
    refreshToken: null,
    expiresAt: null,
    refreshExpiresAt: null,
  });
}

function bytesToBase64(bytes: Uint8Array) {
  let binary = "";
  bytes.forEach((byte) => {
    binary += String.fromCharCode(byte);
  });
  return btoa(binary);
}

function base64ToBytes(value: string) {
  return Uint8Array.from(atob(value), (ch) => ch.charCodeAt(0));
}

function platformLabel() {
  const ua = navigator.userAgent || "";
  if (/Mac/i.test(ua)) return "web-macos";
  if (/Windows/i.test(ua)) return "web-windows";
  if (/Linux/i.test(ua)) return "web-linux";
  return "web";
}

async function generateAuthDeviceKeys() {
  const keyPair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const publicKey = bytesToBase64(new Uint8Array(await crypto.subtle.exportKey("raw", keyPair.publicKey)));
  const privateKey = bytesToBase64(new Uint8Array(await crypto.subtle.exportKey("pkcs8", keyPair.privateKey)));
  return { publicKey, privateKey };
}

async function importPrivateKey(privateKeyBase64: string) {
  return crypto.subtle.importKey("pkcs8", base64ToBytes(privateKeyBase64), { name: "Ed25519" }, false, ["sign"]);
}

async function signCanonicalPayload(
  privateKeyBase64: string,
  authDeviceId: string,
  action: string,
  payloadJson: string,
  timestampMs: number,
  nonce: string,
) {
  const body = `${PROTOCOL_EPOCH}\n${authDeviceId}\n${action}\n${payloadJson}\n${timestampMs}\n${nonce}`;
  const privateKey = await importPrivateKey(privateKeyBase64);
  return bytesToBase64(
    new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, new TextEncoder().encode(body))),
  );
}

async function registerAuthDeviceIdentity(publicKey: string, privateKey: string) {
  const platform = platformLabel();
  const appVersion = "router-dashboard-next";
  const kind = "browser";
  const instanceNonce = crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`;
  const timestampMs = Date.now();
  const registrationCanonical = `${PROTOCOL_EPOCH}\nregister_auth_device\n${publicKey}\n${kind}\n${platform}\n${appVersion}\n${instanceNonce}\n${timestampMs}`;
  const registrationSignature = bytesToBase64(
    new Uint8Array(
      await crypto.subtle.sign(
        "Ed25519",
        await importPrivateKey(privateKey),
        new TextEncoder().encode(registrationCanonical),
      ),
    ),
  );
  const response = await fetch("/v1/auth/devices/register", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      protocolEpoch: PROTOCOL_EPOCH,
      publicKey,
      kind,
      platform,
      appVersion,
      instanceNonce,
      timestampMs,
      signature: registrationSignature,
    }),
  });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data?.message || `auth device register failed (${response.status})`);
  return data.authDeviceId as string;
}

function authDeviceIdentityFromState(state: AuthState): AuthDeviceIdentity | null {
  if (state.authDeviceId && state.publicKey && state.privateKey) {
    return {
      authDeviceId: state.authDeviceId,
      publicKey: state.publicKey,
      privateKey: state.privateKey,
    };
  }
  return null;
}

async function createAuthDeviceIdentityIfMissing(): Promise<AuthDeviceIdentity> {
  const existing = authDeviceIdentityFromState(readAuthState());
  if (existing) return existing;

  const keys = await generateAuthDeviceKeys();
  const authDeviceId = await registerAuthDeviceIdentity(keys.publicKey, keys.privateKey);

  const identityCreatedElsewhere = authDeviceIdentityFromState(readAuthState());
  if (identityCreatedElsewhere) return identityCreatedElsewhere;

  const next = mergeAuthState({ authDeviceId, publicKey: keys.publicKey, privateKey: keys.privateKey });
  return {
    authDeviceId,
    publicKey: next.publicKey!,
    privateKey: next.privateKey!,
  };
}

async function initializeAuthDeviceIdentity(): Promise<AuthDeviceIdentity> {
  const lockManager = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!lockManager) return createAuthDeviceIdentityIfMissing();

  let lockCallbackStarted = false;
  try {
    return await lockManager.request(AUTH_DEVICE_IDENTITY_LOCK_NAME, async () => {
      lockCallbackStarted = true;
      return createAuthDeviceIdentityIfMissing();
    });
  } catch (error) {
    if (lockCallbackStarted) throw error;
    return createAuthDeviceIdentityIfMissing();
  }
}

export async function ensureAuthDeviceIdentity(): Promise<AuthDeviceIdentity> {
  const existing = authDeviceIdentityFromState(readAuthState());
  if (existing) return existing;
  if (authDeviceIdentityInitialization) return authDeviceIdentityInitialization;

  const pending = initializeAuthDeviceIdentity();
  authDeviceIdentityInitialization = pending;
  try {
    return await pending;
  } finally {
    if (authDeviceIdentityInitialization === pending) authDeviceIdentityInitialization = null;
  }
}

function shouldResetAuthDeviceIdentity(message: string) {
  return /auth device|public key|signature/i.test(message || "");
}

async function replaceAuthDeviceIdentity(
  expectedAuthDeviceId: string,
): Promise<AuthDeviceIdentity> {
  const replaceIfCurrent = async () => {
    const current = authDeviceIdentityFromState(readAuthState());
    if (current && current.authDeviceId !== expectedAuthDeviceId) return current;
    mergeAuthState({
      authDeviceId: null,
      publicKey: null,
      privateKey: null,
    });
    return createAuthDeviceIdentityIfMissing();
  };

  const lockManager = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!lockManager) return replaceIfCurrent();

  let lockCallbackStarted = false;
  try {
    return await lockManager.request(AUTH_DEVICE_IDENTITY_LOCK_NAME, async () => {
      lockCallbackStarted = true;
      return replaceIfCurrent();
    });
  } catch (error) {
    if (lockCallbackStarted) throw error;
    return replaceIfCurrent();
  }
}

async function signAuthPayloadWithIdentity(
  identity: AuthDeviceIdentity,
  action: string,
  payload: Record<string, unknown>,
) {
  const timestampMs = Date.now();
  const nonce = crypto.randomUUID ? crypto.randomUUID() : `${timestampMs}-${Math.random()}`;
  const payloadJson = JSON.stringify(payload);
  const signature = await signCanonicalPayload(
    identity.privateKey,
    identity.authDeviceId,
    action,
    payloadJson,
    timestampMs,
    nonce,
  );
  return {
    authDeviceId: identity.authDeviceId,
    timestampMs,
    nonce,
    signature,
  };
}

export async function signAuthPayload(action: string, payload: Record<string, unknown>) {
  const identity = await ensureAuthDeviceIdentity();
  return signAuthPayloadWithIdentity(identity, action, payload);
}

export function authBearerHeaders(): Record<string, string> {
  const state = readAuthState();
  return state.accessToken ? { Authorization: `Bearer ${state.accessToken}` } : {};
}

function accessTokenExpiresSoon(state: AuthState) {
  if (!state.accessToken || !state.refreshToken || !state.expiresAt) return false;
  const expiresAt = Date.parse(state.expiresAt);
  return Number.isFinite(expiresAt) && expiresAt <= Date.now() + ACCESS_TOKEN_REFRESH_SKEW_MS;
}

function accessTokenIsExpired(state: AuthState) {
  if (!state.accessToken || !state.expiresAt) return false;
  const expiresAt = Date.parse(state.expiresAt);
  return Number.isFinite(expiresAt) && expiresAt <= Date.now();
}

export function bearerTokenForRequest(state: AuthState) {
  if (!state.accessToken || accessTokenIsExpired(state)) return null;
  return state.accessToken;
}

function changedSessionResult(expected: AuthState, current = readAuthState()): boolean | null {
  const changed =
    !sameLoginContext(expected, current) ||
    current.accessToken !== expected.accessToken ||
    current.refreshToken !== expected.refreshToken;
  if (!changed) return null;
  return !!current.accessToken && !!current.refreshToken;
}

function waitForFallbackRefreshRecheck() {
  return new Promise<void>((resolve) => setTimeout(resolve, FALLBACK_REFRESH_RECHECK_MS));
}

async function handleUnauthorizedRefresh(state: AuthState, crossTabLockHeld: boolean) {
  if (!crossTabLockHeld) await waitForFallbackRefreshRecheck();
  const changedResult = changedSessionResult(state);
  if (changedResult !== null) return changedResult;
  // Server-side expiry/revocation is not an explicit logout intent. Keep the
  // context marker so an in-flight successful password change can accept its
  // replacement tokens; the server still validates every credential version.
  clearSessionTokens({ preserveLoginEpoch: true });
  return false;
}

async function refreshSessionWithState(state: AuthState, crossTabLockHeld: boolean) {
  if (!state.refreshToken) return false;

  const timeout = AbortSignal.timeout(SESSION_TIMEOUT_MS);
  // A background request can be the first to discover an outage. Hand the
  // retry to AuthProvider even if no session check was running.
  const unavailable = () => {
    const changed = changedSessionResult(state);
    if (changed !== null) return changed;
    window.dispatchEvent(new CustomEvent("router-auth-refresh-failed", { detail: timeout.aborted }));
    return null;
  };
  let data;
  try {
    const response = await fetch("/v1/auth/session/refresh", {
      method: "POST",
      signal: timeout,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ refreshToken: state.refreshToken }),
    });
    if (response.status === 401) return handleUnauthorizedRefresh(state, crossTabLockHeld);
    if (!response.ok) return unavailable();
    data = await response.json();
  } catch {
    return unavailable();
  }

  const changedResult = changedSessionResult(state);
  if (changedResult !== null) return changedResult;
  if (
    !data || !data.accessToken || !data.refreshToken ||
    typeof data.accessToken !== "string" || typeof data.refreshToken !== "string" ||
    typeof data.expiresAt !== "string" ||
    typeof data.refreshExpiresAt !== "string"
  ) {
    return unavailable();
  }
  mergeAuthState({
    accessToken: data.accessToken,
    refreshToken: data.refreshToken,
    expiresAt: data.expiresAt,
    refreshExpiresAt: data.refreshExpiresAt,
  });
  return true;
}

async function performAccessTokenRefresh() {
  const requestedState = readAuthState();
  if (!requestedState.refreshToken) return false;

  const lockManager = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!lockManager) return refreshSessionWithState(requestedState, false);

  try {
    return await lockManager.request(AUTH_REFRESH_LOCK_NAME, async () => {
      const lockedState = readAuthState();
      const changedResult = changedSessionResult(requestedState, lockedState);
      if (changedResult !== null) return changedResult;
      return refreshSessionWithState(lockedState, true);
    });
  } catch {
    const fallbackState = readAuthState();
    const changedResult = changedSessionResult(requestedState, fallbackState);
    if (changedResult !== null) return changedResult;
    return refreshSessionWithState(fallbackState, false);
  }
}

/** null means the server couldn't confirm renewal. Keep the credentials for retry. */
export async function refreshAccessToken() {
  const token = readAuthState().refreshToken;
  if (!token) return false;
  if (accessTokenRefresh?.token === token) return accessTokenRefresh.promise;
  const pending = performAccessTokenRefresh();
  accessTokenRefresh = { token, promise: pending };
  try {
    return await pending;
  } finally {
    if (accessTokenRefresh?.promise === pending) accessTokenRefresh = undefined;
  }
}

function requestWithAccessToken(input: RequestInfo | URL, init: RequestInit, accessToken?: string | null) {
  const headers = new Headers(init.headers || (input instanceof Request ? input.headers : {}));
  if (accessToken) headers.set("Authorization", `Bearer ${accessToken}`);
  if (accessToken && isFinancialWrite(input, init)) {
    const context = readAuthState();
    const device = authDeviceIdentityFromState(context);
    if (!device) throw new AuthError("Sign in on this device to authorize financial operations.", "financial_device_missing");
    return signedFinancialFetch(input, { ...init, headers }, accessToken, device, () => checkLoginContext(context));
  }
  return fetch(input, { ...init, headers });
}

function checkLoginContext(expected: AuthState | undefined, current = readAuthState()) {
  if (expected && !sameLoginContext(expected, current)) {
    throw new AuthError("Your sign-in session changed. Sign in again.", "password_session_changed");
  }
}

export function callerAbortError() {
  return typeof DOMException === "undefined"
    ? new Error("request aborted")
    : new DOMException("request aborted", "AbortError");
}

export function waitForCaller<T>(promise: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (!signal) return promise;
  if (signal.aborted) return Promise.reject(callerAbortError());
  return new Promise<T>((resolve, reject) => {
    const abort = () => reject(callerAbortError());
    signal.addEventListener("abort", abort, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
  });
}

/** Called by the root AuthProvider on local and cross-tab auth changes.
 * Aborting fetch also cancels response bodies still being read or streamed. */
export function syncLoginRequests(state: AuthState) {
  const key = loginContextKey(state);
  if (typeof window !== "undefined" && window.__routerCatalogPreload?.[DASHBOARD_URL]) {
    const token = window.__routerCatalogPreloadAuth?.[DASHBOARD_URL];
    if (token !== (state.accessToken || "") || (loginRequests && loginRequests.key !== key)) {
      discardCatalogPreload(DASHBOARD_URL);
    }
  }
  if (loginRequests?.key === key) return;
  const previous = loginRequests;
  loginRequests = { key, controller: new AbortController() };
  previous?.controller.abort();
}

type CatalogSnapshot = {
  status: number;
  headers: Headers;
  body: ArrayBuffer;
  completedAt?: number;
  email?: string | null;
  loginEpoch?: string | null;
};
type CatalogPreload = Promise<CatalogSnapshot | void>;
declare global {
  interface Window {
    __routerCatalogPreload?: Record<string, CatalogPreload>;
    __routerCatalogPreloadAuth?: Record<string, string>;
  }
}

function discardCatalogPreload(url: string) {
  if (typeof window === "undefined") return;
  delete window.__routerCatalogPreload?.[url];
  delete window.__routerCatalogPreloadAuth?.[url];
}

function matchesDashboardToken(token: string, state: AuthState) {
  if (token === "") return !state.accessToken && !state.refreshToken && !state.email;
  return token === bearerTokenForRequest(state) && !accessTokenExpiresSoon(state);
}

function consumeCatalogPreload(input: RequestInfo | URL, init: RequestInit) {
  if (typeof window === "undefined" || (init.method && init.method.toUpperCase() !== "GET")) return null;
  const url = typeof input === "string" ? input : input instanceof URL ? input.pathname + input.search : input.url;
  if (!url.startsWith("/v1/")) return null;
  const pending = window.__routerCatalogPreload?.[url];
  if (!pending) return null;
  // Only an explicit empty token marks a cookie-free guest dashboard.
  const token = window.__routerCatalogPreloadAuth?.[url] ?? (url === DASHBOARD_URL ? null : "");
  discardCatalogPreload(url);
  if (token !== (readAuthState().accessToken || "")) return null;
  return { url, token, pending };
}

function preloadResponse(snapshot: CatalogSnapshot | void) {
  if (!snapshot) throw new Error("catalog preload failed");
  const headers = new Headers();
  snapshot.headers.forEach((value, key) => {
    if (!["content-encoding", "content-length", "transfer-encoding"].includes(key.toLowerCase())) headers.set(key, value);
  });
  return new Response(snapshot.body, { status: snapshot.status, headers });
}

export function authFetch(input: RequestInfo | URL, init: RequestInit = {}, expectedContext?: AuthState) {
  const preloaded = consumeCatalogPreload(input, init);
  if (preloaded && preloaded.url !== DASHBOARD_URL) {
    return preloaded.pending.then(preloadResponse).catch(() => fetchForLogin(input, init, expectedContext, refreshAccessToken));
  }
  return fetchForLogin(input, init, expectedContext, refreshAccessToken, preloaded);
}

async function fetchForLogin(
  input: RequestInfo | URL, init: RequestInit, expectedContext: AuthState | undefined,
  refresh: () => Promise<boolean | null>,
  dashboard?: ReturnType<typeof consumeCatalogPreload>,
) {
  let state = readAuthState();
  // A new account must never inherit a request, even on the ordinary 401
  // retry path. Rotation within a login keeps the same epoch.
  const context = expectedContext ?? state;
  const requestSignal = () => {
    checkLoginContext(context);
    // Storage can change before this tab receives the corresponding event.
    // Its old UI must not submit work as the new user during that interval.
    if (loginRequests && loginRequests.key !== loginContextKey(context)) {
      throw new DOMException("Sign-in changed", "AbortError");
    }
    const active = loginRequests?.controller.signal;
    const caller = init.signal || (input instanceof Request ? input.signal : undefined);
    return active && caller ? AbortSignal.any([active, caller]) : active || caller;
  };
  const send = async (token: string | null) => {
    let signal = requestSignal();
    // Start the /me deadline after any renewal, including on a 401 retry.
    if (input === SESSION_URL) {
      const timeout = AbortSignal.timeout(SESSION_TIMEOUT_MS);
      signal = signal ? AbortSignal.any([signal, timeout]) : timeout;
    }
    const result = await requestWithAccessToken(input, signal ? { ...init, signal } : init, token);
    const current = readAuthState();
    // Discard late responses before any private data reaches the new account.
    if (result.status !== 401 && (!sameLoginContext(context, current) || (context.accessToken && !current.accessToken))) {
      throw new DOMException("Sign-in changed", "AbortError");
    }
    checkLoginContext(context, current);
    return result;
  };
  checkLoginContext(context, state);
  if (dashboard && matchesDashboardToken(dashboard.token, state)) {
    // The HTML fetch started before AuthProvider. Bind its wait to the same
    // login and caller as an ordinary request, then re-read storage on wakeup.
    const signal = requestSignal();
    const snapshot = await waitForCaller(dashboard.pending, signal).catch(() => undefined);
    signal?.throwIfAborted();
    state = readAuthState();
    checkLoginContext(context, state);
    const age = Date.now() - (snapshot?.completedAt ?? NaN);
    if (
      snapshot?.status === 200 && age >= 0 && age <= 15_000 &&
      (snapshot.loginEpoch ?? "") === (state.loginEpoch ?? "") &&
      (snapshot.email ?? "") === (state.email ?? "") &&
      matchesDashboardToken(dashboard.token, state)
    ) {
      return preloadResponse(snapshot);
    }
  }
  if (accessTokenExpiresSoon(state)) {
    const renewed = await refresh();
    state = readAuthState();
    checkLoginContext(context, state);
    if (renewed === null && !bearerTokenForRequest(state)) return new Response(null, { status: 503 });
  }

  const attemptedAccessToken = bearerTokenForRequest(state);
  if (context.accessToken && !attemptedAccessToken) {
    // An expired Bearer must not silently fall back to a newly issued cookie.
    return new Response(null, { status: 401 });
  }
  const response = await send(attemptedAccessToken);
  if (response.status !== 401) return response;

  checkLoginContext(context);
  let currentAccessToken = bearerTokenForRequest(readAuthState());
  if (currentAccessToken && currentAccessToken !== attemptedAccessToken) {
    return send(currentAccessToken);
  }

  const refreshed = await refresh();
  checkLoginContext(context);
  if (refreshed === null) return new Response(null, { status: 503 });
  if (refreshed) {
    currentAccessToken = bearerTokenForRequest(readAuthState());
    if (currentAccessToken) return send(currentAccessToken);
  }

  // Another tab may have completed token rotation while this tab's refresh was rejected.
  currentAccessToken = bearerTokenForRequest(readAuthState());
  if (currentAccessToken && currentAccessToken !== attemptedAccessToken) {
    return send(currentAccessToken);
  }
  return response;
}

export async function sessionStatus(): Promise<SessionStatus> {
  const started = readAuthState();
  const read = async () => {
    const response = await authFetch(SESSION_URL, { cache: "no-store" }, started);
    const session: SessionStatus | null = response.ok ? await response.json() : null;
    const current = readAuthState();
    checkLoginContext(started, current);
    if (typeof session?.authenticated !== "boolean" &&
        (current.refreshToken || (current.accessToken && response.status !== 401))) {
      throw new AuthError("Session unavailable");
    }
    if (session?.authenticated && started.accessToken && !current.accessToken) throw callerAbortError();
    return session ?? { authenticated: false, isAdmin: false };
  };
  let session = await read();
  // /me can also report a rejected Bearer as a successful anonymous read.
  // Only a rejected renewal can end a renewable login.
  if (session.authenticated === false && started.refreshToken && started.accessToken === readAuthState().accessToken) {
    if (await refreshAccessToken()) session = await read();
  }
  const current = readAuthState();
  checkLoginContext(started, current);
  if (!session.authenticated && current.refreshToken) throw new AuthError("Session unavailable");
  if (session.authenticated && !current.accessToken) discardCatalogPreload(DASHBOARD_URL);
  return session;
}

export async function logoutSession() {
  const started = readAuthState();
  await accountWrite(started, async () => {
    const response = await fetch("/v1/auth/session/logout", {
      method: "POST", headers: authBearerHeaders(),
    });
    if (!response.ok) throw new AuthError("Sign-out failed");
    checkLoginContext(started);
    clearSessionTokens();
  });
}

async function requestEmailCodeWithIdentity(
  email: string,
  identity: AuthDeviceIdentity,
) {
  const signed = await signAuthPayloadWithIdentity(identity, "auth_request_code", { email, purpose: "login" });
  const response = await fetch("/v1/auth/email/request-code", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ email, ...signed }),
  });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new AuthError(
    data?.message || `request code failed (${response.status})`, data?.code, data?.details,
  );
  return {
    ...(data as { maskedDestination: string }),
    identity,
  };
}

export async function requestEmailCode(email: string) {
  let identity = await ensureAuthDeviceIdentity();
  try {
    return await requestEmailCodeWithIdentity(email, identity);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (!shouldResetAuthDeviceIdentity(message)) throw error;
    identity = await replaceAuthDeviceIdentity(identity.authDeviceId);
    return requestEmailCodeWithIdentity(email, identity);
  }
}

export type BrowserAccount = {
  id: string;
  email: string;
  active: boolean;
  expired: boolean;
};

export type BrowserAccounts = { revision: string; accounts: BrowserAccount[] };

export const BROWSER_ACCOUNT_LIMIT = 10;
const accountsPath = "/v1/auth/accounts";

// Signed operations use the same device and cross-tab lock as session refresh.
// A server revision also fences other tabs in browsers without Web Locks.
async function accountWrite<T>(started: AuthState, run: () => Promise<T>) {
  const guarded = () => {
    checkLoginContext(started);
    return run();
  };
  return typeof navigator !== "undefined" && navigator.locks
    ? navigator.locks.request(AUTH_REFRESH_LOCK_NAME, guarded)
    : guarded();
}

async function accountHeaders(
  identity: AuthDeviceIdentity,
  action: "list" | "login" | "switch" | "remove" | "logout_all",
  revision = "",
  target = "",
) {
  const signed = await signAuthPayloadWithIdentity(identity, "auth_accounts_" + action, { revision, target });
  return { "x-router-account-proof": JSON.stringify({ ...signed, revision }) };
}

async function accountResult(response: Response) {
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new AuthError(data.message || "Account request failed", data.code);
  return data;
}

export async function getBrowserAccounts(
  identity = authDeviceIdentityFromState(readAuthState()),
): Promise<BrowserAccounts> {
  if (!identity) return { revision: "", accounts: [] };
  const started = readAuthState();
  const response = await fetch(accountsPath, {
    cache: "no-store", mode: "same-origin", headers: await accountHeaders(identity, "list"),
  });
  const data = await accountResult(response);
  checkLoginContext(started);
  return Array.isArray(data.accounts) && typeof data.revision === "string"
    ? data : { revision: "", accounts: [] };
}

async function interactiveLogin(
  path: string, body: object, email: string, identity: AuthDeviceIdentity, started: AuthState,
) {
  // Migrate the current single-account login with a live Bearer. Refresh uses
  // the same cross-tab lock, so finish it before entering accountWrite.
  if (accessTokenExpiresSoon(started)) await refreshAccessToken();
  return accountWrite(started, async () => {
    const { revision, accounts } = await getBrowserAccounts(identity);
    const target = email.trim().toLowerCase();
    if (accounts.length >= BROWSER_ACCOUNT_LIMIT && !accounts.some(account => account.email === target)) {
      throw new AuthError("Browser account limit reached", "account_limit");
    }
    const proof = await accountHeaders(identity, "login", revision, target);
    checkLoginContext(started);
    const response = await fetch(path, {
      method: "POST", mode: "same-origin",
      headers: { "Content-Type": "application/json", ...authBearerHeaders(), ...proof },
      body: JSON.stringify(body),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new AuthError(data.message || "Login failed",
      data.code || (response.status === 429 && "password" in body ? "password_rate_limited" : undefined),
      data.details);
    return acceptAuthResult(data, identity, started);
  });
}

export async function switchBrowserAccount(account: BrowserAccount, revision: string) {
  const started = readAuthState();
  return accountWrite(started, async () => {
    const identity = await ensureAuthDeviceIdentity();
    const headers = await accountHeaders(identity, "switch", revision, account.id);
    checkLoginContext(started);
    const result: AuthResult = await accountResult(await fetch(accountsPath + "/switch", {
      method: "POST", mode: "same-origin", headers: { ...headers, "Content-Type": "application/json" },
      body: JSON.stringify({ id: account.id }),
    }));
    if (result.user?.id !== account.id) throw new AuthError("Unexpected account response", "accounts_changed");
    return acceptAuthResult(result, identity, started);
  });
}

export async function forgetBrowserAccount(list: BrowserAccounts, account?: BrowserAccount): Promise<BrowserAccounts> {
  const started = readAuthState();
  if (account && list.accounts.find(item => item.id === account.id)?.active !== account.active) {
    throw new AuthError("The browser accounts changed", "accounts_changed");
  }
  return accountWrite(started, async () => {
    const identity = await ensureAuthDeviceIdentity();
    const headers = await accountHeaders(identity, account ? "remove" : "logout_all", list.revision, account?.id);
    checkLoginContext(started);
    const path = account ? "/" + encodeURIComponent(account.id) : "/logout-all";
    const next: BrowserAccounts = await accountResult(await fetch(accountsPath + path, {
      method: account ? "DELETE" : "POST", mode: "same-origin", headers,
    }));
    checkLoginContext(started);
    if (!account || account.active) clearSessionTokens();
    if ((account && !account.active) || !started.accessToken) {
      // Inactive removal and signing out all from the signed-out chooser can
      // leave AUTH_KEY unchanged. Notify other tabs without sending identities.
      localStorage.setItem("tokenswitch_router_accounts_changed", crypto.randomUUID());
    }
    return next;
  });
}

export async function verifyEmailCode(email: string, code: string, identity: AuthDeviceIdentity): Promise<AuthResult> {
  const started = readAuthState();
  return interactiveLogin("/v1/auth/email/verify-code",
    { email, code, authDeviceId: identity.authDeviceId }, email, identity, started);
}

export class AuthError extends Error {
  constructor(
    message: string,
    public readonly code?: string,
    public readonly details?: { retryAfterSeconds?: number },
  ) { super(message); }
}

function acceptAuthResult(data: AuthResult, identity: AuthDeviceIdentity | undefined, started: AuthState) {
  checkLoginContext(started);
  mergeAuthState({
    ...(identity || {}), email: data.user.email,
    loginEpoch: crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`,
    accessToken: data.accessToken, refreshToken: data.refreshToken,
    expiresAt: data.expiresAt, refreshExpiresAt: data.refreshExpiresAt,
  });
  return data;
}

async function loginWithPasswordIdentity(email: string, password: string, identity: AuthDeviceIdentity, started: AuthState): Promise<AuthResult> {
  checkLoginContext(started);
  const signed = await signAuthPayloadWithIdentity(identity, "auth_password_login", { email, password });
  checkLoginContext(started);
  return interactiveLogin("/v1/auth/password/login",
    { email, password, ...signed }, email, identity, started);
}

export async function loginWithPassword(email: string, password: string): Promise<AuthResult> {
  const started = readAuthState();
  let identity = await ensureAuthDeviceIdentity();
  try {
    return await loginWithPasswordIdentity(email, password, identity, started);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (!(error instanceof AuthError) || error.code || !shouldResetAuthDeviceIdentity(message)) throw error;
    checkLoginContext(started);
    identity = await replaceAuthDeviceIdentity(identity.authDeviceId);
    return loginWithPasswordIdentity(email, password, identity, started);
  }
}

type PasswordProof =
  | { currentPassword: string; emailCode?: never; authDeviceId?: never }
  | { emailCode: string; authDeviceId: string; currentPassword?: never };

export async function updateLoginPassword(newPassword: string, expectedVersion: number, proof?: PasswordProof): Promise<AuthResult> {
  const started = readAuthState();
  return accountWrite(started, async () => {
    // The response replaces the session cookie. Serialize it with account
    // changes, refreshing inside the lock without trying to acquire it twice.
    const response = await fetchForLogin("/v1/auth/password", {
      method: "PUT", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ newPassword, expectedVersion, ...proof }),
    }, started, () => refreshSessionWithState(readAuthState(), typeof navigator !== "undefined" && !!navigator.locks));
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new AuthError(data.message || "Password update failed", data.code || (response.status === 429 ? "password_rate_limited" : undefined), data.details);
    return acceptAuthResult(data, undefined, started);
  });
}
