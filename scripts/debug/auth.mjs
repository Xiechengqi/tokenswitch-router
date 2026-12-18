import {
  createHash,
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign,
  randomUUID,
} from "node:crypto";
import {
  link,
  lstat,
  mkdir,
  readFile,
  unlink,
  writeFile,
} from "node:fs/promises";

import { homedir } from "node:os";
import { join } from "node:path";

// Reuse a device just like a browser. Never persist passwords or access tokens.
export async function deviceKeys(
  origin,
  email,
  dir = join(homedir(), ".cache", "tokenswitch-debug"),
) {
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const check = async (path, directory) => {
    const stat = await lstat(path);
    if (
      !(directory ? stat.isDirectory() : stat.isFile()) ||
      stat.uid !== process.getuid() ||
      stat.mode & 0o077
    )
      throw Error("Unsafe debug device cache permissions");
  };
  await check(dir, true);
  const path = join(
    dir,
    createHash("sha256")
      .update(JSON.stringify([origin, email]))
      .digest("hex") + ".pem",
  );
  try {
    await check(path, false);
  } catch (e) {
    if (e.code !== "ENOENT") throw e;
    const tmp = join(dir, randomUUID());
    const key = generateKeyPairSync("ed25519").privateKey.export({
      format: "pem",
      type: "pkcs8",
    });
    await writeFile(tmp, key, { flag: "wx", mode: 0o600 });
    try {
      await link(tmp, path);
    } catch (err) {
      if (err.code !== "EEXIST") throw err;
    } finally {
      await unlink(tmp);
    }
    await check(path, false);
  }
  const privateKey = createPrivateKey(await readFile(path));
  if (privateKey.asymmetricKeyType !== "ed25519")
    throw Error("Invalid debug device key");
  return { privateKey, publicKey: createPublicKey(privateKey) };
}

export async function config(path = "/root/TEST/TokenSwitch测试环境.md") {
  const lines = (await readFile(path, "utf8")).split(/\r?\n/);
  const field = (key) => {
    const found = lines.filter((l) => l.startsWith("* " + key + ":"));
    if (found.length !== 1) throw Error("Missing or duplicate " + key);
    return found[0].slice(key.length + 3).trim();
  };
  const origin = (key) => {
    const url = new URL(field(key + " web url"));
    if (
      url.protocol !== "https:" ||
      url.username ||
      url.password ||
      url.pathname !== "/"
    )
      throw Error("Expected HTTPS origin");
    return url.origin;
  };
  return {
    router: origin("router"),
    client: origin("client"),
    email: field("router owner").toLowerCase(),
    routerPassword: field("router owner 密码"),
  };
}

const WINDOW_HEADER = "x-tokenswitch-client-web-session";

