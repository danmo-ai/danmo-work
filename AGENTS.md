# AGENTS.md — Danmo Work

## Quick reference

| Item | Location |
|------|----------|
| API entry | `server/main.go` |
| HTTP routes | `server/api/v1/` |
| Bootstrap | `core/bootstrap/bootstrap.go` |
| Domain model | `core/domain/` |
| Port interfaces | `core/port/` |
| Runtime | `core/runtime/` |
| Services | `core/service/` |
| Adapters | `core/adapter/` |
| Store | `core/store/` |
| CLI entry | `cli/main.go` |
| TUI entry | `tui/main.go` |
| Frontend | `frontend/` → build to `out/frontend/dist/` |
| Builtin home pack | `core/resource/home/` (primary `team` + shared/orphan skills; `SyncBuiltinToFS`) |
| Builtin plugins | `core/resource/plugins/` (all builtin subagent experts; `SyncBuiltinPlugins`) |
| Plugin hooks | `<plugin>/hooks.json` — Codex-style context hooks (`userPromptSubmit`/`subagentStart`, command handler, stdin JSON → stdout `additionalContext`); builtin-only, output joins `TurnContext.EphemeralContext` |
| Protocol dialects | `core/adapter/llm/PROTOCOL_DIALECTS.md` + `domain.ProtocolDialectInfos` |
| Optional OCI env | `environments/agent-base/` (cli) + `environments/agent-desktop/` (Xvfb+Chromium+noVNC) → CI Release assets; `make build-env-tar` / `make build-env-tar-desktop` |
| Bundled ripgrep | `scripts/fetch_ripgrep.sh` → `out/rg/<target>/rg` + `~/.danmo-work/bin/rg`; desktop packs stage it into the bundle (`resources/rg/`); `make fetch-ripgrep` locally |
| First-launch hooks | `scripts/first_launch/{darwin,linux,windows}/` — staged per platform; CodeGraph CLI via **market connector deps scripts** |
| Native UI | `native/` — Rust + danmo-ui, sessions/SSE/composer (`make dev-native`); Rust backend `server-rust/` is the default API (`make backend`), packaged app spawns the Rust backend sidecar itself (`native/src/backend.rs`) |
| Native desktop packs | `scripts/pack_native_{macos,linux,windows}.sh` (+ shared `scripts/native_pack_common.sh`) → `out/desktop/native/`; `make pack-native-*` |
| Dev scripts | `scripts/start_rust_backend.sh` (default), `scripts/start_web.sh`, `scripts/start_desktop.sh`, `scripts/start_native.sh`, `scripts/stop.sh`; legacy Go reference `scripts/start_backend.sh` |
| Paths | `scripts/out_paths.sh` |

## Commands

```bash
make dev-web              # Rust backend :7801 + Vite :5801
make dev-desktop          # Rust backend + Tauri webview (Rust sidecar)
make dev-native           # Rust backend + native Rust UI (SSE + composer)
make backend              # Rust backend only (:7801, server-rust + embedded agent)
make backend-go           # legacy Go reference backend only (:7801)
make dev-cli              # Go CLI (legacy reference)
make dev-tui              # Go TUI (legacy reference)
make stop                 # stop all dev processes
make test                 # Rust server + native tests (= test-rust)
make test-rust-server     # cargo test server-rust
make test-rust-native     # cargo test native
make fmt-rust             # cargo fmt --check (server-rust + native)
make clippy-rust          # cargo clippy -D warnings (server-rust + native + sandbox features)
make check-rust           # fmt-rust + clippy-rust + test-rust
make test-go              # legacy Go reference tests
make test-frontend        # this-repo frontend helper scripts only (not product UI Test)
make test-integration     # legacy Go integration tests
make build                # out/frontend/dist + Rust server + native shell
make build-server         # Rust server -> out/server/danmo-work-server
make build-rust-server    # cargo build server-rust (debug)
make build-rust-server-release # cargo build server-rust (release)
make build-native         # cargo build native (debug)
make build-rust           # Rust server + native shell
make build-sidecar        # Rust Tauri sidecar
make build-go             # legacy Go reference binaries (server/cli/tui)
make build-cli            # legacy Go CLI
make build-tui            # legacy Go TUI
make diff-rest            # Go/Rust REST differential
make diff-turn            # Go/Rust Turn E2E differential
make diff-sandbox         # Go/Rust sandbox differential
make build-env-tar        # optional OCI env tar → out/env/*.tar (Release asset; not in app packs)
make pack-native-macos    # native shell + backend → dmg (macOS; signed/notarized in CI)
make pack-native-linux    # native shell + backend → AppImage + .deb
make pack-native-windows  # native shell + backend → NSIS setup.exe + portable zip
# Reference (web UI + Tauri shell, no longer released):
make pack-macos-desktop
make pack-linux-desktop
make pack-windows-desktop
make clean                # rm -rf out/
```

## Dev ports

Backend **7801**, frontend **5801** (`78xx` / `58xx`, suffix `01` = Teams). See `scripts/out_paths.sh`.

