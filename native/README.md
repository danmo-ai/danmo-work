# danmo-work native UI

Product desktop shell built with Rust + [`danmo-ui`](../../danmo-ui). This is
**product UI**, not the shared design system: chat/tool workflow primitives live
in `src/widgets/`, while layout, controls, Markdown and tokens come from
`danmo-ui`.

## Status

- Session list grouped by project: `GET /sessions` + `GET /projects` + `/sessions/activity`, collapsible groups, search, status dots/badges, 4-session preview with show-more
- Context menus: archive/delete sessions, rename/delete projects (delete asks for confirmation)
- New session: draft composer with agent/model pickers, creates via `POST /sessions` (first message starts turn 1)
- New project dialog: name + optional directory, creates via `POST /projects`
- Collapsible left rail (48px strip: new session, expand, search)
- Settings: Provider connection/model enablement, full search/runtime forms, live channel routing and credentials (Weixin/Feishu/Wecom/QQ), Hub pairing, editable market sources, appearance and signed updates. Phase-one Provider auth is API Key only. Secrets are masked and stay in the backend; editable pages share validation, pending state and ⌘S. Uses the `/model-*`, `/channels/*`, `/remote/*`, `/config` and `/search/config` APIs
- Image attachments: add by path or drag-and-drop into the window, inline base64 sent with `/sessions` and `/turns`
- Turns: `GET /api/v1/sessions/:id/turns`
- Live events: SSE `GET /api/v1/sessions/:id/events?since_seq=…` (backfill + live)
- Composer: `POST /api/v1/sessions/:id/turns` for session turns
- Approvals: `permission.ask` events render approve-once / approve-session / reject actions (`POST /approvals/:id/decide`)
- Ask user: `ask_user.pending` renders options, free text and form hints (`POST /asks/:id/resolve`)
- Pending queue: list / enqueue / steer / delete / clear (`/sessions/:id/pending`); Composer has a queue action
- Plan panel: parse `create_plan` / `update_plan` tool events, render plan Markdown + todo progress, prefill the Composer
- File tab: browse project directories (`/projects/:id/files`) and preview Markdown / code / text files read-only
- Changes tab: git branch / ahead / behind, file status list, unified patch viewer (`/git-changes`, `/git-diff`)
- Trajectory tab: per-turn event log derived client-side from buffered events (tool calls merged by `callId`, filter, fold tools)
- Right workspace icon tabs: plan / files / memory / tables / changes / terminal / trajectory / inspector
- Memory tab: `/memories` list with scope badges and delete confirmation
- Tables tab: `/tables` + `/tables/:table/rows` browsing
- Product modules: Workers, Knowledge, Skills, Plugins, MCP, Automations, Usage (`/usage/*` charts via danmo-ui `egui_plot` components)
- Fixed session header with cancel / resume turn actions (`DELETE|POST /sessions/:id/turns/:turnId`)
- Inspector: per-session usage (`/sessions/:id/usage`) and file-tool changes (`/sessions/:id/file-changes`)
- Inspector, command palette, theme presets, streaming Markdown rendering

The engine, REST handlers and schema are **untouched**. The native shell only
consumes the existing public API.

Not migrated yet: file writes, settings writes / provider OAuth,
rich `ask_user` form widgets.

## Run

Needs the sibling `danmo-ui` and `danmo-agent` repositories (path
dependencies `../../danmo-ui/crates/danmo-ui`, `../../danmo-agent/crates/llm-types`).
From the repo root:

```bash
make dev          # starts backend on :7801 if needed, then the native window
```

Or run the backend separately and start the shell:

```bash
DQ_BACKEND_URL=http://127.0.0.1:7801/api/v1 \
  cargo run --manifest-path native/Cargo.toml
```

`DQ_BACKEND_URL` defaults to `http://127.0.0.1:7801/api/v1`.

## Tests

```bash
cd native
cargo test                      # headless UI smoke tests (demo data)
cargo test -- --ignored         # live read + SSE against a running backend
```

Native is the product UI; the Rust REST backend lives in `server-rust/`.