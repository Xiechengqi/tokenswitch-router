import assert from "node:assert/strict";
import test from "node:test";
import { bindVisibleInterval } from "./visible-interval";
import { clearDashboardGetCache, getDashboard } from "./api";
import { authFetch, readAuthState, sessionStatus, syncLoginRequests, type AuthState } from "./auth";
import type { DashboardResponse } from "./types";

const authKey = "tokenswitch_router_auth_v2";

test("a hidden dashboard tab does not poll until it is visible again", () => {
  let visibility = "visible";
  const listeners = new Set<() => void>();
  let intervals = 0;
  const previousWindow = globalThis.window;
  const previousDocument = globalThis.document;
  Object.assign(globalThis, {
    window: {
      setInterval() {
        intervals += 1;
        return intervals;
      },
      clearInterval() {},
    },
    document: {
      get visibilityState() {
        return visibility;
      },
      addEventListener(_name: string, listener: () => void) {
        listeners.add(listener);
      },
      removeEventListener(_name: string, listener: () => void) {
        listeners.delete(listener);
      },
    },
  });
  try {
    let ticks = 0;
    const stop = bindVisibleInterval(() => {
      ticks += 1;
    }, 5000);
    assert.equal(ticks, 1);
    assert.equal(intervals, 1);
    visibility = "hidden";
    listeners.forEach((listener) => listener());
    assert.equal(ticks, 1);
    visibility = "visible";
    listeners.forEach((listener) => listener());
    assert.equal(ticks, 2);
    stop();
    visibility = "hidden";
    listeners.forEach((listener) => listener());
    visibility = "visible";
    listeners.forEach((listener) => listener());
    assert.equal(ticks, 2);
  } finally {
    if (previousWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else Object.assign(globalThis, { window: previousWindow });
    if (previousDocument === undefined) delete (globalThis as { document?: unknown }).document;
    else Object.assign(globalThis, { document: previousDocument });
  }
});

test("dashboard 304 reuses the body and refreshes generatedAt", async () => {
  clearDashboardGetCache();
  const previousWindow = globalThis.window;
  const previousStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const previousFetch = globalThis.fetch;
  const values = new Map([[authKey, JSON.stringify({
    email: "owner@example.test",
    loginEpoch: "epoch-1",
    accessToken: "access",
    refreshToken: "refresh",
    expiresAt: "2099-01-01T00:00:00Z",
  })]]);
  Object.defineProperty(globalThis, "window", { configurable: true, value: new EventTarget() });
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: (name: string) => values.get(name) ?? null },
  });
  const body = {
    generatedAt: "2026-11-22T00:00:00Z",
    stats: { clients: 1, activeShares: 0, totalActiveRequests: 0 },
  } as DashboardResponse;
  try {
    globalThis.fetch = async () => Response.json(body, { headers: { etag: "\"dash-1\"" } });
    assert.equal((await getDashboard()).generatedAt, "2026-11-22T00:00:00Z");
    globalThis.fetch = async (_url, options) => {
      assert.equal(new Headers(options?.headers).get("If-None-Match"), "\"dash-1\"");
      return new Response(null, { status: 304, headers: { etag: "\"dash-1\"" } });
    };
    const refreshed = await getDashboard();
    assert.notEqual(refreshed.generatedAt, "2026-11-22T00:00:00Z");
    assert.equal(Date.now() - Date.parse(refreshed.generatedAt) < 5_000, true);
    assert.equal(refreshed.stats.clients, 1);
  } finally {
    clearDashboardGetCache();
    globalThis.fetch = previousFetch;
    if (previousStorage) Object.defineProperty(globalThis, "localStorage", previousStorage);
    else Reflect.deleteProperty(globalThis, "localStorage");
    if (previousWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else Object.assign(globalThis, { window: previousWindow });
  }
});

const home = "/v1/dashboard";
const owner = {
  email: "owner@example.test", loginEpoch: "one", accessToken: "owner-access",
  refreshToken: "owner-refresh", expiresAt: "2099-01-01T00:00:00Z",
};
const buyer = { ...owner, email: "buyer@example.test", loginEpoch: "two", accessToken: "buyer-access" };

