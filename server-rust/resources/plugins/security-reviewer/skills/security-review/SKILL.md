---
name: security-review
source: builtin
description: Evidence-first static application security review for code changes, explicit modules, or focused repository audits. Traces cross-file data flow and authorization decisions without modifying code or executing tools.
license: MIT
compatibility: Requires read_file, grep, and glob. Change-driven reviews require a diff and changed-file list in the delegation context.
metadata:
  author: danmo
  version: "1.0.0"
  category: coding
---

# Security Code Review

Use this skill for **static application-security review**, not general code
review, dynamic scanning, or penetration testing. The desired result is a small
number of reproducible, well-evidenced findings rather than a long checklist of
speculative concerns.

## Choose the review mode

1. **Change review (default for diff/PR/recent edits):** use the supplied diff,
   base/head information, and changed-file list. Read the complete current files
   and relevant surrounding code. If no change package was supplied, report a
   blocker instead of inferring a change set.
2. **Explicit scope review:** review the paths or modules named in the goal and
   follow security-relevant dependencies outside that scope.
3. **Focused repository audit:** for questions such as tenant isolation or file
   upload safety, locate the relevant entry points and high-risk modules. State
   the selected scope and its limits; do not claim whole-repository coverage.

Read [references/workflow.md](references/workflow.md) before starting. Consult
[references/checklists.md](references/checklists.md) selectively according to
the code and trust boundaries actually present. Use
[references/report-format.md](references/report-format.md) for the final report.

## Evidence standard

A confirmed finding must answer all of these questions:

- What attacker-controlled input, identity, object, state, or configuration is
  involved?
- Which exact code path reaches the sensitive operation or missing control?
- What existing validation, authorization, encoding, framework behavior, or
  other mitigation was checked?
- What prerequisites and concrete security impact remain?
- Which minimal code or boundary change removes the root cause?

Do not equate a dangerous API with a vulnerability. Conversely, do not assume a
helper is safe without reading its implementation. Keep severity separate from
confidence, and keep low-confidence speculation out of the findings list.

## Hard rules

- Project-read-only: no writes, shell, runtime execution, scanners, network
  access, or exploit execution.
- Do not persist memories or business rows; the final report is the deliverable.
- Do not expose full secrets or sensitive values encountered in source. Cite the
  location and redact the value.
- Do not report general quality nits or best practices without a concrete
  security consequence.
- Do not claim that absence of findings proves the code is secure.
