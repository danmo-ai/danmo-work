# AGENTS.md — Danmo Work

## Quick reference

| Item | Location |
|------|----------|
| API entry | `server-rust/src/main.rs` |
| HTTP routes | `server-rust/src/lib.rs`, `server-rust/src/route_patterns.rs` |
| Model catalog / settings / auth | `server-rust/src/model_catalog.rs`, `model_metadata.rs`, `model_settings.rs`, `model_provider.rs`, `model_auth.rs`, `model_api.rs` |
| Secret storage | `server-rust/src/secrets.rs` — AES-256-GCM + AAD; OS keychain master key cached for the process, env override, 0600 file fallback |
| Runtime | `server-rust/src/` (Rust backend + embedded `danmo-agent` from sibling `danmo-agent` repo) |
| Builtin home pack | `server-rust/resources/home/` (primary `team` + shared/orphan skills) |
| Builtin plugins | `server-rust/resources/plugins/` (all builtin subagent experts) |
| Plugin hooks | `<plugin>/hooks.json` — Codex-style context hooks (`userPromptSubmit`/`subagentStart`, command handler, stdin JSON → stdout `additionalContext`); builtin-only, output joins `TurnContext.EphemeralContext` |
| Native UI | `native/` — Rust + `danmo-ui`, sessions/SSE/composer (`make dev`); packaged app spawns the Rust backend sidecar itself (`native/src/backend.rs`) |
| iOS client | `ios/` — SwiftUI app that pairs through danmo-hub and drives this PC; see `ios/README.md` |
| Native packaging assets | `native/packaging/{icons,computer,keys,windows}/` |
| Native desktop packs | `scripts/pack_native_{macos,linux,windows}.sh` (+ shared `scripts/native_pack_common.sh`) → `out/desktop/native/`; `make pack-native-*` |
| Dev scripts | `scripts/start_rust_backend.sh`, `scripts/start_native.sh`, `scripts/stop.sh` |
| Optional OCI env | `environments/agent-base/` (cli) + `environments/agent-desktop/` (Xvfb+Chromium+noVNC) → CI Release assets; `make build-env-tar` / `make build-env-tar-desktop` |
| Bundled ripgrep | `scripts/fetch_ripgrep.sh` → `out/rg/<target>/rg` + `~/.danmo-work/bin/rg`; desktop packs stage it into the bundle (`rg/rg`); `make fetch-ripgrep` locally |
| First-launch hooks | `scripts/first_launch/{darwin,linux,windows}/` — staged per platform; CodeGraph CLI via **market connector deps scripts** |
| Paths | `scripts/out_paths.sh` |

## Commands

```bash
make dev                  # Rust backend :7801 + native Rust UI (SSE + composer)
make dev-server           # Rust backend only (:7801, server-rust + embedded agent)
make stop                 # stop all dev processes
make test                 # Rust server + native tests
make test-server          # cargo test server-rust
make test-native          # cargo test native
make fmt                  # cargo fmt --check (server-rust + native)
make clippy               # cargo clippy -D warnings (server-rust + native + sandbox features)
make check                # fmt + clippy + test
make build                # Rust server + native shell (debug)
make build-server         # cargo build server-rust (debug) -> out/server/danmo-work-server
make build-server-release # cargo build server-rust (release) -> out/server/danmo-work-server
make build-native         # cargo build native (debug)
make build-env-tar        # optional OCI env tar → out/env/*.tar (Release asset; not in app packs)
make build-env-tar-desktop # desktop OCI env tar (Xvfb + Chromium + noVNC)
make fetch-ripgrep        # official rg → out/rg/<target>/ + ~/.danmo-work/bin/
make fetch-codegraph      # CodeGraph CLI archive → ~/.danmo-work/bin/
make icons                # slice scripts/icon_master.png → native/packaging/icons
make pack-native-macos    # native shell + backend → dmg (macOS; signed/notarized in CI)
make pack-native-linux    # native shell + backend → AppImage + .deb
make pack-native-windows  # native shell + backend → NSIS setup.exe + portable zip
make set-release-secrets  # write GitHub release secrets (macOS cert from keychain)
make clean                # rm -rf out/
make clean-cargo          # cargo clean server-rust + native
```

## Dev ports

Backend **7801** (`78xx`; suffix `01` = Teams). See `scripts/out_paths.sh`.

## Build layout (`out/`)

```
out/server/          # Rust server (danmo-work-server)
out/native/          # native shell: staging/ (backend, rg, first_launch) + cargo/ target
out/desktop/native/  # native desktop installers (dmg / AppImage+deb / setup.exe+zip)
out/env/             # optional OCI image tar (dev/CI; user downloads to ~/.danmo-work/env/)
out/run/             # dev PIDs, logs, wrappers (DQ_DEV markers)
```

## Environment

One root, everything derived: `WORK_HOME` relocates the whole data home;
config, databases, plugins, and `data/` follow. The per-path variables below
are fine-grained overrides and normally unnecessary. Supported entry points
are `make dev` / `make dev-server` and the packaged desktop app; they set
`WORK_HOME` and the data paths. A bare `cargo run` of `server-rust` defaults
`WORK_DATA_DIR` to `./data`.

