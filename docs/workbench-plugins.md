# Plugin workbenches

A workbench is a UI component of an installed plugin. It does not introduce a
second application runtime or a domain-specific backend.

## Declaration

A plugin declares workbenches under `extensions["ai.danmo.work"].workbenches` in
`plugin.json`. Each entry has an `id`, display metadata, a relative `entry` such as
`workbench/dist/index.html`, and `defaultSkills`. Entry and icon paths must resolve
to files inside the plugin root. The existing `GET /api/v1/plugins` response exposes
them as `components.workbenches`.

Native owns the catalog, project selection and Surface lifecycle. The shared
`danmo-webview::ExtensionView` owns only the chrome-less platform WebView,
rect/visibility synchronization and IPC transport.

## Data boundary

Workbench reads and writes use only the existing project Files REST API and
scoped Tables REST API. There are no plugin-specific business routes, Jobs,
Artifacts or AgentRuns APIs.

File reads return a SHA-256 `revision`. Workbench writes send the camelCase
`baseRevision`; a stale revision returns `409 Conflict` and the editor keeps its
dirty draft. File replacement uses an atomic temporary-file persist. Existing
Agent file tools independently enforce their read-before-write freshness check.

Table rows have a top-level numeric `revision`. Updates accept `baseRevision` and
perform a conditional SQLite update, incrementing the revision on success. The
`table_upsert` Agent tool exposes the same `baseRevision` field. Namespaced table
names such as `novel.books` are supported.

Editable prose belongs in Files. Tables hold only indexes and metadata; do not
mirror content revisions or derived word counts into table rows.

## Composer bridge

A workbench may send only this IPC message:

```json
{
  "version": 1,
  "type": "composer.insert",
  "text": "Continue the selected chapter",
  "skills": ["novel-workbench"]
}
```

Native validates the message, intersects skills with the workbench's declared
`defaultSkills`, appends rather than replaces an existing draft, focuses the
Composer and leaves submission to the user. The active project comes from Native,
not from the message. There is deliberately no `autoSend`, shell, arbitrary
navigation or generic command bridge.

The built-in `danmo-novel` plugin is the reference implementation. Its
`novel-workbench` skill uses only generic file/table tools; the older
MCP-based `danmo-novel` production workflow remains a separate capability.
