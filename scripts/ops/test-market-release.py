"""In-place installer for the disposable LAN stack, called by update-test-market.sh."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import time
from typing import NamedTuple

ROOT = Path("/data/tokenswitch-test")
DATA = ROOT / "data"
DB = DATA / "router/tokenswitch-router.db"
HOST = "192.168.1.88.nip.io"
CA = DATA / "caddy/pki/authorities/local/root.crt"
STAGE = Path.cwd()


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def systemctl(action, *names):
    subprocess.run(["systemctl", action, *("tokenswitch-test-" + n for n in names)],
                   check=True, timeout=120, stdout=subprocess.DEVNULL)


def ledger():
    expected = {}
    for line in Path("migrations.sha256").read_text().splitlines():
        digest, filename = line.split()
        expected[int(Path(filename).name[:4])] = digest
    with sqlite3.connect(DB.as_uri() + "?mode=ro", uri=True) as c:
        c.execute("BEGIN")
        migrations = dict(c.execute("SELECT version,checksum FROM schema_migrations"))
        require(sorted(migrations) == list(range(1, len(migrations) + 1)), "migration gap")
        for version, checksum in migrations.items():
            require(expected.get(version) == checksum, f"migration {version} mismatch, database untouched")
        require(c.execute("PRAGMA quick_check").fetchone()[0] == "ok", "database quick_check failed")
        require(not c.execute("SELECT 1 FROM token_market_orders WHERE settlement_seq IS NULL").fetchone(),
                "wait for in-flight market orders")
        require(not c.execute("SELECT 1 FROM token_market_orders WHERE id NOT IN "
                              "(SELECT id FROM token_market_verified_orders)").fetchone(), "unverified ledger")
        require(not c.execute("SELECT 1 FROM market_finance_reconciliation_cases WHERE status='open'").fetchone(),
                "unresolved reconciliation case")
        for a, b in [("token_market_daily", "token_market_daily_rebuilt"),
                     ("token_market_daily_rebuilt", "token_market_daily")]:
            require(not c.execute(f"SELECT * FROM {a} EXCEPT SELECT * FROM {b}").fetchone(), "daily totals drift")
        ids = {r[0] for r in c.execute("SELECT id FROM token_market_orders")}
        print(f"Verified migrations through {len(migrations)}, {len(ids)} orders and daily totals", flush=True)
        return len(migrations), ids


def fetch(path):
    return subprocess.check_output([
        "curl", "--fail", "--silent", "--show-error", "--max-time", "6", "--noproxy", "*",
        "--cacert", str(CA), "--resolve", f"{HOST}:443:192.168.1.88",
        path if path.startswith("http://127.0.0.1:") else f"https://{HOST}{path}",
    ], stderr=subprocess.DEVNULL)


class Live(NamedTuple):
    offers: set
    shares: set
    clients: set


def migration_sources():
    """The LAN seed uses custom Responses. Never certify it during an upgrade."""
    result = {}
    with sqlite3.connect(DB.as_uri() + "?mode=ro", uri=True) as c:
        current = c.execute("SELECT max(version) FROM schema_migrations").fetchone()[0]
        source = "market_source_json" if current >= 188 else "NULL"
        for sid, install, owner, pool, raw, providers, bindings, signed in c.execute(
                "SELECT share_id,installation_id,owner_email,capacity_pool_id,user_grants_json,"
                f"app_providers_json,bindings_json,{source} FROM shares WHERE enabled_codex=1"):
            email = "token@" + HOST
            grant = json.loads(raw or "{}").get(email, {})
            if not (grant.get("active") and grant.get("manager") == "manual"
                    and grant.get("role") == "token_market" and grant.get("email") == email):
                continue
            pid = json.loads(bindings).get("codex")
            candidates = [p for p in json.loads(providers)["codex"] if p["id"] == pid]
            if len(candidates) != 1:
                raise RuntimeError("ambiguous test binding")
            p = candidates[0]
            model = p.get("modelPolicy", {}).get("upstreamModel")
            if p.get("providerType") != "codex" or not model:
                continue
            if current < 188:
                if p.get("providerIdentity", {}).get("familyId") != "family.custom_http":
                    continue
            else:
                x = json.loads(signed or "{}")
                if (x.get("profile") != "codex.custom_http" or x.get("driver") != "http.openai_responses"
                        or x.get("protocol") != "open_ai_responses" or x.get("provider") != pid
                        or len(x.get("binding", "")) != 64 or len(x.get("consent") or "") != 64):
                    continue
                require(not c.execute("SELECT 1 FROM token_market_verifications WHERE share_id=?",
                                      (sid,)).fetchone(), "unexpected automatic verification")
            result[sid] = (install, owner, pool, pid, model, grant.get("revision"))
    return result


def health(required=None, migrating=None):
    # With multiple arguments systemctl succeeds if *any* unit is active.
    for role in ("web", "upstream", "router", "client"):
        systemctl("is-active", role)
    fetch("/v1/healthz")
    fetch("http://127.0.0.1:18081/ready")
    fetch("http://127.0.0.1:18090/v1/models")
    require(b"ccr-ui-build" in fetch("/token-market/"), "missing UI build")
    rows = json.loads(fetch("/v1/token-market/models"))["models"]
    dashboard = json.loads(fetch("/v1/dashboard"))
    tunnels = [c["clientTunnel"] for c in dashboard["clients"] if c.get("clientTunnel")]
    active = Live(
        {(m["supplier"], m["model"]) for m in rows if m["available"] or m["busy"]},
        {s["shareId"] for s in dashboard["shares"] if s["isOnline"]},
        {t["subdomain"] for t in tunnels if t["online"]},
    )
    if required is not None:
        require(required.clients <= active.clients, "client tunnels have not reconnected")
        require(required.shares <= active.shares, "share tunnels have not reconnected")
        expected = required.offers
        if migrating:
            # Only the single 187 -> 188 test migration can quarantine a
            # previously live offer. Require positive evidence from both ends.
            require(migration_sources() == migrating, "waiting for signed custom sources and original grants")
            paused = {("codex", v[4]) for v in migrating.values()} & expected
            require(paused <= {(r["supplier"], r["model"]) for r in rows}, "old catalog entries disappeared")
            require(not paused & active.offers, "custom source sold as a standard preset")
            expected = expected - paused
            print(f"Confirmed {len(migrating)} custom grants awaiting Owner review, "
                  f"{len(paused)} formerly mixed offers paused", flush=True)
        require(expected <= active.offers, "previously available supply has not reconnected")
    return active


def start_roles(roles):
    for role in roles:
        systemctl("start", role)
        # systemd marks the Router active before HTTPS can serve a heartbeat.
        # Starting the Client then can delay capability negotiation by a minute.
        if role == "router" and "client" in roles:
            deadline = time.monotonic() + 60
            while True:
                try:
                    fetch("/v1/healthz")
                    break
                except subprocess.CalledProcessError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(1)


def wait_ready(previous, migrating=None):
    last_error = None
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        try:
            active = health(previous, migrating)
            print(f"Healthy, {len(active.clients)} client tunnels, {len(active.shares)} shares, "
                  f"{len(active.offers)} supplier/model pairs live", flush=True)
            return active
        except (RuntimeError, ValueError, KeyError, subprocess.CalledProcessError) as exc:
            last_error = exc
            time.sleep(3)
    raise RuntimeError("health or supply checks did not recover") from last_error


def browser(has_supply):
    # curl above verifies the private CA. The ephemeral browser context has
    # no installed test CA and never logs in or sends a generation.
    subprocess.run([ROOT / "bin/node", "--input-type=module"], cwd=ROOT / "pw",
                   env={**os.environ, "LD_LIBRARY_PATH": str(ROOT / "bin"),
                        "CHECK_OFFER": "1" if has_supply else "0"}, timeout=75,
                   check=True, text=True, input="""
