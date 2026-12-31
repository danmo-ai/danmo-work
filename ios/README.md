# Danmo for iOS

Native SwiftUI iPhone client for a paired Danmo Work computer. The phone talks to **danmo-hub** over HTTPS; the Hub reverse-proxies authenticated `/api/*` requests to the computer. The agent, models, tools, files, and execution stay on that computer.

## Open

```bash
python3 ios/scripts/generate_project.py
open ios/Danmo.xcodeproj
```

Default Hub is `https://hub.danmo.work`. For a local Hub, enter `http://127.0.0.1:8443`. Pairing tokens remain in Keychain.

Pairing is typing-free: the desktop Hub settings show a **QR code** and a `danmowork://pair?hub=…&code=…` **pairing link** alongside the numeric code. Scan the QR in the app (扫码配对), paste the link (粘贴配对链接), or tap the link on the phone (URL scheme deep link) — hub URL and code are filled and pairing starts automatically. Manual entry still works.

A Debug build launched with `-DanmoPreview` opens a local sample workspace without pairing. The generated Debug configuration defines `DEBUG`, so this also works from `simctl launch`.

## Mobile workspace

- Projects: create, rename/move, delete, search, browse directories and files.
- Sessions: first-prompt creation, rename, archive (swipe or context menu), swipe-to-delete, search, live running/awaiting-approval status with friendly timestamps, per-session drafts and timeline cache.
- Composer: primary Agent, enabled model, reasoning effort, Plan Mode, multiline text, image-only or text+image turns, on-device image resizing.
- Active work: pause, resume, stop, retry the latest failed or cancelled root turn, pending-message queue, delete or steer queued messages, in-app completion/waiting notices.
- Timeline: Markdown, fenced code with copy, selectable messages, thinking, expandable tool input/output/error, structured ask options plus free text, responsive approvals, reconnecting v2 SSE, pull-to-refresh, jump-to-latest with an unread-row count, completion haptics, and a turn-end changed-files card (tap to read the file on the PC, tap a deletion for its diff) mirroring the IM channel report.
- Session inspector: live plan/todos, project files, image preview, guarded remote text editing, Agent file changes and diffs with one-tap file viewing, usage totals/model breakdown.
- Resource library: cross-session activity, primary agents and experts, skill details, user/project/agent memories with deletion, connection and model information.

Image attachments use the existing inline API contract (PNG/JPEG/WebP/GIF, decoded size at most 10 MiB). No mobile model key or local agent runtime is installed.

## iPhone Duo

Layout is driven by the **offered width**, never device idiom or orientation:

| Offered width | Workspace |
|---|---|
| Below 760pt | One column (Duo outer display and inner portrait) |
| 760–1199pt | Sessions + session detail; project picker stays in the toolbar |
| 1200pt and above | Projects + sessions + session detail |

System `NavigationSplitView` owns navigation and bars. Toolbar items have symbols and titles so iOS can move them to the vertical bar. The composer uses a system bottom safe-area inset in normal poses.

On iOS 27.1+, active `.division` reserved regions drive the fold layout. When a fold is active, workspace navigation collapses to detail-only; the transcript and controls receive the regions on opposite sides of the hinge. Restoring the flat pose restores the width-tier columns. Panes are clipped to their assigned geometry, so long code cannot push content across the fold.

The preview has been checked on the Duo simulator at the outer display, inner portrait, inner landscape, and 130° partial fold. Real-device keyboard, Split View with the bar on either edge, interrupted connectivity, and all hinge angles still require device validation.

## Test

```bash
cd ios && swift test
bash ios/scripts/contract.sh
```

`contract.sh` expects a sibling `../danmo-hub` (or `DANMO_HUB_ROOT`) containing its `scripts/fakeconnector` test helper. It starts a mock PC API, dev Hub and connector, then pairs and calls projects, sessions, timeline, send, approval and ask.

## Transport boundary

The current app uses authenticated HTTPS/SSE. A remote interactive terminal needs verified bidirectional WebSocket forwarding through danmo-hub plus an iOS VT renderer; it is not represented as available before that transport is validated. Background push notifications likewise require a server push channel; current notices are in-app.
