<p align="center">
  <img src="docs/assets/readme/banner-source.png" alt="TokenSwitch Router" width="100%"/>
</p>

<h1 align="center">tokenswitch-router</h1>

<p align="center">
  <strong>The public aggregation layer of TokenSwitch — reverse tunnels · built-in markets · multi-region federation</strong><br/>
  <a href="README.md">中文</a> ·
  <a href="https://tokenswitch.org">Website</a> ·
  <a href="https://docs.tokenswitch.org">System docs</a> ·
  <a href="https://github.com/Xiechengqi/tokenswitch-client">tokenswitch-client</a>
</p>

<p align="center">
  <a href="https://deepwiki.com/Xiechengqi/tokenswitch-router"><img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki"/></a>
</p>

---

Provides public subdomains and reverse tunnels for `tokenswitch-client` instances, and hosts **Token Market**, **Share Market**, **Client Market** and multi-region Router federation within the Client+Router boundary. A single-process Rust binary with compile-time embedded frontend assets and zero external runtime dependencies.

## Live network

Public routers default to open federation discovery on first init, contacting the `sg` / `us` seeds; owners can switch to browse-only or disable it under Settings → Site access. Real-time 24h usage across the five official regions:

| Region | 24h usage | | Region | 24h usage |
| --- | --- | --- | --- | --- |
| [free](https://freetokenswitch.cc) | ![free](https://freetokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | [hongkong](https://hktokenswitch.cc) | ![hk](https://hktokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) |
| [japan](https://jptokenswitch.cc) | ![jp](https://jptokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | [usa](https://ustokenswitch.cc) | ![us](https://ustokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) |
| [singapore](https://sgptokenswitch.cc) | ![sg](https://sgptokenswitch.cc/v1/public/embed/global.svg?period=24h&theme=light) | | | |

The same data is exported as JSON at `GET /v1/public/usage/global?period=24h` (also `7d`/`30d`): pure aggregates — totals, input/output/cache splits, per-model rows, per-bucket trends, active share/client counts. No emails, accounts or amounts. All model rows are returned by default; `?models=N` truncates — cross-region aggregation must merge before truncating or long-tail models are silently dropped. [Discovery protocol](docs/architecture/protocol.md#14-router-节点发现)

## Agent compatibility tests

[![TokenSwitch Validator matrix of provider and agent compatibility](https://validator.tokenswitch.org/embed/matrix.svg?theme=auto)](https://validator.tokenswitch.org/)

[View the latest test results](https://validator.tokenswitch.org/) for the specific environment, models and client versions tested.

## Architecture at a glance

```mermaid
flowchart LR
    subgraph Buyers["Buyer side"]
        CLI["Code Agent CLI<br/>(Claude / Codex / Gemini)"]
    end
    subgraph Router["tokenswitch-router (single process)"]
        HTTP["HTTP service :80<br/>API · subdomain proxy · embedded UI"]
        SSH["SSH service :2222<br/>russh reverse tunnel terminator"]
        DB["libSQL business DB<br/>+ separate metrics DB"]
        MK["Token Market<br/>Share Market<br/>Client Market<br/>platform wallet"]
    end
    subgraph Owners["Supply side"]
        Client["tokenswitch-client<br/>(holds provider credentials)"]
        Upstream["Upstream AI providers"]
    end
    CLI -->|"HTTPS (Cloudflare)"| HTTP
    Client -->|"outbound SSH reverse tunnel<br/>works behind NAT"| SSH
    HTTP -.->|"verify + inject signed ingress"| SSH
    SSH -.->|"tunnel forwarding"| Client
    Client --> Upstream
    HTTP --- DB
    HTTP --- MK
```

Three roles, two components:

| Role | Hosted by | Responsibilities | Never touches |
|---|---|---|---|
| **Client** | tokenswitch-client | Provider credentials, reverse proxying, usage metering, tunnels | Money or wallets |
| **Router** | this repo | Public ingress, signature verification, tunnel termination, regional scheduling | Upstream provider credentials |
| **Market** | built into Router | Metered model calls, seats and online Client leases, USD double-entry journal, 7-day earnings hold | Any standalone deployment |

Core dependencies: `axum` · `russh` · `libsql` · `tokio` · `reqwest` · `ed25519`

## Core concepts

```mermaid
flowchart TD
    subgraph TokenM["Token Market · pay per use"]
        T1["Seller authorizes a Share<br/>and sets hours and limits"]
        T2["Router prices each model and source<br/>and reviews custom Shares"]
        T3["Paid web trial or dedicated key<br/>usage-based settlement"]
    end
    subgraph ShareM["Share Market · seat rental"]
        S1["Owners create up to 20 seats<br/>per active share"]
        S2["Independent pricing / quotas / concurrency<br/>default 12h healthy-service trial"]
        S3["Buyers prepay monthly<br/>net earnings settle after 7 days"]
    end
    subgraph ClientM["Client Market · online workspace rental"]
        C1["List verified online machines<br/>egress / specs / 30-day uptime checked"]
        C2["Tenant workspace isolation<br/>owner locked out during lease"]
        C3["UTC hourly settlement<br/>10 of 12 five-minute probes must pass"]
    end
    Wallet["Platform wallet · integer USD double-entry<br/>spend / transfer / vouchers · no external withdrawal"]
    TokenM --> Wallet
    ShareM --> Wallet
    ClientM --> Wallet
```

- **[Token Market](docs/architecture/token-market.md)** lists models and sources at `/token-market/` on participating Routers. [Buyers](https://docs.tokenswitch.org/token-market/quickstart/) pay for web trials or use a dedicated `tm_live_…` key for supported text generation APIs. [Sellers](https://docs.tokenswitch.org/token-market/selling/) select APIs, models, limits and hours under Listings. The Router owner sets prices, API policies and targeted custom approvals under Manage → Settings. Check DNS, resale rights and both runtime versions before accepting orders.
  - To get started, choose **Add from online Shares** under **Suppliers and prices**. Each supplier with up to 20 new priced models starts with all of them selected. For larger lists, pick the models yourself. New suppliers default to 90% off. Existing suppliers keep their discounts. Check buyer prices, choose **Add to draft**, save at least one enabled model, then select **Turn on**. Adding a source to an existing model takes no extra slot out of the 100-model limit. Use **Add model** to choose a billing model if the list price is missing. Review custom sources separately below. Sellers still need to authorize and list their Shares.
- **Unified model ingress**: each region optionally serves `https://api.<TUNNEL_DOMAIN>`; users maintain exact `(App, model) → Share` mappings in the Model Hub, so one API key routes across multiple entitled shares. No implicit default share; mappings never grant permissions; ordered fallback candidates switch on retryable failure and lock once bytes flow. Direct share subdomains keep working unchanged.
- **Trust model**: Ed25519 identities + one-time SSH leases + HMAC control secret; clients reject inference calls not signed by the router (ingress freshness ≤30s past / ≤5s future).
- **Boundary policy**: client tunnels expose only static assets and login callbacks; `/web-api/*` requires owner/admin; `/api/*`, `/v1/*`, `/_ctl/*` are never tunnel-exposed; streaming admin APIs accept `Authorization` headers only.

## Quick start

```bash
# GitHub Actions continuously builds the `latest` release
wget https://github.com/xiechengqi/tokenswitch-router/releases/download/latest/tokenswitch-router-linux-amd64 \
  -O /usr/local/bin/tokenswitch-router && chmod +x /usr/local/bin/tokenswitch-router

# First run generates a default config and prompts for required values
tokenswitch-router        # config: $HOME/.tokenswitch-router/.env
```

Frontend assets are embedded at compile time; self-building requires `(cd frontend && npm ci && npm run build)` first. `tokenswitch-router build-info` prints version info without starting the service.

<details>
<summary><strong>Environment variables</strong> (40+ keys — listeners, tunnels, proxy timeouts, database, alerting; click to expand)</summary>

| Variable | Default | Notes |
|------|--------|------|
| `TOKENSWITCH_ROUTER_API_ADDR` | `0.0.0.0:80` | HTTP listen address |
| `TOKENSWITCH_ROUTER_SSH_ADDR` | `0.0.0.0:2222` | SSH listen address |
| `TOKENSWITCH_ROUTER_TUNNEL_DOMAIN` | — | Public tunnel domain (required); unified ingress reserves the `api` label |
| `TOKENSWITCH_ROUTER_SSH_PUBLIC_ADDR` | `{TUNNEL_DOMAIN}:{SSH_PORT}` | SSH address handed to clients (use origin IP:port behind Cloudflare) |
| `TOKENSWITCH_ROUTER_HTTP_MAX_CONNECTIONS` | `8192` | Inbound HTTP connection cap, at most half the process FD soft limit |
| `TOKENSWITCH_ROUTER_SSH_*` | see docs | Inactivity/keepalive/channel/bridge timeouts and per-tunnel connection caps |
| `TOKENSWITCH_SHARE_QUEUE_MS` | `30000` | Paid daily Share queue wait in ms, from 0 (off) to 120000. The unified gateway waits at most 2000 ms when another candidate remains. |
| `TOKENSWITCH_ROUTER_PROXY_*` | see docs | Six-stage request boundaries: body upload, response headers, stream events, downstream stall, absolute lifetime; shared memory admission budget |
| `TOKENSWITCH_ROUTER_DATA_DIR` | `$HOME/.tokenswitch-router` | Local file directory |
| `TOKENSWITCH_ROUTER_DB_MODE` | `local` | `local` or `turso` (Embedded Replica) |
| `TOKENSWITCH_ROUTER_METRICS_*` | enabled, 7d retention, 5s sampling | Separate local metrics DB, never synced to Turso |
| `TOKENSWITCH_ROUTER_CLOCK_*` | enabled, 60s probes | HTTPS Date clock arbitration; observes and alerts, never adjusts time |
| `TOKENSWITCH_ROUTER_ALERT_*` | Telegram / Bark off by default | Ops alert channels, severities, repeat intervals, history retention |
| `TOKENSWITCH_ROUTER_OWNER_EMAIL` | `router@{TUNNEL_DOMAIN}` | Default official host provider email |
| `TOKENSWITCH_ROUTER_LEASE_TTL_SECS` / `REQUEST_LOG_RETENTION_DAYS` | `60` / `30` | Lease TTL and request-log retention |

The authoritative runtime schema is the Settings page; see git history for the fully annotated table.
</details>

<details>
<summary><strong>API surface</strong> (30+ domains, click to expand)</summary>

| Domain | Auth | Contents |
|---|---|---|
| `/v1/token-market/*` | Public catalog, session or installation signature | Offers, keys, orders, earnings, listings and selling hours |
| `/v1/admin/token-market/*` | Router owner | API policies, targeted reviews, rates, audit and risk controls |
| `/v1` and `/v1beta` on `token.<router-domain>` | Dedicated market key | Models, Responses, Chat Completions, Messages, Gemini, order lookup and cancellation |
| `/v1/share-market/*` (31) | public catalog / session | Seat listings, quotes, rental, release/reclaim; frozen contract pricing |
| `/v1/client-market/*` (34) | session | Online Client listings, quote commits, leases, reclaim |
| `/v1/market-wallet*` (37) | session | Platform wallet: top-ups/transfers/vouchers/disputes; no cash refunds |
| `/v1/shares/*` (46) | Ed25519 / session | Server sync, pending edits, heartbeats; dashboard settings and logs |
| `/v1/installations/*` (19) | Ed25519 / bearer / session | Registration, heartbeats, tunnels, upgrades, subdomains |
| `/v1/admin/*` (~137) | session + admin | Settings, metrics, alerting, audit, finance mode, payment channels, moderation |
| `/v1/gateway/*` (5) | Ed25519 | Signed ingress for external capacity platforms; fail-closed without grant |
| `/v1/public/*` (6) | public | `map-points`, `network-stats`, `usage/global`, embeddable SVGs |
| `/v1/federation/*` (4) | public + signed callbacks | Regional federation directory |
| `/v1/auth/*`, `/v1/tunnels/*`, `/v1/me/*` | mixed | Auth, tunnel leases, model routing, usage, notifications |
| `/v1/markets*`, `/_market/proxy/*` | — | Retired standalone market; uniform `410 Gone` |

Protocol details (signatures, error contracts, tunnel lifecycle) → [protocol doc](docs/architecture/protocol.md)
</details>

<details>
<summary><strong>Operations</strong> (upgrades / Turso / notifications / incidents, click to expand)</summary>

- **Upgrades**: fixed-height progress panel survives refresh; prepare/download/verify stages are interruptible, install/restart are not → [upgrade & recovery](docs/operations/router-upgrade-progress-and-cancellation.md)
- **Settings**: `.env` is the single source of truth, managed through a revisioned three-phase API (GET/validate/PATCH with `expectedRevision`); secrets never returned in plaintext; concurrent edits yield `SETTINGS_REVISION_CONFLICT`
- **Share request boundaries**: six independent stage timeouts; a 10s watchdog reclaims orphaned leases idempotently and never restarts the router
- **Turso mode**: Embedded Replica — local reads/writes with periodic frame sync; the metrics DB always stays local
- **Notifications**: user-side email/Telegram/Bark; independent ops channels; critical incidents escalate with exponential backoff up to 24h
</details>

## Documentation

| Document | Contents |
|---|---|
| [docs/README.md](docs/README.md) | Full documentation index |
| [Architecture](docs/architecture/overview.md) | Architecture and implementation status |
| [Token Market](docs/architecture/token-market.md) | Rollout, upgrade checks, admission, dispatch, settlement and disputes |
| [Protocol](docs/architecture/protocol.md) | Client/Router interface contract (14 chapters) |
| [Migration history](docs/architecture/migration-history.md) | Renames and retired features |
| [UI test plan](docs/ui/ui-test-plan.md) | Manual acceptance checklist |
