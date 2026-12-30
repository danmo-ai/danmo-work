# Selective security review checks

Apply only checks relevant to the actual code and architecture. This file is a
review aid, not a list that must appear in the report.

## Authentication, authorization, and tenancy

- Is identity established by trusted server-side state rather than client input?
- Is every object, function, and state transition authorized, including read,
  update, delete, export, bulk, asynchronous, and administrative variants?
- Are tenant and ownership constraints derived on the server and applied to
  every relevant query, cache key, file key, and downstream request?
- Can identifiers, roles, fields, or mass-assigned attributes change the
  principal, owner, tenant, or privilege level?
- Do error, disabled-user, token-expiry, and missing-policy paths fail closed?
- Can default, test, debug, impersonation, or recovery behavior bypass controls?

## Injection and dangerous interpretation

- Trace SQL/NoSQL queries, shell commands, templates, expression evaluators,
  LDAP queries, dynamic imports, and deserializers from source to interpretation.
- Distinguish structural parameterization from incomplete escaping or quoting.
- Check query fragments, identifiers, ordering, paths, arguments, environment,
  and template context—not only obvious scalar values.
- Verify that fixes apply to all encodings and parser boundaries involved.
- Check unsafe deserialization and dynamic type construction even when code
  execution is not immediately adjacent to the entry point.

## Files, archives, uploads, and paths

- Can user input select an absolute path, traverse directories, follow a symlink,
  or escape a configured root after normalization?
- Are archive entries, extraction targets, overwrite behavior, and links safe?
- Are upload type, content, size, filename, storage location, and later serving
  behavior constrained independently of client-provided metadata?
- Do reads, writes, deletes, renames, and downloads enforce the same ownership
  and path rules?
- Avoid recommending string-prefix checks as a substitute for canonical path
  containment and filesystem-aware handling.

## Network requests and SSRF

- Can untrusted input influence scheme, host, port, path, credentials, headers,
  redirect targets, or connection reuse?
- Are all redirect hops and resolved addresses checked, including alternate IP
  forms and internal/link-local destinations where those are out of scope?
- Can the request reach metadata, management, or internal services, or leak
  credentials across origins?
- Are response size, timeout, content type, and error handling relevant to the
  concrete impact?

## Web and session security

- Does untrusted data reach HTML, JavaScript, CSS, URLs, or other browser
  contexts without context-appropriate handling?
- Are state-changing requests protected against cross-site initiation where the
  authentication model requires it?
- Do CORS, postMessage, websocket, callback, and redirect checks use exact
  trusted origins rather than substring or suffix assumptions?
- Are cookies, tokens, logout, rotation, and session fixation handled safely?
- Report headers only when their absence enables a concrete issue in scope.

## Secrets, sensitive data, and cryptography

- Are credentials, tokens, personal data, or internal details exposed in source,
  logs, errors, traces, analytics, URLs, responses, or client-side state?
- Redact any discovered value in the report and cite only its location.
- Are random values generated with the correct cryptographic primitive and
  sufficient lifecycle protections?
- Is standard cryptography used correctly, including nonce/IV handling,
  authentication, key separation, and certificate verification?
- Is sensitive data retained or exposed beyond its intended audience and scope?

## Business logic, concurrency, and supply chain

- Can callers skip or reorder workflow states, replay operations, tamper with
  amounts/quantities, or race balance, inventory, quota, or permission checks?
- Are server-side invariants authoritative when clients provide calculated
  prices, totals, status, or approval fields?
- Do new dependencies, install hooks, CI changes, remote scripts, or update
  mechanisms introduce an untrusted code-execution path?
- Are third-party artifacts pinned and authenticated where the surrounding
  project already requires integrity controls?
