---
name: danmo-sec
source: builtin
description: Operate the Danmo Sec AppSec control plane from Danmo Work Native through the bound MCP connector. Use for authorized passive scans, findings, cancellation, audit and SARIF; not for ad-hoc local review or active exploitation.
license: MIT
compatibility: Requires the danmo-sec-mcp executable on PATH and a reachable Danmo Sec API. Uses mcp_danmo_sec_* tools.
metadata:
  author: danmo
  version: "0.1.0"
  category: coding
---

# Danmo Sec Native workflow

Use the full MCP names `mcp_danmo_sec_<action>`. This expert is a thin client:
Danmo Sec owns Engagement, Scan, Finding, evidence, audit and report state.

## Choose the correct path

- Ad-hoc code review without a control-plane record: use the local `security-reviewer` expert instead.
- Durable authorized scan, organization findings, audit or SARIF: use this skill.
- Active network validation or exploit execution: not available in M0; do not emulate it with shell or HTTP.

## Tool actions

| Action suffix | Purpose |
|---------------|---------|
| `project_list` / `project_create` | Read or create project + repository binding |
| `engagement_create` | Create a passive, expiring Engagement |
| `scan_list` / `scan_start` / `scan_get` / `scan_cancel` | Scan lifecycle |
| `finding_list` | Read confirmed project findings |
| `audit_list` | Read transactional audit events |
| `sarif_get` | Fetch the complete SARIF 2.1.0 report |

## Workflow

1. **Resolve context** with `project_list`. Match the exact project/repository from results. If absent and the user requested setup, use `project_create` with an explicit path inside the server's allowed root.
2. **Authorization** — use an existing valid Engagement supplied in the goal, or create a passive one with `engagement_create`. Do not invent IDs or infer production authorization.
3. **Start** with `scan_start`. Provide a focused goal. `idempotencyKey` may be omitted; the bridge generates one. Always return the resulting Scan ID.
4. **Wait** by polling `scan_get` with a short backoff. Stop at completed/failed/cancelled. Do not repeatedly start the same scan to poll it. On cancellation, verify the terminal state instead of claiming it instantly.
5. **Read results** with `finding_list`; `sarif_get` when a report is requested. Use `audit_list` to verify the corresponding events when relevant.
6. **Repair handoff** — report Finding IDs, path:line, remediation and regression test to the parent. The parent may delegate implementation and then use Danmo Sec for a later review. Do not edit source here.

## Failure rules

- MCP `isError=true` is a failed tool call; read the text and report it.
- Authentication, unavailable connector, dirty Git worktree and expired Engagement are blockers, not empty results.
- Empty findings mean only no confirmed findings within scope, never proof of security.
- Do not expose access tokens or sensitive evidence in the final response.

## Output format (mandatory)

### SUMMARY
What was requested and the actual outcome.

### SCAN
Scan ID, status, repository revision and summary; write "None." if no scan was created.

### FINDINGS
Finding IDs, severity, path:line and concise impact; write "None within the reviewed scope." when empty.

### ARTIFACTS
SARIF content or audit/report references requested by the user; otherwise "None."

### BLOCKERS
Real connector/auth/policy/execution blockers, or "None."
