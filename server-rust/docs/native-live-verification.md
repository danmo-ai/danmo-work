# Native live verification against embedded Rust REST

Date: 2026-12-15

## Setup

- Started `server-rust` on `127.0.0.1:7802` without agentd.
- Used an isolated temporary Go `work.db` / `history.db` and project directory; no user database or running Go backend was modified.
- Ran the explicit one-time migration into empty `product.db`, `agent.db`, and FileSettings.
- Fixture contained one completed session/turn, six stream events, turn-log history, one `llm.usage` event, one project Memory, a real Git repository with a modified `note.txt`, and an empty Table Store.
- Native used `DQ_BACKEND_URL=http://127.0.0.1:7802/api/v1` and the installed Rust `1.100.1` toolchain.

## Passed Native `api_live` tests

A follow-up isolated fixture with a migrated `file_changes` row also passed.

1. `reads_sessions_turns_and_events`
2. `sse_backfill_delivers_events`
3. `reads_project_files`
4. `reads_git_changes_and_diff`
5. `builds_trajectory_from_live_events`
6. `reads_memories_and_tables`
7. `reads_git_branches`
8. `reads_session_usage_and_file_changes`

Observed values included one migrated turn, six events, one non-empty trajectory group, a 117-byte Git patch, one Memory, branch `main`, and one path-level file change. The file-change test reported 16 total tokens, one turn, and one file change.

Additional HTTP checks passed for `/version`, Session Usage (16 total tokens / one call / one turn), Usage Series, and empty Session Activity.

## Not covered by this run

- Visual Native layout or interaction; these were headless API/SSE tests.
- New model-backed turns against a live provider.
- Knowledge, Skills, Plugins, MCP, Automations, and LLM-config module endpoints.
- Legacy Terminal WebSocket test; Native's local PTY was not changed.
- Full historical Go/Rust differential parity (legacy oracle removed).

The macOS linker emitted its existing compact-unwind `__eh_frame` size warning; all seven tests passed.