## Build layout (`out/`)

```
out/frontend/dist/   # Vite production
out/server/          # Rust server (danmo-work-server) + legacy Go binaries (danmo-work-go, cli, tui)
out/native/          # native shell: staging/ (backend, rg, first_launch) + cargo/ target
out/desktop/native/  # native desktop installers (dmg / AppImage+deb / setup.exe+zip)
out/desktop/bundle/  # Tauri installers (reference web build only)
out/desktop/cargo/   # Cargo intermediate (reference web build only)
out/env/             # optional OCI image tar (dev/CI; user downloads to ~/.danmo-work/env/)
out/run/             # dev PIDs, logs, wrappers (DQ_DEV markers)
```

## Environment

One root, everything derived: `WORK_HOME` relocates the whole data home;
config, all databases, and `data/` follow. The per-path variables below are
fine-grained overrides and normally unnecessary. `history.db` has no env var —
it always sits next to the control DB (or set `data.history_database` in YAML).

| Variable | Default | Purpose |
|----------|---------|---------|
| `WORK_HOME` | `~/.danmo-work` | Root data home; all paths below derive from it |
| `WORK_CONFIG` | `$WORK_HOME/config.yaml` | YAML config path |
| `WORK_DB_PATH` | `$WORK_HOME/work.db` | SQLite control-plane database |
| `WORK_STORE_DB_PATH` | `$WORK_HOME/store.db` | SQLite agent table-store (data plane) |
| `WORK_DATA_DIR` | `$WORK_HOME/data` | Projects (turn history lives in `history.db`; JSONL is export-only) |
| `DQ_BACKEND_PORT` | `7801` | Injected by dev scripts |
| `DQ_FRONTEND_PORT` | `5801` | Injected by dev scripts |
| `DQ_APP_NAME` | `danmo-work` | App name for build scripts |

### User data (`~/.danmo-work/`)

Server, CLI, TUI, and desktop all use the same home by default:

```
~/.danmo-work/
  config.yaml
  work.db        # control plane (sessions, turns metadata, compaction checkpoints, memories, …)
  history.db     # history plane (turn_log_entries + stream_events + file_changes; retention-pruned, incremental auto-vacuum)
  store.db       # agent table-store data plane
  knowledge/     # knowledge-base Markdown source of truth
  data/          # projects (legacy turn JSONL / checkpoint JSON / file_changes.jsonl kept as inert backups after DB import)
  skills/        # optional user custom skills (scanned each turn)
  bin/           # desktop sidecar binary
  bin/coreutils/ # Windows: Microsoft Coreutils (default-installed by NSIS) + applet hardlinks
  backend.log    # desktop sidecar log
```

Custom skills (Agentskills layout) are also read from `~/.agents/skills/`,
`<project>/.danmo-work/skills/`, and `<project>/.agents/skills/` on each new turn
(memory only, not SQLite).

History retention: orphaned history (deleted sessions) is pruned at startup
and daily; optional age-based pruning of stale sessions via
`runtime.retention.history_max_age_days` (0 = off, default).

Agent durable memories live in SQLite (`memories` table) via
`memory_update` / `memory_read` (scopes: user / project / agent). UI: right
workspace **Memory** tab. Config: `runtime.memory.read_top_k`.

Skill marketplace: configure `market.sources` (git catalog, curated
`kind: techleads` → Tech Leads Club npm CDN catalog, and optional
`kind: clawhub` → ClawHub registry). Market installs land in the SQLite
skill library (Skills → Market tab).

Agent table store (`table_*` tools) persists schema-free business rows in
`store.db` (isolated from `work.db`).

Knowledge bases store Markdown under `knowledge/<kbId>/` with chapter FTS
in `work.db`.

On first launch, existing data may be migrated from
`~/Library/Application Support/com.danmo.work/` or `./data/work.db`.

## Desktop

Releases ship the **native** shell (`native/`, Rust + egui). A packaged app
carries its own Rust backend (`server-rust`) next to the shell binary and starts/stops it itself:

```
macOS    Danmo Work.app/Contents/MacOS/{danmo-work-native, danmo-work-backend, dq-darwin-input}
                           Contents/Resources/{rg/rg, first_launch/, icon.icns}
Linux    /opt/danmo-work/{danmo-work-native, danmo-work-backend, rg/rg, first_launch/}
Windows  {danmo-work-native.exe, danmo-work-backend.exe, rg, coreutils, first_launch}
```

`DQ_BACKEND_URL` (or `WORK_EXTERNAL_BACKEND=1`) disables the spawn; a backend
already answering `/api/v1/version` is reused, a previous app-spawned one
(pidfile in the data home) is reclaimed on upgrade.

The Web UI + Tauri shell (`frontend/`, `desktop/`) stay in the repo as the
reference implementation (`make dev-desktop`, `make pack-*-desktop`); it no
longer builds in CI.

## Self-update

