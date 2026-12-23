import { test } from "node:test";
import assert from "node:assert/strict";
import { shareImageApi } from "./share-image-api";
import type { ShareAppProvider, ShareView } from "./types";
import { allowedChatImageModel, canConnectShare, activeRental, connectHref, readConnectIntent, resolveImageTest, remember, reminders } from "./share-onboarding";

test("Share connection follows access even when secret visibility differs", () => {
  assert.equal(canConnectShare({ canConnect: true, canViewSecret: false }), true);
  assert.equal(canConnectShare({ canConnect: false, canViewSecret: true }), false);
  assert.equal(canConnectShare({ canViewSecret: true }), true);
  assert.equal(canConnectShare({}), false);
});

test("connection navigation preserves exact identities and ignores unrelated links", () => {
  const href = new URL(connectHref("s&1", "sub/1"), "https://router.example");
  assert.equal(href.pathname, "/");
  assert.equal(href.searchParams.get("tab"), "mine");
  assert.deepEqual(readConnectIntent(href.search), { shareId: "s&1", subscriptionId: "sub/1" });
  assert.equal(readConnectIntent("?action=add-route&shareId=s1"), null);
  assert.equal(readConnectIntent("?focusKind=share&focusId=s1"), null);
});

test("only activated free or paid subscriptions offer access", () => {
  for (const status of ["active_free", "active_postpaid", "active_prepaid"]) assert(activeRental(status));
  for (const status of ["grant_pending", "grant_failed", "released", "suspended", "other"])
    assert(!activeRental(status));
});

test("reminders are scoped, deduplicated and contain no receipt contents", () => {
  const data = new Map<string, string>();
  const storage = {
    getItem: (key: string) => data.get(key),
    setItem: (key: string, value: string) => data.set(key, value),
  };
  const original = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  Object.defineProperty(globalThis, "sessionStorage", { value: storage, configurable: true });
  try {
    const receipt = { shareId: "s1", subscriptionId: "one", state: "pending" as const, subdomain: "private" };
    remember("login", receipt);
    remember("login", { ...receipt, subscriptionId: "two" });
    remember("login", receipt);
    assert.equal(reminders("login").length, 2);
    assert.equal(reminders("new").length, 0);
    assert(![...data.values()].join("").includes("private"));
    remember("login", receipt, true);
    assert.deepEqual(
      reminders("login").map((x) => x.subscriptionId),
      ["two"],
    );
  } finally {
    if (original) Object.defineProperty(globalThis, "sessionStorage", original);
    else Reflect.deleteProperty(globalThis, "sessionStorage");
  }
});

test("Client auto image handoff needs a plain chat model and a bound provider", () => {
  const target = connectHref("saved") + "&imageTest=auto&imageProvider=bound&chatModel=";
  const read = (model: string) => readConnectIntent(new URL(target + model, "https://router.example").search);
  assert.deepEqual(read("gpt-6.2-sol")?.autoImage, { model: "gpt-6.2-sol", provider: "bound" });
  for (const id of ["", "x@low", "x%23high", "gpt-image-2", "a".repeat(129), "x&rental=1"]) {
    assert.equal(read(id)?.autoImage, undefined);
  }
});

test("paid image links validate the current provider, model policy and active Images transport", () => {
  const share = {
    bindings: {codex:"p"},
    appProviders: {codex:[{id:"p",enabled:true,codexImagePolicy:{api:"images-bridge",chat:"explicit",driver:"text"}}]},
    appRuntimes: {codex:{modelProbe:{wireModel:"text"},modelPolicy:{mode:"single",upstreamModel:"text"}}},
  } as unknown as import("./types").ShareView;
  const target = (suffix: string) => {
    const url = new URL(connectHref("s") + "&imageProvider=p&imageTest=" + suffix, "https://router.example");
    return resolveImageTest(share,readConnectIntent(url.search)?.autoImage);
  };
  assert.deepEqual(target("explicit&chatModel=text"), {operation:"codex_chat_image",model:"text"});
  assert.equal(target("explicit&chatModel=other"),undefined);
  assert.equal(target("auto&chatModel=text"),undefined);
  assert.deepEqual(target("edit&imageTransport=images-bridge"),{operation:"codex_image_edit"});
  assert.deepEqual(target("generate&imageTransport=images-bridge"),{operation:"codex_image_generation"});
  assert.equal(target("generate&imageTransport=images"),undefined);
  assert.equal(target("generate&imageTransport=images-bridge&rental=x"),undefined);
});

test("chat image tests respect both the Share and provider filters", () => {
  const include: import("./types").ShareProviderModelPolicy = { mode: "passthrough", requestFilter: { mode: "allowlist", models: ["sol", "astra"] } };
  const exclude: import("./types").ShareProviderModelPolicy = { mode: "passthrough", requestFilter: { mode: "denylist", models: ["astra"] } };
  assert.ok(allowedChatImageModel("sol", include, exclude));
  assert.ok(!allowedChatImageModel("astra", include, exclude));
  assert.ok(!allowedChatImageModel("other", include, exclude));
  assert.ok(!allowedChatImageModel("sol", include, { mode: "single", upstreamModel: "astra" }));
  assert.ok(!allowedChatImageModel("GPT-IMAGE-2"));
  assert.ok(!allowedChatImageModel("sol@low"));
});

