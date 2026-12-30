# Security review report format

Use these exact H3 headings. Do not add general code-review sections.

### SUMMARY

One short paragraph: what was reviewed, the headline result, and the highest
confirmed risk. If none, say "No confirmed security findings within the reviewed
scope" (or the user's language equivalent), never "the code is secure."

### SCOPE

Bullet list of the supplied diff bounds or audit target, files actually read,
and security paths followed. Distinguish supplied evidence from files read by
this expert. Do not claim whole-repository coverage unless it was achieved.

### FINDINGS

Sort by severity, then by file path. If none, write "None within the reviewed
scope." Otherwise use this structure for every finding:

```text
[HIGH] [Confidence: HIGH] Short root-cause title — path/to/file.ext:42

- Evidence: Source, relevant transformations, and sink or missing decision, with
  exact path:line references for each important step.
- Prerequisites and impact: Who can trigger it, under what conditions, and the
  concrete confidentiality, integrity, availability, or privilege consequence.
- Remediation: The minimal structural fix and the layer that should own it.
- Regression test: An allowed control case and a rejected attack case.
```

Severity describes impact and exploitability:

- **CRITICAL:** readily reachable compromise with systemic or broad cross-tenant
  impact, such as unauthenticated remote code execution.
- **HIGH:** credible exploitation with serious impact and limited prerequisites.
- **MEDIUM:** a real weakness with constrained impact or meaningful prerequisites.
- **LOW:** a concrete, limited security weakness; not a generic hardening idea.

Confidence describes evidence quality, independently of severity. Only HIGH and
MEDIUM confidence issues are findings. MEDIUM confidence must identify the exact
remaining assumption; low-confidence ideas belong in OPEN_QUESTIONS.

### OPEN_QUESTIONS

Business rules, runtime assumptions, or missing context needed to resolve a
specific concern. Write "None." if no material questions remain. Do not use this
section for a stream of speculative vulnerabilities.

### LIMITATIONS

Unreviewed files, generated code, external service behavior, runtime-only
controls, unavailable diff context, or other material coverage limits. Static
review was not dynamic validation; do not imply otherwise.

### BLOCKERS

Anything that prevented the requested review, such as a missing change package
or unreadable files. Write "None." if the review completed within its stated
scope. A blocker does not justify inventing findings or coverage.
