# Danmo for iOS

Native iPhone client for a paired Danmo Work computer. The phone talks to **danmo-hub** over HTTPS. Hub reverse-proxies `/api/*` to the computer. The agent, tools, and files stay on that computer.

The binary tunnel (`/v1/connector`) is only used by the PC. This app uses the same Hub HTTPS surface as the built-in mobile web client:

1. `POST /v1/pair/exchange` with the pairing code from Danmo Work › Settings › Danmo Hub.
2. `Authorization: Bearer <token>` on `/api/v1/*` and `/api/v2/*`.
3. Session transcript from `GET /api/v2/sessions/:id/timeline` and `GET /api/v2/sessions/:id/timeline/stream`.

## Open

```bash
python3 ios/scripts/generate_project.py
open ios/Danmo.xcodeproj
```

Default Hub is `https://hub.danmo.work`. For a local Hub, enter `http://127.0.0.1:8443` (local networking is allowed).

## iPhone Duo

The workspace uses `NavigationSplitView`: one pane on a compact width, including the Duo outer display, and projects, sessions, and the session side by side on a regular width inner display. The app supports portrait and landscape. Toolbar items use a symbol and a title so the system can place them on the vertical bar. When the fold is active, the transcript and the composer stay on opposite sides of the hinge.

A Debug build launched with `-DanmoPreview` shows a local sample workspace without pairing. Use that to check layout on the iPhone Duo simulator.

## Test

```bash
cd ios && swift test
bash ios/scripts/contract.sh
```

`contract.sh` expects a sibling checkout at `../danmo-hub` (or `DANMO_HUB_ROOT`). It starts a mock PC API, a dev Hub, and the Hub fake connector, then pairs and calls projects, sessions, timeline, send, approval, and ask.
