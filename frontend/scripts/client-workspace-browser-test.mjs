// Run against a disposable Router, a connected Client, and two distinct verified
// local test accounts. Supply the fixture and the seller's local password on stdin.
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { readFileSync } from "node:fs";

const fixture = JSON.parse(readFileSync(0, "utf8"));
const base = new URL(fixture.origin).origin;
const browser = await chromium.launch({
  executablePath: process.env.CHROME_BIN || "/usr/bin/google-chrome",
  args: ["--no-sandbox", "--no-proxy-server"],
});
async function participant(email, accessToken) {
  const context = await browser.newContext({ locale: "en-US" });
  await context.addInitScript(
    ({ base, email, accessToken }) => {
      if (location.origin !== base) return;
      localStorage.setItem("tokenswitch_router_locale_v1", "en");
      localStorage.setItem(
        "tokenswitch_router_auth_v2",
        JSON.stringify({
          email,
          accessToken,
          loginEpoch: email,
          expiresAt: new Date(Date.now() + 3600000).toISOString(),
        }),
      );
    },
    { base, email, accessToken },
  );
  const page = await context.newPage();
  page.setDefaultTimeout(45000);
  return page;
}
const seller = await participant(fixture.sellerEmail, fixture.sellerToken);
const buyer = await participant(fixture.buyerEmail, fixture.buyerToken);
const localOwner = fixture.ownerLocalOrigin ? await browser.newPage({ locale: "en-US" }) : null;
const workspaceRequests = [];
buyer.context().on("response", (r) => {
  const url = new URL(r.url());
  if (url.origin !== base && url.pathname.startsWith("/web-api/")) workspaceRequests.push([r.status(), url.pathname]);
});

// Both roles use the same Providers page. Verify the authenticated lease as
// well as the rendered page so an owner session cannot pass a tenant check.
async function checkTenantConsole(page, leaseId, reload = false) {
  page.setDefaultTimeout(35_000);
  const [context] = await Promise.all([
    page.waitForResponse(r =>
      new URL(r.url()).pathname === "/web-api/context" && r.ok() && r.frame() === page.mainFrame(),
    ),
    reload ? page.reload() : undefined,
  ]);
  const session = await context.json();
  assert.equal(session.mode, "local-admin");
  assert.equal(session.workspaceRole, "tenant");
  assert.equal(session.leaseId, leaseId);
  assert.equal(session.runtime.enableWebTerminal, false);
  await page.getByRole("heading", {
    name: /^(No providers added yet|还没有添加任何供应商|尚未新增任何供應商|まだプロバイダーがありません)$/,
  }).waitFor();
  assert.equal(await page.getByRole("button", { name: /^(?:Web )?Terminal$|^(?:终端|終端|ターミナル)$/i }).count(), 0);
  return page;
}

async function openWorkspace(page, rental, leaseId) {
  const [workspace] = await Promise.all([
    page.waitForEvent("popup").then(popup => checkTenantConsole(popup, leaseId)),
    rental.getByRole("link", { name: "Open workspace" }).click(),
  ]);
  return workspace;
}

async function loginLocalOwner() {
  const password = localOwner.locator('input[autocomplete="current-password"]');
  await password.fill(fixture.sellerPassword);
  await password.press("Enter");
  await password.waitFor({ state: "hidden" });
}