`native/src/updater.rs` checks the **Tauri updater manifest** (`latest.json`,
GitHub `releases/latest/download` with the Gitee `updater` tag as fallback),
compares `DANMO_APP_VERSION` (baked by `native/build.rs` from
`DQ_APP_VERSION`), downloads the platform payload, verifies it with the same
minisign key as Tauri (`plugins.updater.pubkey`) and hands the swap to a
detached helper:

| Platform | Payload | Install |
|----------|---------|---------|
| macOS | `Danmo.Work_<v>_<arch>.app.tar.gz` | replace `Danmo Work.app` (ditto), reopen |
| Linux | `Danmo.Work_<v>_<arch>.AppImage` | replace `$APPIMAGE`, re-exec (deb installs refuse) |
| Windows | `Danmo.Work_<v>_x64.nsis.zip` | run bundled setup `/S` (relaunches the app) |

Because the manifest and signatures are unchanged, **existing Tauri installs
auto-update onto the native app** as long as the release keeps publishing
`latest.json` + signed payloads (pack scripts sign when
`TAURI_SIGNING_PRIVATE_KEY` is set). UI: Settings › 关于 (manual check + install)
and the `updater.check` command; release builds also check once on launch.
`DQ_UPDATE_MANIFEST` overrides the manifest URL for local testing;
`danmo-work-native --apply-update <archive>` (temp dir only) applies a
downloaded archive for support/repair.

## CI

`.github/workflows/release.yml` builds on tag `v*` or `workflow_dispatch`:

- macOS desktop (native) → `out/desktop/native/dmg/*.dmg` (signed + notarized when secrets are set)
- Linux desktop (native) → `out/desktop/native/*.AppImage, *.deb`
- Windows desktop (native) → `out/desktop/native/*x64-setup.exe` (optional SignPath Authenticode) + portable zip
- Updater payloads + `latest.json` (`*app.tar.gz`, `*.AppImage.sig`, `*.nsis.zip`) when `TAURI_SIGNING_PRIVATE_KEY` is set
- Linux OCI env tars (`cli`/`desktop`, amd64/arm64) unchanged

Native jobs check out `danmo-ai/danmo-ui` as a sibling (`../danmo-ui`, path
dependency) at ref `vars.DANMO_UI_REF` (default `feat/ui-layer-foundation`;
set the variable to a commit SHA for reproducible releases).

Homebrew cask: `Casks/danmo-work.rb` (bumped on `v*` release; URL =
GitHub Releases `.dmg`). Short tap: `brew tap danmo-ai/tap` via repo
`danmo-ai/homebrew-tap` + secret `HOMEBREW_TAP_TOKEN` (workflow
**Publish Homebrew Tap**). Fine-grained PAT for `danmo-ai` must have
**Expiration ≤ 366 days** (org policy). Fallback: tap this repo with
full URL. Optional release object mirror via `UPDATE_MIRROR_*`
(set `UPDATE_MIRROR_BASE_URL` only when a real CDN/bucket exists;
`danmo.work` is the marketing site on GitHub Pages, not a binary host).

```bash
brew tap danmo-ai/tap
brew install --cask danmo-work
```

Release jobs check out `danmo-ai/danmo-ui` alongside the repo (native shell
dependency); `danmo-ai/dq-ui` is only needed for the reference Web build.

## Architecture

```
server/   cli/   tui/    frontend/ (Vue 3 + Vite)
    \       \     /       /
     \       \   /       /
      ---- core/bootstrap ----
              |
  core/service ─── core/runtime ─── core/adapter
       |              |                 |
  core/port ←─────────┘    core/adapter/llm
       |                  (Anthropic / Mock)
  core/store/sqlite
  core/store/turnlog
```

### Layer descriptions

| Layer | Directory | Role |
|-------|-----------|------|
| Entry points | `server/`, `cli/`, `tui/` | HTTP API (Gin), CLI, TUI |
| Bootstrap | `core/bootstrap/` | DI wiring, global config assembly |
| Services | `core/service/` | SessionManager, ProjectManager, AgentManager, SkillManager, LLMConfigManager, etc. |
| Runtime | `core/runtime/` | SessionRunner, TurnRunner, PromptBuilder, Compaction, Permission, Tool exec |
| Domain | `core/domain/` | Agent, Session, Project, Skill, Knowledge, MCPServer, LLMConfig, Turn, StreamEvent, etc. |
| Ports | `core/port/` | Engine, LLMProvider, Repository, Stream interfaces |
| Adapters | `core/adapter/` | LLM providers (Anthropic, mock), config loader |
| Store | `core/store/` | SQLite persistence, turn log |

### Request flow

```
HTTP Request → server/api/v1 handler → port interface
    → service impl (core/service/)
    → port.Repository interface
    → core/store/sqlite (SQLite)
```

## Notes

- Static UI served from `./out/frontend/dist` at `/app/` when built
- Process stop uses `DQ_DEV` / `DQ_DEV_ROOT` markers (`scripts/stop.sh`)
- Requires sibling `dq-ui` repo for frontend (`file:../../dq-ui/packages/*`)
