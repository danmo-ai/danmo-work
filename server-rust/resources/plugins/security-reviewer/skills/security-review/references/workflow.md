# Security review workflow

## 1. Establish scope and intent

Record the supplied base/head or diff bounds, changed paths, explicit modules,
or focused audit question. Identify the intended business behavior before
judging whether a security control is missing.

For change reviews, require a diff and changed-file list from the delegation
context. The diff identifies what changed; complete files and cross-file reads
establish whether the change is actually safe. For large changes, stay on the
security-relevant paths and record any unreviewed portions under LIMITATIONS.

## 2. Map assets, entry points, and trust boundaries

Identify only what is relevant to the scope:

- users, tenants, roles, sessions, service identities, and ownership rules;
- HTTP/RPC/IPC handlers, jobs, hooks, parsers, uploads, and callbacks;
- secrets, personal data, files, financial/state transitions, and privileged
  operations;
- boundaries between user input and databases, shells, templates, filesystems,
  network clients, deserializers, or authorization decisions.

Read project guidance and nearby tests when they clarify intended behavior.
Treat assertions in comments and documentation as claims to verify in code.

## 3. Trace complete security paths

For each credible concern, follow the path in both directions:

- **Forward:** source → transformations/validation → sensitive sink or decision.
- **Backward:** sensitive sink/decision → every in-scope caller → external entry.

Read authentication and authorization middleware, helper implementations,
framework configuration, and adjacent canonical implementations. Look for
alternate paths such as background jobs, bulk endpoints, admin routes, exports,
or websocket/RPC handlers that bypass a control present on the main path.

Check controls on the complete path, including controls added by frameworks.
Do not report a finding merely because a dangerous function appears; do not
dismiss a finding merely because validation exists somewhere without proving
that it covers this path.

## 4. Triage and deduplicate

For each candidate:

1. State the exploit prerequisites and resulting impact.
2. Assign severity from impact and exploitability.
3. Assign confidence from direct code evidence. Only HIGH or MEDIUM confidence
   issues belong in FINDINGS.
4. Merge multiple symptoms with the same missing root control.
5. Move unresolved business/runtime ambiguity to OPEN_QUESTIONS.
6. Drop general hardening suggestions that lack a concrete security consequence.

Prefer a minimal, structural remediation at the correct trust boundary. Do not
recommend stacking encoding, blocklists, or permission checks at random call
sites when a shared boundary should own the control.

## 5. Recommend verification

For every finding, suggest a focused regression test that distinguishes safe
and unsafe behavior. Include both an allowed control case and a rejected attack
case where applicable. These are recommendations only: no tests or exploit
payloads are executed by this expert.