try {
  if (localOwner) {
    await localOwner.goto(fixture.ownerLocalOrigin);
    await loginLocalOwner();
  }
  await seller.goto(
    base + "/client-market/?view=selling&add=1&installation=" + encodeURIComponent(fixture.installationId),
  );
  const listing = seller.getByRole("dialog");
  const publish = listing.getByRole("button", { name: "List for free", exact: true });
  await publish.waitFor();
  await listing.getByText(/renter controls the console and upgrades, Web Terminal is off/i).waitFor();
  await publish.click();
  await listing.waitFor({ state: "hidden" });
  await seller.getByText("Available", { exact: true }).first().waitFor();
  if (localOwner) {
    await localOwner.bringToFront();
    await localOwner.reload();
    await localOwner.getByRole("button", { name: /^(Settings|设置|設定)$/ }).click();
    await localOwner.getByRole("note").filter({ hasText: /Client Market|已上架 Client/ }).waitFor({ timeout: 70_000 });
  }
  console.log("PASS seller preflight and publication");
  await buyer.goto(base + "/client-market/?view=catalog");
  const card = buyer.locator('[id="market-client-' + fixture.installationId + '"]');
  await card.getByRole("button", { name: "Rent", exact: true }).click();
  const quote = buyer.getByRole("dialog");
  await quote.getByRole("radio", { name: "None yet" }).check();
  await quote.getByRole("checkbox", { name: /seller can read/i }).check();
  await quote.getByRole("button", { name: "Confirm free rental" }).click();
  const rentalAfterCheckout = async page => {
    await page.waitForURL(u => u.searchParams.get("scope") === "mine");
    const card = page.locator('article[id^="my-client-"]').first();
    const id = (await card.getAttribute("id")).slice("my-client-".length);
    await card.getByRole("button", { name: "Manage rental" }).click();
    await page.waitForURL(u => u.pathname === "/client-market/" && u.searchParams.get("recordId") === "lease:" + id);
    return id;
  };
  const lease = await rentalAfterCheckout(buyer);
  const rental = buyer.getByTestId("client-rental-detail");
  const workspace = await openWorkspace(buyer, rental, lease);
  if (localOwner) {
    await localOwner.bringToFront();
    const response = await localOwner.request.get(new URL("/web-api/context", fixture.ownerLocalOrigin).href);
    assert.equal(response.status(), 403);
    assert.equal((await response.json()).code, "workspace_leased");
    await localOwner.getByText(/renter controls this Client|此 Client 已出租/i).waitFor();
  }
  assert.notEqual(new URL(workspace.url()).origin, base);
  assert.equal(new URL(workspace.url()).pathname, "/");
  assert.equal(await workspace.locator('meta[name="cc-lease-ticket"]').count(), 0);
  assert.equal(
    await workspace.evaluate(
      () =>
        JSON.stringify(localStorage).includes("accessToken") &&
        !!JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2") || "{}").accessToken,
    ),
    false,
  );
  await checkTenantConsole(workspace, lease, true);
  const sessionStarted = Date.now();
  console.log("PASS automatic tenant login, standalone login and refresh");
  const account = await buyer.context().newPage();
  await account.goto(base + "/client-market/?view=catalog&scope=mine&recordId=" + encodeURIComponent(lease));
  const accountCard = account.getByTestId("client-rental-detail");
  const fromAccount = await openWorkspace(account, accountCard, lease);
  assert.equal(new URL(fromAccount.url()).origin, new URL(workspace.url()).origin);
  await fromAccount.getByRole("button", { name: /^(Settings|设置|設定)$/ }).click();
  const english = fromAccount.getByRole("button", { name: "English", exact: true });
  await english.waitFor();
  const [saved, refreshed] = await Promise.all([
    fromAccount.waitForResponse(r => new URL(r.url()).pathname === "/web-api/invoke/save_settings"),
    fromAccount.waitForResponse(r => new URL(r.url()).pathname === "/web-api/invoke/get_settings"),
    english.click(),
  ]);
  assert.deepEqual(saved.request().postDataJSON(), { settings: { language: "en" } });
  assert.equal(saved.status(), 200);
  assert.equal((await refreshed.json()).language, "en");
  await fromAccount.getByRole("button", { name: /^(Sign out|登出|ログアウト)$/i }).click();
  await fromAccount.getByRole("heading", { name: /Sign in to the workspace|登录租客工作区/ }).waitFor();
  await fromAccount.close();
  await account.close();
  console.log("PASS workspace access and independent window sign-out from the buyer's market rental record");
  async function assertPhysicalTicketsClosed(page) {
    for (const kind of ["console","terminal"]) {
      const response=await page.request.post(base + "/v1/auth/client-web-tickets", {
        headers:{authorization:"Bearer " + fixture.sellerToken},
        data:{installationId:fixture.installationId, kind, nonce:crypto.randomUUID()},
      });
      assert.equal(response.status(),403);
    }
  }
  await assertPhysicalTicketsClosed(seller);
  const terminalResponse = await workspace.request.get(new URL("/web-api/terminal/stream",workspace.url()).href);
  assert.equal(terminalResponse.status(),403);
  await seller.goto(base + "/client-market/?view=selling");
  await seller.getByText(fixture.buyerEmail,{exact:false}).first().waitFor();
  console.log("PASS physical tickets and Web Terminal closed during the lease");
  if (process.env.WORKSPACE_LONG_SESSION === "1") {
    await workspace.waitForResponse(
      (r) => new URL(r.url()).pathname === "/web-api/auth/router-renew" && r.ok(),
      { timeout: 630_000 },
    );
    await workspace.waitForFunction((since) => Date.now() - since >= 605_000, sessionStarted, {
      timeout: 610_000,
      polling: 1000,
    });
    const context = await workspace.waitForResponse((r) => new URL(r.url()).pathname === "/web-api/context" && r.ok());
    assert.equal((await context.json()).workspaceRole, "tenant");
    console.log("PASS standalone session renewed and remained usable beyond ten minutes");
  }
  await rental.getByRole("button", { name: "End rental" }).click();
  const end = buyer.getByRole("dialog", {name:"End rental"});
  await end.getByRole("button", { name: "Preview settlement" }).click();
  await end.getByRole("button", { name: "End rental" }).click();
  await end.waitFor({ state: "hidden" });
  await workspace.bringToFront();
  await workspace.getByRole("heading", { name: /Lease ended|租约已结束/ }).waitFor({ timeout: 65000 });
  await seller.getByText("Available", { exact: true }).first().waitFor({ timeout: 90000 });
  if (localOwner) {
    await localOwner.reload();
    await loginLocalOwner();
    // The Owner left the console on Settings before the lease started.
    await localOwner.locator("#server-new-password").waitFor();
  }
  console.log("PASS settlement confirmation, revocation and inventory recovery");
  await seller.goto(base + "/client-market/?view=catalog");
  const ownCard = seller.locator('[id="market-client-' + fixture.installationId + '"]');
  await ownCard.getByText("Free for you").waitFor();
  const quoteReady = seller.waitForResponse((response) => response.url().endsWith("/quote") && response.ok());
  await ownCard.getByRole("button", { name: "Rent", exact: true }).click();
  const selfQuote = await (await quoteReady).json();
  assert.equal(selfQuote.terms.selfRental, true);
  assert.equal(selfQuote.terms.cyclePriceMinor, 0);
  assert.equal(selfQuote.walletFunding, null);
  const selfDialog = seller.getByRole("dialog");
  await selfDialog.getByRole("button", { name: "Confirm free rental" }).click();
  const ownLease = await rentalAfterCheckout(seller);
  const ownRental = seller.getByTestId("client-rental-detail");
  const selfWorkspace = await openWorkspace(seller, ownRental, ownLease);
  const management = await seller.context().newPage();
  await management.goto(base + "/client-market/?view=selling");
  await assertPhysicalTicketsClosed(management);
  await ownRental.getByRole("button", { name: "End rental" }).click();
  const selfEnd = seller.getByRole("dialog", {name:"End rental"});
  await selfEnd.getByRole("button", { name: "Preview settlement" }).click();
  await selfEnd.getByRole("button", { name: "End rental" }).click();
  await selfEnd.waitFor({ state: "hidden" });
  await selfWorkspace.bringToFront();
  await selfWorkspace.getByRole("heading", { name: /Lease ended|租约已结束/ }).waitFor({ timeout: 65000 });
  await management.goto(base + "/client-market/?view=selling");
  await management.getByText("Available", { exact: true }).first().waitFor({ timeout: 90000 });
  console.log("PASS same account rents its own listing for free, uses only the tenant console, and releases the Client");

} catch (error) {
  console.error("Workspace HTTP responses", workspaceRequests.slice(-25));
  throw error;
} finally {
  await browser.close();
}