function snapshot(status = 200, completedAt = Date.now(), { email, loginEpoch }: AuthState = owner) {
  return {
    status, completedAt, email, loginEpoch,
    headers: new Headers({ etag: 'W/"dash-gzip"', "content-encoding": "gzip" }),
    body: new TextEncoder().encode(JSON.stringify({ generatedAt: "early", stats: { clients: 7 } })).buffer,
  };
}

function preload(pending: Promise<ReturnType<typeof snapshot> | void>, token = owner.accessToken) {
  window.__routerCatalogPreload = { [home]: pending };
  window.__routerCatalogPreloadAuth = { [home]: token };
}

function preloadGuest() {
  preload(Promise.resolve(snapshot(200, Date.now(), {})), "");
}

async function verifySession(authenticated: boolean) {
  const dashboardFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    assert.equal(url, "/v1/auth/session/me");
    assert.equal(new Headers(init?.headers).has("authorization"), false);
    return Response.json({ authenticated, isAdmin: false });
  };
  assert.equal((await sessionStatus()).authenticated, authenticated);
  globalThis.fetch = dashboardFetch;
}

function assertConsumed() {
  assert.equal(window.__routerCatalogPreload?.[home], undefined);
  assert.equal(window.__routerCatalogPreloadAuth?.[home], undefined);
}

async function withDashboard(run: (requests: Headers[], login: (state: AuthState, notify?: boolean) => void) => Promise<void>) {
  const originals = new Map(["window", "localStorage", "fetch"].map(name => [name, Object.getOwnPropertyDescriptor(globalThis, name)]));
  const storage = new Map<string, string>();
  const requests: Headers[] = [];
  Object.defineProperty(globalThis, "window", { configurable: true, value: new EventTarget() });
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true, value: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
    },
  });
  const login = (state: AuthState, notify = true) => {
    storage.set(authKey, JSON.stringify(state));
    if (notify) syncLoginRequests(state);
  };
  login(owner);
  clearDashboardGetCache();
  globalThis.fetch = async (url, init) => {
    assert.equal(url, home);
    requests.push(new Headers(init?.headers));
    return Response.json({ generatedAt: "regular" });
  };
  try {
    await run(requests, login);
  } finally {
    clearDashboardGetCache();
    for (const [name, descriptor] of originals) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else Reflect.deleteProperty(globalThis, name);
    }
  }
}

test("dashboard waits for one preload, then revalidates its decoded body and weak gzip ETag", async () => {
  await withDashboard(async (requests) => {
    const pending = Promise.withResolvers<ReturnType<typeof snapshot>>();
    preload(pending.promise);
    syncLoginRequests(owner);
    const first = getDashboard();
    assertConsumed();
    await Promise.resolve();
    assert.equal(requests.length, 0);
    pending.resolve(snapshot());
    assert.equal((await first).generatedAt, "early");
    assert.equal(requests.length, 0);
    globalThis.fetch = async (url, init) => {
      assert.equal(url, home);
      assert.equal(new Headers(init?.headers).get("if-none-match"), 'W/"dash-gzip"');
      return new Response(null, { status: 304 });
    };
    assert.equal((await getDashboard()).stats.clients, 7);
  });
});

test("a guest uses the dashboard preload once and keeps its ETag for the next poll", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    preloadGuest();
    syncLoginRequests({});
    await verifySession(false);
    assert.equal((await getDashboard()).generatedAt, "early");
    assertConsumed();
    assert.equal(requests.length, 0);
    await getDashboard();
    assert.equal(requests.length, 1);
    assert.equal(requests[0].get("if-none-match"), 'W/"dash-gzip"');
  });
});

test("writing the first device identity keeps a guest dashboard preload", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    preloadGuest();
    login({ authDeviceId: "device", publicKey: "public", privateKey: "private", email: null, loginEpoch: "" });
    assert.equal((await getDashboard()).generatedAt, "early");
    assertConsumed();
    assert.equal(requests.length, 0);
  });
});

test("signing in discards a guest preload and fetches the dashboard with the new Bearer", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    preloadGuest();
    login(buyer);
    assertConsumed();
    assert.equal((await getDashboard()).generatedAt, "regular");
    assert.equal(requests.length, 1);
    assert.equal(requests[0].get("authorization"), "Bearer buyer-access");
  });
});