import {chromium} from "playwright-core";
const browser = await chromium.launch({executablePath: "/usr/bin/google-chrome",
  args: ["--no-sandbox","--host-resolver-rules=MAP *.nip.io 192.168.1.88"]});
try {
  const page = await browser.newPage({ignoreHTTPSErrors:true});
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  await page.goto("https://192.168.1.88.nip.io/token-market/", {waitUntil:"domcontentloaded"});
  await page.getByRole("searchbox").first().waitFor({timeout:20000});
  if (process.env.CHECK_OFFER === "1") {
    await page.locator("article h4 button").first().click();
    const dialog = page.getByRole("dialog");
    await dialog.locator("summary").filter({hasText:/怎么计费|How charges work/}).click();
    await dialog.getByText(/Idempotency-Key/).first().waitFor();
    console.log("Chrome opened a live model and its billing rules");
  }
  if (errors.length) throw Error("Token market page error");
  console.log("Chrome loaded the live catalog");
} finally { await browser.close(); }
""")


def destination(name):
    if name == "tokenswitch-upstream":
        return ROOT / "deploy/upstream.py"
    return ROOT / "bin" / name


def main(mode):
    os.umask(0o077)
    require(STAGE.parent == ROOT / "build" and STAGE.name.startswith("release.")
            and HOST in (DATA / "Caddyfile").read_text() and DB.is_file(), "unexpected test environment")
    version, orders = ledger()
    previous = health()
    if mode == "check":
        print(f"Online: {len(previous.clients)} client tunnels, {len(previous.shares)} shares, "
              f"{len(previous.offers)} supplier/model pairs", flush=True)
        browser(previous.offers)
        return
    require(mode in ("router", "client", "both", "upstream"), "unknown update mode")
    subprocess.run(["sha256sum", "-c", "binaries.sha256"], check=True)
    roles = ["router", "client"] if mode == "both" else [mode]
    backup = ROOT / "backups" / (time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + "-" + STAGE.name)
    backup.mkdir(parents=True, mode=0o700)
    print("Local rollback snapshot", backup, flush=True)
    for role in roles:
        name = "tokenswitch-" + role
        (STAGE / name).chmod(0o755)
        shutil.copy2(destination(name), backup / name)
    installed = []
    try:
        systemctl("stop", *reversed(roles))
        # Recheck after draining. No copy of a live SQLite main file alone.
        version, orders = ledger()
        migrating = (migration_sources() if mode == "both" and version == 187
                     and "schema/0188_token_market_admission.sql" in Path("migrations.sha256").read_text() else None)
        for role in roles:
            if role != "upstream":
                shutil.copytree(DATA / role, backup / role, symlinks=True)
        for role in roles:
            name = "tokenswitch-" + role
            os.replace(STAGE / name, destination(name))
            installed.append(name)
        start_roles(roles)
        active = wait_ready(previous, migrating)
        browser(active.offers)
        _, current = ledger()
        require(orders <= current, "existing orders missing")
    except BaseException:
        # A binary-only rollback cannot undo a migration. Never overwrite
        # newly written payments or credentials with a stale snapshot.
        if installed:
            with sqlite3.connect(DB.as_uri() + "?mode=ro", uri=True) as c:
                current = c.execute("SELECT max(version) FROM schema_migrations").fetchone()[0]
            require(current == version, f"schema advanced, recover from {backup} with a compatible binary")
            systemctl("stop", *reversed(roles))
            for name in installed:
                shutil.copy2(backup / name, STAGE / name)
                os.replace(STAGE / name, destination(name))
        start_roles(roles)
        wait_ready(previous)
        raise
    print("Test stack ready, existing orders preserved", flush=True)


if __name__ == "__main__":
    main(sys.argv[1])
