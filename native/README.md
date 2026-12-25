# danmo-work native UI

Product desktop shell built with Rust + [`danmo-ui`](https://github.com/danmo-ai/danmo-ui).
This is **product UI**, not the shared design system: chat/tool workflow
primitives live in `src/widgets/`, while layout, controls, Markdown and tokens
come from `danmo-ui`. Layer rules: [docs/ui-layer-boundaries.md](../docs/ui-layer-boundaries.md).

## Status

The native shell is the product frontend. It talks to the Rust REST backend
over `/api/v1` and does not own the agent loop, model catalog, or schema.

- Session list grouped by project: list / board views, search, status dots, context actions
- New session draft composer with agent / model pickers; new project dialog
- Turns, SSE live events, pending-message queue (steer / reorder / delete)
- Composer: model and effort picker, skill / expert pickers, slash commands, attachments, Plan mode
- Approvals and `ask_user` docks, including option rows, free text, and form-field hints
- Right workspace tabs: Plan, Files, Memory, Tables, Changes, Terminal, Trajectory, Inspector, Browser
- Files: project tree with read / edit / save for Markdown, source, and plain text; PDF, Word, Sheet, Slides, and images
- Changes: git status plus unified / split diff; Inspector: usage, file changes, AI review
- Settings: providers (API key, environment, local, GitHub Copilot device OAuth), runtime / sandbox, channels, Hub pairing, market sources, appearance, signed updates
- Browser panel: user WebView plus Agent browser live preview; Computer desktop preview window

Secrets stay in the backend. Provider catalog responses expose env variable
names and presence, never values.

## Run

Needs the sibling `danmo-ui` and `danmo-agent` repositories (path
dependencies `../../danmo-ui/crates/danmo-ui`, `../../danmo-agent/crates/model-types`).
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