test("a cookie-only session discards the guest preload before session verification returns", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    preloadGuest();
    await verifySession(true);
    assertConsumed();
    assert.equal((await getDashboard()).generatedAt, "regular");
    assert.equal(requests.length, 1);
    assert.equal(requests[0].has("authorization"), false);
  });
});

test("a guest preload needs an explicitly empty token record", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    preloadGuest();
    delete window.__routerCatalogPreloadAuth?.[home];
    assert.equal((await getDashboard()).generatedAt, "regular");
    assertConsumed();
    assert.equal(requests.length, 1);
  });
});

for (const field of ["email", "refreshToken"] as const) {
  test(`a local ${field} alone prevents using a guest dashboard preload`, async () => {
    await withDashboard(async (requests, login) => {
      login({});
      preloadGuest();
      login({ [field]: owner[field] });
      assert.equal((await getDashboard()).generatedAt, "regular");
      assertConsumed();
      assert.equal(requests.length, 1);
    });
  });
}

test("a refresh token appearing while waiting invalidates a guest preload even with the same epoch", async () => {
  await withDashboard(async (requests, login) => {
    const guest = { loginEpoch: "unchanged" };
    login(guest);
    const pending = Promise.withResolvers<ReturnType<typeof snapshot>>();
    preload(pending.promise, "");
    const first = getDashboard();
    assert.equal(requests.length, 0);
    login({ ...guest, refreshToken: owner.refreshToken });
    pending.resolve(snapshot(200, Date.now(), guest));
    assert.equal((await first).generatedAt, "regular");
    assertConsumed();
    assert.equal(requests.length, 1);
  });
});

for (const [reason, supply] of [
  ["changed token", () => preload(Promise.resolve(snapshot()), "old-token")],
  ["missing token", () => preload(Promise.resolve(snapshot()), "")],
  ["changed epoch", () => preload(Promise.resolve({ ...snapshot(), loginEpoch: "old" }))],
  ["401", () => preload(Promise.resolve(snapshot(401)))],
  ["500", () => preload(Promise.resolve(snapshot(500)))],
  ["network error", () => preload(Promise.reject(new TypeError("offline")))],
  ["timeout", () => preload(Promise.resolve())],
  ["older than 15 seconds", () => preload(Promise.resolve(snapshot(200, Date.now() - 15_001)))],
] as const) {
  test(`dashboard discards a preload on ${reason} and fetches once`, async () => {
    await withDashboard(async (requests) => {
      supply();
      assert.equal((await getDashboard()).generatedAt, "regular");
      assertConsumed();
      assert.equal(requests.length, 1);
      assert.equal(requests[0].get("authorization"), "Bearer owner-access");
    });
  });
}

test("a dashboard preload 401 leaves refresh to the ordinary authenticated request", async () => {
  await withDashboard(async () => {
    preload(Promise.resolve(snapshot(401)));
    const calls: string[] = [];
    globalThis.fetch = async (url, init) => {
      calls.push(String(url));
      if (url === "/v1/auth/session/refresh") {
        return Response.json({ ...owner, accessToken: "renewed", refreshExpiresAt: owner.expiresAt });
      }
      if (calls.length === 1) return new Response(null, { status: 401 });
      assert.equal(new Headers(init?.headers).get("authorization"), "Bearer renewed");
      return Response.json({ generatedAt: "renewed" });
    };
    assert.equal((await getDashboard()).generatedAt, "renewed");
    assert.deepEqual(calls, [home, "/v1/auth/session/refresh", home]);
  });
});

test("a token rotation during the wait retries with the current Bearer", async () => {
  await withDashboard(async (requests, login) => {
    const pending = Promise.withResolvers<ReturnType<typeof snapshot>>();
    preload(pending.promise);
    const first = getDashboard();
    login({ ...owner, accessToken: "rotated" });
    pending.resolve(snapshot());
    assert.equal((await first).generatedAt, "regular");
    assert.equal(requests.length, 1);
    assert.equal(requests[0].get("authorization"), "Bearer rotated");
  });
});