| Variable | Default | Purpose |
|----------|---------|---------|
| `WORK_HOME` | `~/.danmo-work` | Root data home; all paths below derive from it |
| `WORK_CONFIG` | `$WORK_HOME/config.yaml` | YAML config path |
| `WORK_DB_PATH` | `$WORK_HOME/work.db` | Secrets and provider settings |
| `WORK_PRODUCT_DB_PATH` | `$WORK_DATA_DIR/product.db` | Sessions, memories, knowledge metadata, automations, channels |
| `WORK_STORE_DB_PATH` | `$WORK_HOME/store.db` | SQLite agent table-store |
| `WORK_DATA_DIR` | `$WORK_HOME/data` | Projects, `agent.db`, `product.db`, library skills, knowledge Markdown |
| `DQ_BACKEND_PORT` | `7801` | Injected by dev scripts |
| `DQ_APP_NAME` | `danmo-work` | App name for build scripts |

### User data (`~/.danmo-work/`)

Server and desktop use the same home by default:

```
~/.danmo-work/
  config.yaml
  work.db              # secrets and provider settings
  work.secret-key      # fallback installation key only (0600; primary master key is in the OS keychain)
  store.db             # agent table-store
  plugins/             # builtin + installed plugins (materialized from server-rust/resources/plugins)
  skills/              # optional ambient custom skills (scanned each turn)
  data/                # WORK_DATA_DIR
    agent.db           # Runs, append-only Event Journal, checkpoints, recovery
    product.db         # sessions / turns, memories, knowledge metadata, automations, channels
    knowledge/         # knowledge-base Markdown source of truth
    skills/            # skill library (market + created skills)
    projects/
  bin/                 # desktop sidecar binary, rg, optional CodeGraph archive
  bin/coreutils/       # Windows: Microsoft Coreutils (default-installed by NSIS) + applet hardlinks
  backend.log          # desktop sidecar log
```

Legacy `work.db` / `history.db` workspaces migrate once when
`WORK_RUN_STARTUP_MIGRATION=1`. Old LLM keys and provider aliases are not
imported. JSONL remains export-only.

Custom skills (Agentskills layout) are also read from `~/.agents/skills/`,
`<project>/.danmo-work/skills/`, and `<project>/.agents/skills/` on each new turn
(memory only, not SQLite).

Agent durable memories live in `product.db` via `memory_update` /
`memory_read` (scopes: user / project / agent). UI: right workspace
**Memory** tab. Config: `runtime.memory.read_top_k`.

Skill marketplace: configure `market.sources` (git catalog, curated
`kind: techleads` → Tech Leads Club npm CDN catalog, and optional
`kind: clawhub` → ClawHub registry). Market installs land in
`$WORK_DATA_DIR/skills` (Skills → Market tab).

Agent table store (`table_*` tools) persists schema-free business rows in
`store.db`.

Knowledge bases store Markdown under `$WORK_DATA_DIR/knowledge/<kbId>/` with
chapter FTS in `product.db`.

Builtin plugin packs live in `server-rust/resources/plugins/` and are
compiled into the server. Do not commit a checkout-local `plugins/` tree.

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

## Self-update

`native/src/updater.rs` checks the **Tauri-compatible updater manifest**
(`latest.json`, GitHub `releases/latest/download` with the Gitee `updater`
tag as fallback), compares `DANMO_APP_VERSION` (baked by `native/build.rs` from
`DQ_APP_VERSION`), downloads the platform payload, verifies it with the
minisign key in `native/packaging/keys/updater.key.pub` and hands the swap to a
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
dependency) at ref `vars.DANMO_UI_REF` (default `main`;
set the variable to a commit SHA for reproducible releases). CI also needs the
sibling `danmo-agent` checkout next to the repo (same convention as local dev).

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

## Architecture

```
native/ (Rust + egui + danmo-ui)
    │  REST / SSE (/api/v1)
    ▼
server-rust/ (axum REST API + embedded danmo-agent)
    ├── model_*.rs (models.dev v2 catalog, provider settings, auth)
    ├── product/turn/runtime services
    ├── SQLite work / product / agent / store DBs
    └── sandbox / browser / computer / channels / market
```

### Workspace layout

| Path | Role |
|------|------|
| `native/` | Rust + egui product UI shell (`danmo-ui` widgets), sidecar bootstrap, updater |
| `server-rust/` | Rust REST API backend, embedded `danmo-agent`, SQLite stores, builtin resources |
| `native/packaging/` | Icons, macOS input helper C source, updater key, entitlements, NSIS installer |
| `scripts/` | Dev, build, pack, release, signing, icon, and updater helper scripts |
| `server-rust/resources/plugins/` | Builtin plugin packs (runtime install is `$WORK_HOME/plugins`) |
| `environments/` | Optional OCI environment images (alpine CLI + Ubuntu desktop) |
| `docs/` | Design and user documentation |

## Notes

- Process stop uses `DQ_DEV` / `DQ_DEV_ROOT` markers (`scripts/stop.sh`)
- Requires sibling `danmo-ui` and `danmo-agent` repos (path dependencies in `native/Cargo.toml` and `server-rust/Cargo.toml`)
- Native builds use a vendored patched egui (`../danmo-ui/vendor/egui-0.38.0`, `[patch.crates-io]` in `native/Cargo.toml`) fixing a word-selection underflow panic; see its `PATCH.md`. Regression guard: `native/tests/text_selection_crash.rs`
- `native` and `server-rust` pin Rust 1.100.1 via `rust-toolchain.toml`