async function request(origin, path, { body, method, headers, side }) {
  const res = await fetch(origin + path, {
    method: method ?? (body === undefined ? "GET" : "POST"),
    redirect: "error",
    signal: AbortSignal.timeout(65000),
    headers: { origin, "content-type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (
    !res.ok ||
    !res.headers.get("content-type")?.includes("application/json")
  ) {
    throw Object.assign(
      Error(side + " " + path.split("?")[0] + " HTTP " + res.status),
      { status: res.status },
    );
  }
  return res.json();
}

// Signs in to the Router as a browser would: a reused device key and the
// owner password. Never persists the password or the access token.
async function routerLogin(cfg) {
  const origin = cfg.router;
  let token;
  const api = (path, body, method) =>
    request(origin, path, {
      body,
      method,
      side: "router",
      headers: token ? { authorization: "Bearer " + token } : {},
    });
  const keys = await deviceKeys(origin, cfg.email);
  const publicKey = keys.publicKey.export({ format: "jwk" }).x;
  const key = Buffer.from(publicKey, "base64url").toString("base64");
  const epoch = "namespace-flat-1";
  const signature = (...lines) =>
    sign(
      null,
      Buffer.from([epoch, ...lines].join("\n")),
      keys.privateKey,
    ).toString("base64");
  const reg = {
    protocolEpoch: epoch,
    publicKey: key,
    kind: "browser",
    platform: "web",
    appVersion: "router-dashboard-next",
    instanceNonce: randomUUID(),
    timestampMs: Date.now(),
  };
  const { authDeviceId } = await api("/v1/auth/devices/register", {
    ...reg,
    signature: signature(
      "register_auth_device",
      key,
      reg.kind,
      reg.platform,
      reg.appVersion,
      reg.instanceNonce,
      reg.timestampMs,
    ),
  });
  const payload = { email: cfg.email, password: cfg.routerPassword },
    timestampMs = Date.now(),
    nonce = randomUUID();
  token = (
    await api("/v1/auth/password/login", {
      ...payload,
      authDeviceId,
      timestampMs,
      nonce,
      signature: signature(
        authDeviceId,
        "auth_password_login",
        JSON.stringify(payload),
        timestampMs,
        nonce,
      ),
    })
  ).accessToken;
  const logout = async () => {
    if (token) await api("/v1/auth/session/logout", {});
    token = undefined;
  };
  return { api, logout, token: () => token };
}

// Clients have no local password. Like the Router dashboard, the owner's
// Router session issues a single-use ticket that the Client origin redeems
// for a ten-minute window credential, renewed before it expires.
async function clientLogin(cfg) {
  const origin = cfg.client;
  const router = await routerLogin(cfg);
  let windowToken;
  let expiresAt = 0;
  try {
    if (!router.token()) throw Error("Missing Router session");
    const dashboard = await router.api("/v1/dashboard");
    const installationId = dashboard.clients?.find((c) => {
      const url = c.clientTunnel?.tunnelUrl;
      return url && new URL(url).origin === origin;
    })?.installation?.id;
    if (!installationId) throw Error("Client is not owned by the caller");
    const nonce = randomUUID();
    const { ticket } = await router.api("/v1/auth/client-web-tickets", {
      installationId,
      kind: "console",
      nonce,
    });
    const redeemed = await request(origin, "/web-api/auth/router-exchange", {
      body: { ticket, nonce },
      side: "client",
    });
    windowToken = redeemed.token;
    expiresAt = Date.parse(redeemed.expiresAt);
  } catch (error) {
    await router.logout().catch(() => {});
    throw error;
  }
  async function api(path, body, method) {
    if (windowToken && expiresAt - Date.now() < 60_000) {
      const renewed = await request(origin, "/web-api/auth/router-renew", {
        body: {},
        side: "client",
        headers: { [WINDOW_HEADER]: windowToken },
      });
      windowToken = renewed.token;
      expiresAt = Date.parse(renewed.expiresAt);
    }
    return request(origin, path, {
      body,
      method,
      side: "client",
      headers: windowToken ? { [WINDOW_HEADER]: windowToken } : {},
    });
  }
  async function logout() {
    if (windowToken)
      await fetch(origin + "/web-api/auth/router-logout", {
        method: "POST",
        headers: { origin, [WINDOW_HEADER]: windowToken },
        signal: AbortSignal.timeout(65000),
      }).catch(() => {});
    windowToken = undefined;
    await router.logout();
  }
  return { api, logout, token: () => windowToken };
}

export async function connect(cfg, side) {
  const router = side === "router";
  const session = router ? await routerLogin(cfg) : await clientLogin(cfg);
  const { api, logout } = session;
  try {
    if (!session.token()) throw Error("Missing session");
    const me = await api(router ? "/v1/auth/session/me" : "/web-api/context");
    if (
      router
        ? !(me.canManageFinance && me.user?.email === cfg.email)
        : me.mode !== "local-admin" || me.workspaceRole === "tenant"
    )
      throw Error(side + " owner required");
    return {
      api,
      logout,
      debug: (path, ...args) =>
        api((router ? "/v1/admin/debug/" : "/web-api/debug/") + path, ...args),
    };
  } catch (error) {
    await logout().catch(() => {});
    throw error;
  }
}
