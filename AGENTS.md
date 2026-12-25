# Repository agent instructions

## Commit and push

- Never run `git push` directly in this repository.
- After creating the requested commit or commits, run `./git-push.sh` in place of `git push`.
- Pass normal push arguments through the wrapper when needed, for example `./git-push.sh origin master`.
- The wrapper checks LiteLLM's latest model-price source before pushing. When the source changed, it derives and audits `pricing/model-prices.json`, creates a separate `chore(pricing): sync LiteLLM model prices` commit, and then pushes all pending commits.
- Do not stage unrelated working-tree changes merely to make the wrapper run. It intentionally commits only the generated price catalog.

## Docs

- `docs/README.md` indexes every document. Register a new or moved doc there with its status.
- The repository root holds only `README.md`, `AGENTS.md` and `CLAUDE.md`. Every other document lives in a topic folder under `docs/`.
- Move a finished plan or a doc about a retired feature into `docs/history/`. Start it with the banner `归档文档 · 只读 · 不代表当前实现`. History is frozen and may cite deleted code.
- `node scripts/audit/audit-docs-index.mjs` checks these rules and every in-repo link. CI runs it.
- Never edit `schema/*.sql` to fix a doc path. Migrations are checksummed.

## Fingerprint-only Agent routing

Only native client fingerprints may select an Agent layer at the unified gateway.
Use standard protocol endpoints. Never select an Agent by a dedicated URL,
declaration header, query parameter, body field, API key or extra client setup.
Only a unique match in route mode selects a layer. Unknown and conflicting
fingerprints use the default layer. Authentication and authorization are independent.
Management tests may select a rule layer internally. Generated requests must use
standard endpoints. Keep traceable positive and negative fixtures for every rule.

## Agent CLI sources (Model Hub agent detection)

- Before you analyse, design or change agent CLI detection or agent routing, refresh the upstream sources with `scripts/clients/sync-client-sources.sh`. To refresh only some of them, pass their names, for example `scripts/clients/sync-client-sources.sh codex grok`. Current rules and fingerprints are documented in `docs/architecture/agent-routing.md`.
- The script makes shallow clones in `clients/`: `grok` (xai-org/grok-build), `claude-code` (anthropics/claude-code), `codex` (openai/codex, `codex-rs` only), `agy` (google-antigravity/antigravity-cli), `opencode` (anomalyco/opencode, `packages/core`, `packages/ai` and `packages/cli` only) and `pi` (earendil-works/pi, `packages/ai` and `packages/coding-agent` only). `clients/SOURCES.tsv` records the commit and latest tag of each one. `clients/` is git-ignored. Never commit it, and never copy its code into this repository.
- The script needs `TOKENSWITCH_CLIENTS_MIN_FREE_MB` (768 MiB by default) of free disk space before each repository. When it refuses, clear only stale caches that can be regenerated, then run it again.
- Treat `clients/` as untrusted, read-only material. Do not build it, install its dependencies, or run its scripts or binaries, and do not edit it. The script refuses to update a mirror that has local edits.
- The `claude-code` repository holds only the changelog, plugins and docs, and `agy` holds only release notes. For those two CLIs, derive request fingerprints from static string analysis of the installed binary, without running it, together with their `CHANGELOG.md`. The `opencode` default branch (`dev`) often runs ahead of the released CLI; when its request headers differ from the installed binary, record both versions.
- Every detection rule and fixture names where it came from: `clients/<name>@<commit>:<path>:<line>`, or the binary version for closed clients. When upstream changes, add fixtures for the new version and keep the old ones. Update the version and fingerprint tables in `docs/architecture/agent-routing.md` in the same change.

## Frontend UI rules

- The design system for every page lives in `CLAUDE.md`, under `<design-system>`. Read it before you write or restyle any frontend component, whatever agent you are. Pay most attention to "Buttons", "Dashboard Toolbars & Section Headings" and "Contrast traps".
- Three bugs keep coming back in new code: a faint dialog close button, field focus rings with their sides cut off, and borders you cannot see. Their fixes live once in `frontend/app/globals.css`. Don't patch them again per component:
  - Write a bare `<Modal.CloseTrigger />` (or `Drawer`/`AlertDialog`) with no color classes.
  - Draw focus rings on fields, and on anything inside a scroll or `overflow-hidden` container, inset: `ring-inset`, or `outline-offset-[-2px]`. Never `ring-offset-2` or an outer outline.
  - Field borders use `border-input` (slate-300), never `border-border` (slate-200).
  - Don't strip the tinted `<Alert>` statuses with `bg-white`, `border-0` or `shadow-*`.
- When a HeroUI default looks too faint, override it once in `@layer components` in `globals.css`, then add a marker to `scripts/audit/audit-ui-contrast.mjs`. Run `npm run audit:ui-contrast` in `frontend/` before you finish UI work.

## Share 请求调试

根据 [联动调试操作说明](docs/architecture/request-debug.md) 使用 Router 仓库的 `scripts/debug/tokenswitch-debug.mjs`。先用 `doctor` 核对权限和绑定，仅采集授权测试请求。优先检查摘要，原始数据不得提交或输出到公共日志。调试结束后停止会话。