for (const [name, next] of [["account switch", buyer], ["logout", {}], ["new login", { ...owner, loginEpoch: "new" }]] as const) {
  test(`${name} clears unused dashboard data and cancels a pending preload`, async () => {
    await withDashboard(async (requests, login) => {
      preload(Promise.resolve(snapshot()));
      login(next);
      assertConsumed();
      login(owner);
      const pending = Promise.withResolvers<ReturnType<typeof snapshot>>();
      preload(pending.promise);
      const first = getDashboard();
      login(next);
      pending.resolve(snapshot());
      await assert.rejects(first, { name: "AbortError" });
      assert.equal(requests.length, 0);
      assert.equal((await getDashboard()).generatedAt, "regular");
      assert.equal(requests[0].get("if-none-match"), null);
    });
  });
}

test("an auth change before the storage event cannot hand the old dashboard to the next login", async () => {
  await withDashboard(async (requests, login) => {
    preload(Promise.resolve(snapshot()));
    const first = authFetch(home, {}, readAuthState());
    login(buyer, false);
    await assert.rejects(first);
    assert.equal(requests.length, 0);
    login(buyer);
    assert.equal((await getDashboard()).generatedAt, "regular");
  });
});

test("an account switch during JSON parsing cannot update the dashboard cache", async () => {
  await withDashboard(async (_requests, login) => {
    globalThis.fetch = async () => {
      const response = Response.json({}, { headers: { etag: '"owner"' } });
      response.json = async () => {
        login(buyer, false);
        return { generatedAt: "owner" };
      };
      return response;
    };
    await assert.rejects(getDashboard(), { name: "AbortError" });
    login(buyer);
    globalThis.fetch = async (_url, init) => {
      assert.equal(new Headers(init?.headers).get("authorization"), "Bearer buyer-access");
      assert.equal(new Headers(init?.headers).get("if-none-match"), null);
      return Response.json({ generatedAt: "buyer" });
    };
    assert.equal((await getDashboard()).generatedAt, "buyer");
  });
});

test("an aborted dashboard caller never falls back or caches a late preload", async () => {
  await withDashboard(async (requests) => {
    for (const alreadyAborted of [false, true]) {
      const controller = new AbortController();
      const pending = Promise.withResolvers<ReturnType<typeof snapshot>>();
      preload(pending.promise);
      if (alreadyAborted) controller.abort();
      const first = getDashboard(controller.signal);
      controller.abort();
      await assert.rejects(first, { name: "AbortError" });
      pending.resolve(snapshot());
      assertConsumed();
    }
    assert.equal(requests.length, 0);
    assert.equal((await getDashboard()).generatedAt, "regular");
    assert.equal(requests[0].get("if-none-match"), null);
  });
});

test("aborting while parsing a dashboard body also prevents a cache write", async () => {
  await withDashboard(async () => {
    const controller = new AbortController();
    globalThis.fetch = async () => {
      const response = Response.json({}, { headers: { etag: '"late"' } });
      response.json = async () => {
        controller.abort();
        return { generatedAt: "late" };
      };
      return response;
    };
    await assert.rejects(getDashboard(controller.signal), { name: "AbortError" });
    globalThis.fetch = async (_input, init) => {
      assert.equal(new Headers(init?.headers).get("if-none-match"), null);
      return Response.json({ generatedAt: "regular" });
    };
    assert.equal((await getDashboard()).generatedAt, "regular");
  });
});

test("public market preloads still work without a Bearer or dashboard timing metadata", async () => {
  await withDashboard(async (requests, login) => {
    login({});
    const url = "/v1/share-daily/catalog";
    const { headers, body } = snapshot();
    window.__routerCatalogPreload = { [url]: Promise.resolve({ status: 200, headers, body }) };
    window.__routerCatalogPreloadAuth = { [url]: "" };
    const response = await authFetch(url);
    assert.equal(response.headers.get("content-encoding"), null);
    assert.equal((await response.json()).generatedAt, "early");
    assert.equal(requests.length, 0);
  });
});

const dashboardPatch = {
  base: "dash", generatedAt: "patched", set: { stats: { clients: 8 } }, unset: [], lists: {},
};
const patchHeaders = { etag: '"next-gzip"', "X-Dashboard-Patch": "1" };

