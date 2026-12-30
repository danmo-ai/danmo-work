# Danmo Work

[English](README.md) | [中文](README.zh-CN.md)

[![Release](https://img.shields.io/github/v/release/danmo-ai/danmo-work?label=release)](https://github.com/danmo-ai/danmo-work/releases/latest)
[![License](https://img.shields.io/github/license/danmo-ai/danmo-work)](LICENSE)
[![Rust](https://img.shields.io/badge/runtime-Rust%201.100-orange)](https://www.rust-lang.org/)
[![Stars](https://img.shields.io/github/stars/danmo-ai/danmo-work?style=social)](https://github.com/danmo-ai/danmo-work)

**Open-source AI work agent** — multi-agent, long-horizon work on your own machine, built as a native Rust desktop app (**egui / eframe + wgpu**, no Chromium). Coding, research, reports, slides, sheets, real Office files, fiction, and **UI tests for the Web apps you build here** — one agent loop you can watch, correct, and resume. Self-hosted, MIT.

- **The model orchestrates.** No workflow graphs to configure. Subagents (`delegate_agent`), questions (`ask_user`), and MCP connectors are all just tools the agent calls as it plans.
- **The Event Journal is state.** Every run is an append-only journal in SQLite (`agent.db`): model history and UI timeline are projections of the same facts. Crash recovery, checkpoints, compaction, and resume are built in.
- **One engine, many surfaces.** Native desktop workspace · browser/computer live preview · Feishu / QQ / WeChat / WeCom — tools always run on your machine.

[![Screenshot tour — native workspace, Plan, Trajectory, Files, Office surfaces, Diff, experts, skills, MCP, providers, IM, approvals](docs/screenshots/carousel.gif)](docs/screenshots/carousel.html?lang=en)

[Interactive carousel (captions)](docs/screenshots/carousel.html?lang=en) · [Architecture tour](docs/demo/product-tour.html?lang=en) · [Office co-edit tour](docs/demo/office-coedit-tour.html?lang=en&tour=1)

> Code, reports, decks, sheets, novels, Office files, demos, UI tests for your apps — on one trail.

---

## Highlights

| | |
|--|--|
| **Native Rust workspace** | Three-pane desktop shell (egui + `danmo-ui`): session/project rail, streaming agent turn, right panel tabs — **Plan / Files / Memory / Tables / Changes / Terminal / Trajectory / Inspector / Browser**. system-blue light / dark theme, command palette, image attachments, pending-message queue (steer / reorder / delete), inline approvals and `ask_user` docks, AI review with snapshots and hunk accept / revert |
| **Multi-agent teams** | **Team** lead delegates built-in specialists — **Office, Implementer, Explorer, Researcher, Reviewer, Browser, Computer, UI Test, Data, GitHub, Danmo Make, Danmo Novel, Blender** — each in an isolated sub-turn; the main context stays lean and KV-cache friendly |
| **Plan → Execute** | Plan mode publishes via `create_plan` / `update_plan` into the right-hand Plan panel; hit **Execute** to send the plan into Composer. Day-to-day checklists still use `todowrite` |
| **File panel + native document surfaces** | Project file tree with read / edit / save for Markdown, source code and plain text; native **PDF** (search, selection, thumbnails, outlines, rotation), **Word / Sheet / Slides** via BetterOffice (layout, formula recalculation, editing, save), images, and an embedded WebView browser panel with element annotation + **Agent browser live preview** |
| **Real Office work** | Built-in **Office** expert owns `office_read` / `office_edit` / `office_create` / `office_render` for `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv`; edits are batch + atomic, and pre-turn snapshots feed **AI Review** (diff, accept hunks, revert) |
| **UI tests for your projects** | From **your project's code changes**, the **UI Test** expert auto-authors Markdown specs into that project's `ui-tests/`, then runs them with **browser use** (`browser_*`) and **computer use** (`computer`) on the Linux **desktop** sandbox — PASS/FAIL with evidence. Not a suite for Danmo Work itself |
| **Humans in the loop** | `ask_user` with options and forms; approval gates before risky shell, desktop control, or external MCP — same flow in desktop and IM chats |
| **Plans that stay alive** | `todowrite` tracks progress while work proceeds, items are marked done only after verification, and plans are rewritten when scope drifts |
| **Memory, tables & knowledge** | `memory_*` across user / project / agent scopes; schema-free `table_*` rows in `store.db`; Markdown knowledge bases with chapter-level full-text search |
| **Skills, plugins & connectors** | Skill / plugin market (official catalog, Tech Leads Club, ClawHub); connectors ship with plugins; built-in skills such as brainstorming, debugging, deep-research, TDD, git-workflow, writing-plans, requesting-code-review, skill-creator; ambient disk skills; MCP connectors bound per agent; Codex-style plugin `hooks.json` |
| **Real sandbox** | OS-level isolation (Seatbelt / Landlock / bwrap / WSL2) or Podman / Docker container env; `cli` Alpine shell or `desktop` (Xvfb + Chromium CDP + noVNC) profile; network deny / open / domain allowlist; four permission modes (`discuss` / `plan` / `interactive` / `auto`) |
| **Long-horizon sessions** | Append-only Event Journal in `agent.db`; turn/session compaction checkpoints; `recover_running` after crashes; timeline replay; sessions can span days or weeks |
| **Automations & IM** | Cron schedules and webhooks; Feishu / QQ / WeChat / WeCom outbound connections — progress cards, questions, and approvals in-channel |
| **Your model, your data** | models.dev v2 catalog with multi-account provider instances, API key / environment / local / OAuth auth (incl. GitHub Copilot device flow), sparse per-model overrides. Protocols: OpenAI Chat Completions + Responses, Anthropic Messages, Gemini GenerateContent, with per-vendor **protocol dialects** (DeepSeek, GLM, Qwen, Kimi, Gemini, Grok, MiniMax, Ollama…). Everything under `~/.danmo-work/` |

---

## Design

Three ideas run through the whole system (architecture notes: [docs/core-design.md](docs/core-design.md), backend notes: [server-rust/README.md](server-rust/README.md), UI shell notes: [native/README.md](native/README.md)):

1. **Everything is a tool.** Files, shell, browser, desktop, memory, tables, knowledge, office documents, subagents (`delegate_agent`), even humans (`ask_user`) share one interface. The model decides what to call and when.
2. **The model orchestrates.** No developer-written control flow: the lead agent plans, delegates, and checks in with you on its own. Code and long-horizon work are the same loop at different depths — there is no mode switch.
3. **Journal is state.** The embedded `danmo-agent` runtime records every fact in an append-only SQLite journal (`agent.db`). `ModelHistory` and UI `Timeline` are projections; checkpoints, compaction, recovery, and resume all operate on persisted facts rather than in-memory chat history.

```text
danmo-work native (egui + danmo-ui)
  │ REST / SSE (/api/v1)
  ▼
server-rust (axum) + embedded danmo-agent
  ├─ models.dev v2 catalog / provider settings / SecretStore
  ├─ WorkRunProviderFactory  ─► llm-client (Protocol + Dialect)
  ├─ EmbeddedAgent: Run / Agent Loop / Tool Registry / Journal / Recovery
  └─ product tools: files / shell / browser / computer / office / memory / tables / MCP
```

Related repositories: [danmo-agent](https://github.com/danmo-ai/danmo-agent) (embedded agent loop + `llm-client`), [danmo-ui](https://github.com/danmo-ai/danmo-ui) (design system + document surfaces), [danmo-hub](https://github.com/danmo-ai/danmo-hub) (remote pairing).

### Experts & teams

The lead agent runs the session; specialists do focused work on demand, each in an isolated sub-turn (roster and usage: [docs/experts.md](docs/experts.md)):

| Agent | Role |
|-------|------|
| **Team** (lead) | Multi-agent by default; collaboration toggle, relay or self-coordinated delegation |
| **Office** | Real `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv` work through BetterOffice tools: structured read, batch edit, workbook / CSV creation, page render |
| **Implementer** | Code changes from specs (bound to TDD / debugging skills); `edit_batch` for ordered same-file edits |
| **Explorer** | Read-only codebase exploration |
| **Researcher** | Deep research and retrieval |
| **Reviewer** | Code and artifact review |
| **Browser** | Sticky multi-step browser tabs (`browser_*` via CDP) |
| **Computer** | Desktop GUI control — windows, click, type, screenshot (approval-gated) |
| **UI Test** | Diff → auto Markdown specs in **your** project → automate with `browser_*` + `computer` on the Linux desktop sandbox |
| **Data** | CSV / JSON analysis and reporting |
| **GitHub** | Issues, PRs, Actions, releases (bound MCP → `gh` → `git` degrade path) |
| **Danmo Make** | Local image / video / audio generation (separate app via MCP) |
| **Danmo Novel** | Long-form fiction via Danmo Novel MCP: 立项 → 规划 → 细纲 → 写单元 → 定稿 (candidate-accept; separate app) |
| **Blender** | Blender MCP bridge, `bpy` scene control, headless renders, storyboard white-model previz |
| **CodeGraph** (market) | Code intelligence — definitions, references, impact |

Summon a specialist with `@` in the Composer, or just ask in plain language ("delegate to the Office expert…"). Expert chips use **relay** mode — the lead forwards your goal verbatim. Without a chip, Team coordinates and splits work itself. The lead only sees the subagent's report, so the main context stays lean. You can build your own subagents in **Experts**, binding skills, tools, knowledge bases, and connectors.

Beyond experts, the same library hosts **skills** (workflows — brainstorming, debugging, deep-research, git-workflow, mcp-connectors, requesting-code-review, skill-creator, skill-installer, test-driven-development, writing-plans, plus plugin skills) and **connectors** (MCP integrations). Skills install from the market (official catalog / Tech Leads Club / ClawHub) or drop into `~/.danmo-work/skills/`, `~/.agents/skills/`, or a project's skill directories. Connectors ship with plugins and bind per agent. Builtin specialists ship as plugins under `~/.danmo-work/plugins/` with optional `hooks.json` context injection.

### Plan mode

Flip **Plan** in the Composer to keep the turn read-only (plus `create_plan` / `update_plan`). The model publishes Markdown + todos into the right-hand **Plan** panel; **Execute** exits plan mode and prefills the Composer so implementation starts from an agreed plan — not a chat dump that gets lost.

### Native workspace

- **Left rail** — projects and sessions (list / board views), status dots, search, collapse, context actions; **New session** is a draft composer with agent / model pickers.
- **Center** — streamed user / assistant / thinking / tool cards, inline diffs and file-change groups, nested specialist turns, pending-message queue (interject / reorder / delete), composer status chips (Agent running · Browser activity · Computer activity · current plan step), model & effort picker, skill / expert pickers, slash commands, attachments.
- **Right panel** — draggable icon tabs: **Plan**, **Files**, **Memory**, **Tables**, **Changes** (git status + unified / split diff), **Terminal** (PTY with find), **Trajectory** (filterable per-turn event log), **Inspector** (usage, file changes, AI review, pending queue, approvals), **Browser**.
- **Surface polish** — system-blue light / dark theme, reduce-motion support, keyboard navigation and accessible names, platform keybindings, confirm dialogs for destructive actions, i18n (zh / en).

### File panel & document surfaces

Open **Files** on the right to browse the project tree and preview without leaving the session:

- **Markdown** — read view, source view, edit + save, TOC, search, selection copy, Mermaid diagrams (flowchart, sequence, class, state, ER, pie, gantt, mindmap, timeline, journey, quadrant, gitGraph, sankey, block, requirement, xychart, kanban, packet, architecture), math, safe HTML, remote image loader with retry.
- **Code / text / CSV** — virtualized `CodeView` with tree-sitter highlighting, search & replace (case-sensitive / whole-word options), go-to-line, bracket matching, line editing shortcuts, undo / redo, edit + save.
- **PDF** — pure-Rust rendering (hayro), continuous scroll, zoom modes, page rotation, thumbnails + outline, text search, geometric selection and copy, clickable links.
- **Word / Sheet / Slides** — BetterOffice paginated layout, formula recalculation, and rich native editing (styles, tables, comments / revisions, headers & footers, conditional formats, format painter, slide shapes / tables / notes / comments, search & replace), with read-only toggle and save.
- **Image** — zoom / pan / fit.
- **Browser** — "My browser" wry WebView with address bar, zoom, find-in-page, print and **element annotation** (send exact HTML/CSS context to Composer); **Agent browser** live view streams the agent's CDP screencast with reconnect and last-frame retention.
- **Office co-edit loop** — the Office expert edits real files through BetterOffice tools; pre-turn snapshots are recorded, **Changes / Inspector → AI review** shows the diff, and you can accept hunks or revert to the snapshot. The document surfaces themselves edit via BetterOffice edit sessions; the host decides when to save.

### UI tests for apps you build

Danmo Work is the workshop **and** the change-driven UI test runner for **your** Web project:

1. **Ship UI in the project** — pages / SPA as usual (Implementer / Team)
2. **Ask for change-driven tests** — e.g. "根据这次改动写 UI 测试并跑一遍" / `@` **UI Test**
3. **Auto specs from the diff** — expert reads git / working-tree changes, maps UI impact, writes / updates Markdown under the project's `ui-tests/specs/`
4. **Automate with browser + computer use** — `browser_*` (a11y refs) first; headed layout / canvas via `computer` on `runtime.sandbox.profile=desktop`
5. **Evidence back** — `ui-tests/runs/<stamp>/report.md` with per-scenario PASS / FAIL (optional screenshots)

Target your running app via `/api/v1/proxy/…` or static pages via `/api/v1/projects/<id>/raw/…`. Product capability for apps developed with Danmo Work — not an in-repo CI suite for Danmo Work itself. Not Playwright codegen; Web only. Details: [docs/experts.md](docs/experts.md), [docs/agent-desktop-sandbox.md](docs/agent-desktop-sandbox.md).

### Safety

- **Soft gate** — permission modes (`discuss` / `plan` / `interactive` / `auto`); risky commands, desktop control, and external MCP ask before running; approvals render in desktop docks and IM chats
- **Hard sandbox** — OS-level isolation or Podman / Docker container env (`cli` or `desktop` profile); network `deny`, open, or domain allowlist through a loopback proxy; four sandbox modes (`read-only` / `workspace-write` / `danger-full-access`)
- `auto_approve` never silently approves dangerous commands or unsandboxed runs
- Secrets stay in the backend SecretStore; provider catalog responses only expose env variable names and presence, never values

### Channels, remote & automations

- **IM on the same loop** — Feishu, QQ, WeChat, and WeCom connect outbound to your own accounts; progress cards, questions, and approvals appear in-channel. Tools still run on your machine.
- **Remote Hub** — pair this PC with [danmo-hub](https://github.com/danmo-ai/danmo-hub) so remote clients can drive it, even behind NAT.
- **iOS** — the native iPhone client lives in [`ios/`](ios/README.md). It pairs through the Hub and drives this computer; the agent stays on the machine.
- **Automations** — cron and webhook triggers run sessions while you're away.

---

## Install

| Platform | Package |
|----------|---------|
| **macOS** (Apple Silicon) | Homebrew or `.dmg` |
| **Windows** | Setup `.exe` |
| **Linux** (x86_64) | AppImage / `.deb` |

All binaries: [GitHub Releases](https://github.com/danmo-ai/danmo-work/releases/latest).

### macOS

```bash
brew tap danmo-ai/tap
brew install --cask danmo-work
# upgrade: brew update && brew upgrade --cask danmo-work
```

Fallback: `brew tap danmo-ai/danmo-work https://github.com/danmo-ai/danmo-work.git`  
Or download `Danmo.Work_*_arm64.dmg` from Releases. Not Apple-notarized yet — first launch: right-click → **Open**.

### Windows / Linux

- **Windows:** `Danmo.Work_*_x64-setup.exe` — until Authenticode is enabled, SmartScreen may warn → **More info → Run anyway**.
- **Linux:** `chmod +x Danmo.Work_*_amd64.AppImage && ./…` or `sudo apt install ./Danmo.Work_*_amd64.deb` (needs WebKitGTK).

### First run

Open the app, add a provider and LLM API key in **Settings → Providers** (or `~/.danmo-work/config.yaml`), and enable a model. Projects, sessions, memories, and caches live under `~/.danmo-work/`:

```text
~/.danmo-work/
  config.yaml
  work.db              # secrets and provider settings
  store.db             # agent table store (schema-free rows)
  plugins/             # builtin + installed plugins / experts
  skills/              # optional ambient custom skills
  data/                # WORK_DATA_DIR
    agent.db           # Runs, append-only Event Journal, checkpoints, recovery
    product.db         # sessions / turns, memories, knowledge metadata, automations, channels
    knowledge/         # Markdown knowledge base source
    skills/            # skill library (market installs and created skills)
    projects/…
```

Legacy workspaces (`work.db` / `history.db`) can be migrated once with `WORK_RUN_STARTUP_MIGRATION=1`; old LLM keys and provider aliases are not imported.

### From source

Needs sibling [`danmo-ui`](https://github.com/danmo-ai/danmo-ui) and [`danmo-agent`](https://github.com/danmo-ai/danmo-agent) repos next to this checkout. The Rust backend is `server-rust` + embedded `danmo-agent`, and the native Rust UI in `native/` is the product frontend. Then:

```bash
make dev          # Rust backend :7801 + native Rust UI (SSE + composer)
make dev-server   # Rust backend only (:7801)
```

---

## Development

**Prerequisites:** Rust 1.100.1 (pinned in `server-rust/rust-toolchain.toml` and `native/rust-toolchain.toml`) and sibling [`danmo-ui`](https://github.com/danmo-ai/danmo-ui) + [`danmo-agent`](https://github.com/danmo-ai/danmo-agent) repos. Node.js 20 is only needed for release updater signing.

```bash
make dev              # Rust backend :7801 + native Rust UI (SSE + composer)
make dev-server       # Rust backend only (:7801)
make stop             # stop all DQ_DEV processes
make test             # server-rust + native tests
make check            # fmt + clippy + test
mkdir -p ~/.danmo-work && cp config.example.yaml ~/.danmo-work/config.yaml
```

Build, pack, test, env vars, and CI: [`AGENTS.md`](AGENTS.md). Architecture: [`docs/core-design.md`](docs/core-design.md). Screenshot regeneration: [`docs/screenshots/README.md`](docs/screenshots/README.md).

---

## Docs

| Doc | Description |
|-----|-------------|
| [docs/core-design.md](docs/core-design.md) | Agent architecture, tool system, channels, workspace concepts |
| [docs/experts.md](docs/experts.md) | Expert usage, builtin roster, delegation, UI Test |
| [docs/agent-desktop-sandbox.md](docs/agent-desktop-sandbox.md) | Desktop sandbox profile (Chromium CDP + computer + noVNC) |
| [docs/native-browser-preview.md](docs/native-browser-preview.md) | Native browser / computer preview design |
| [docs/native-ui-actions.md](docs/native-ui-actions.md) | Native UI action / button conventions |
| [docs/ui-layer-boundaries.md](docs/ui-layer-boundaries.md) | What lives in `danmo-ui` vs the Work native shell |
| [docs/desktop-signing.md](docs/desktop-signing.md) | Desktop signing, notarization, and updater payloads |
| [docs/media-protocol-design.md](docs/media-protocol-design.md) | danmo-agent media client design (Work integration cancelled) |
| [docs/remote/README.md](docs/remote/README.md) | Remote Hub pairing and tunnel protocol |
| [docs/screenshots/README.md](docs/screenshots/README.md) | Screenshot carousel (README hero) and regeneration |
| [docs/demo/README.md](docs/demo/README.md) | Architecture tour HTML / GIF / MP4 |
| [AGENTS.md](AGENTS.md) | Contributor quick reference |
| [config.example.yaml](config.example.yaml) | Config reference |

## License

[MIT](LICENSE)