function imageShare() {
  const provider: ShareAppProvider = {
    id: "openai", app: "codex", name: "OpenAI", enabled: true,
    codexImagePolicy: { api: "images-bridge", chat: "disabled", driver: "gpt-6.2-sol" },
    modelPolicy: { mode: "single", upstreamModel: "gpt-6.3-astra" },
  };
  const share = {
    bindings: { codex: "openai", claude: "other" },
    appProviders: { codex: [provider] },
    grantCapabilityPolicy: true,
    userGrants: {
      "a@test.com": {
        active: true, role: "owner", email: "a@test.com",
        effectiveOperations: ["image.edit"],
        policy: { tokenPeriod: "lifetime", allowedOperations: ["image.generate", "image.edit"] },
      },
    },
  } as unknown as ShareView;
  return { provider, share };
}

test("Images setup follows the active Codex binding and distinguishes API access from chat images", () => {
  const { provider, share } = imageShare();
  const guide = (url = "https://demo.example/v1/") => shareImageApi(share, "A@test.com", url);
  const [generate, edit] = guide()!.endpoints!;
  assert.equal(generate.url, "https://demo.example/v1/images/generations");
  assert.equal(edit.url, "https://demo.example/v1/images/edits");
  assert.equal(generate.curl, undefined);
  assert.match(edit.curl!, /model=gpt-image-2'/);
  assert.doesNotMatch(edit.curl!, /gpt-6/);
  for (const url of ["https://demo.example/?x=1", "https://example.org/'$(id)", "https://user@example.com", "http://example.org"]) {
    assert.equal(guide(url), undefined);
  }
  provider.codexImageGenerationEnabled = true;
  provider.codexImagePolicy = { api: "disabled", chat: "auto", driver: "gpt-6.2-sol" };
  assert.equal(guide()?.mode, "disabled");
  delete provider.codexImagePolicy;
  assert.equal(guide()?.mode, "legacy");
  provider.enabled = false;
  assert.equal(guide(), undefined);
  provider.enabled = true;
  share.support = { claude: true, codex: false, gemini: false };
  assert.equal(guide(), undefined);
  share.support.codex = true;
  share.bindings!.codex = "stale";
  assert.equal(guide(), undefined);
});

test("Images examples use the caller's effective grant including App scope and legacy restrictions", () => {
  const { share } = imageShare();
  const access = (email = "a@test.com") => shareImageApi(share, email, "https://demo.example")!
    .endpoints!.map(endpoint => !!endpoint.curl);
  const grant = share.userGrants!["a@test.com"];
  assert.deepEqual(access("b@test.com"), [false, false]);
  assert.deepEqual(access(), [false, true]);
  grant.policy.allowedApps = ["claude"];
  assert.deepEqual(access(), [false, false]);
  grant.policy.allowedApps = ["codex"];
  grant.policy.expiresAt = 1;
  assert.deepEqual(access(), [false, false]);
  delete grant.policy.expiresAt;
  grant.active = false;
  assert.deepEqual(access(), [false, false]);
  grant.active = true;
  grant.effectiveOperations = [];
  assert.deepEqual(access(), [false, false]);
  share.grantCapabilityPolicy = false;
  delete grant.effectiveOperations;
  assert.deepEqual(access(), [false, false]);
  share.capabilityPolicy = { version: 1, allowedOperations: ["image.generate", "image.edit"], operationBindings: {} };
  grant.policy.allowedOperations = ["image.generate"];
  assert.deepEqual(access(), [true, false]);
  share.capabilityPolicy.operationBindings["image.generate"] = [{app:"claude",fingerprint:"other"}];
  assert.deepEqual(access(), [false, false]);
});

test("Images examples use only supported image models allowed by the bound provider", () => {
  const { share, provider } = imageShare();
  const guide = () => shareImageApi(share, "a@test.com", "https://demo.example");
  provider.codexImagePolicy!.api = "images";
  assert.equal(guide()?.model, "gpt-image-2");
  provider.modelPolicy = { mode: "passthrough", requestFilter: { mode:"denylist", models:["gpt-image-2"] } };
  assert.equal(guide()?.mode, "filtered");
  delete provider.codexImagePolicy;
  assert.equal(guide(), undefined);
  provider.providerIdentity = { familyId:"family.openai_api_key" } as ShareAppProvider["providerIdentity"];
  assert.equal(guide()?.model, "gpt-image-2.6-flare");
  provider.modelPolicy.requestFilter = { mode: "allowlist", models: ["gpt-image-2.6-sunburst"] };
  assert.equal(guide()?.model, "gpt-image-2.6-sunburst");
  provider.modelPolicy.requestFilter = { mode: "allowlist", models: ["gpt-6.2-sol"] };
  assert.equal(guide()?.mode, "filtered");
});