test("dashboard negotiates a patch after preload and revalidates the merged body", async () => {
  await withDashboard(async () => {
    preload(Promise.resolve(snapshot()));
    const first = await getDashboard();
    globalThis.fetch = async (url, init) => {
      assert.equal(url, home);
      const headers = new Headers(init?.headers);
      assert.equal(headers.get("If-None-Match"), 'W/"dash-gzip"');
      assert.equal(headers.get("X-Dashboard-Patch"), "1");
      return Response.json(dashboardPatch, { headers: patchHeaders });
    };
    const merged = await getDashboard();
    assert.equal(merged.generatedAt, "patched");
    assert.equal(merged.stats.clients, 8);
    assert.equal(first.stats.clients, 7);
    globalThis.fetch = async (_url, init) => {
      assert.equal(new Headers(init?.headers).get("If-None-Match"), '"next-gzip"');
      return new Response(null, { status: 304 });
    };
    assert.equal((await getDashboard()).stats, merged.stats);
  });
});

test("a bad patch drops the base and retries exactly once without either request header", async () => {
  for (const retryAlsoPatched of [false, true]) {
    await withDashboard(async () => {
      preload(Promise.resolve(snapshot()));
      await getDashboard();
      let calls = 0;
      globalThis.fetch = async (url, init) => {
        assert.equal(url, home);
        const headers = new Headers(init?.headers);
        if (++calls === 1) return Response.json({ ...dashboardPatch, base: "wrong" }, { headers: patchHeaders });
        assert.equal(headers.has("If-None-Match"), false);
        assert.equal(headers.has("X-Dashboard-Patch"), false);
        if (retryAlsoPatched) return Response.json(dashboardPatch, { headers: patchHeaders });
        return Response.json({ generatedAt: "full" });
      };
      if (retryAlsoPatched) await assert.rejects(getDashboard(), TypeError);
      else assert.equal((await getDashboard()).generatedAt, "full");
      assert.equal(calls, 2);
      globalThis.fetch = async (_url, init) => {
        assert.equal(new Headers(init?.headers).has("If-None-Match"), false);
        return Response.json({ generatedAt: "next" });
      };
      await getDashboard();
    });
  }
});

test("login changes and aborts during patch parsing prevent both merge and fallback", async () => {
  for (const switchAccount of [true, false]) {
    await withDashboard(async (_requests, login) => {
      preload(Promise.resolve(snapshot()));
      await getDashboard();
      const controller = new AbortController();
      let calls = 0;
      let merged = false;
      globalThis.fetch = async () => {
        calls++;
        const response = Response.json({}, { headers: patchHeaders });
        response.json = async () => {
          if (switchAccount) login(buyer, false);
          else controller.abort();
          return { ...dashboardPatch, get base() { merged = true; return "dash"; } };
        };
        return response;
      };
      await assert.rejects(getDashboard(controller.signal), { name: "AbortError" });
      assert.equal(calls, 1);
      assert.equal(merged, false);
      if (switchAccount) login(buyer);
      globalThis.fetch = async (_url, init) => {
        assert.equal(new Headers(init?.headers).get("If-None-Match"), switchAccount ? null : 'W/"dash-gzip"');
        return Response.json({ generatedAt: "next" });
      };
      await getDashboard();
    });
  }
});

test("dashboard accepts ordinary full responses from a Router that ignores patch negotiation", async () => {
  await withDashboard(async () => {
    let calls = 0;
    globalThis.fetch = async (url, init) => {
      assert.equal(url, home);
      const headers = new Headers(init?.headers);
      assert.equal(headers.get("X-Dashboard-Patch"), calls ? "1" : null);
      assert.equal(headers.get("If-None-Match"), calls ? '"full-1"' : null);
      calls++;
      return Response.json({ generatedAt: "full-" + calls }, { headers: { etag: '"full-' + calls + '"' } });
    };
    assert.equal((await getDashboard()).generatedAt, "full-1");
    assert.equal((await getDashboard()).generatedAt, "full-2");
    assert.equal(calls, 2);
  });
});
