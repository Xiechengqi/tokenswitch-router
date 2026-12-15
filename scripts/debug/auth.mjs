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
    clientPassword: field("client owner 密码"),
  };
}

export async function connect(cfg, side) {
  const origin = cfg[side];
  let token;
  async function api(path, body, method = body === undefined ? "GET" : "POST") {
    const res = await fetch(origin + path, {
      method,
      redirect: "error",
      signal: AbortSignal.timeout(65000),
      headers: {
        origin,
        "content-type": "application/json",
        ...(token && { authorization: "Bearer " + token }),
      },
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
  const router = side === "router";
  async function logout() {
    if (token)
      await api(
        router ? "/v1/auth/session/logout" : "/web-api/auth/password/logout",
        {},
      );
    token = undefined;
  }
  if (router) {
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
  } else {
    token = (
      await api("/web-api/auth/password/login", {
        password: cfg.clientPassword,
      })
    ).accessToken;
  }
  try {
    if (!token) throw Error("Missing session");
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
