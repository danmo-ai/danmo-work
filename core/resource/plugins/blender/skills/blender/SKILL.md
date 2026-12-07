---
name: blender
source: builtin
description: >-
  Operate Blender reliably: install and connect the local MCP bridge, drive bpy
  scenes over the socket or headless CLI, verify framing numerically, and render
  frame-accurate exports. Use for Blender setup, scene control, or rendering —
  not for storyboard/previz SOP (that is the white-model-previz skill).
license: MIT
compatibility: Requires Blender 3.x+ and uvx; ffmpeg/ffprobe for export verification
metadata:
  author: danmo
  version: "1.0.0"
  category: creative
---

# Blender

Two halves must both work: an **MCP server** the client spawns, and an **addon
server** inside Blender. Almost every failure is one of those halves, not the
scene code.

## Tools (suffix)

Call with full names from the tool list (`mcp_blender_<tool>`). Short names below
are the action suffix only.

| Tool | Role |
|------|------|
| `get_addon_status` | Probe connection: Blender version, addon version, enabled libs |
| `get_scene_info` | Scene summary — objects, transforms, materials |
| `look` | Visual check: `viewport`, `camera`, `angles`, `frames`, with shading modes |
| `execute_blender_code` | Run Python in the live session |
| `search_assets` / `import_asset` | Poly Haven / Sketchfab / Poly Pizza |
| `generate_3d` | Text/image → mesh via external providers (paid keys) |

## Order of operations

1. `get_addon_status` — if it does not answer, stop and use
   `references/setup.md`; do not write scene code against a dead socket.
2. `get_scene_info` — know what already exists before adding anything.
3. Small `execute_blender_code` patches, one concern at a time.
4. Verify each patch: `get_scene_info` for state, `look` for framing, numeric
   projection for anything a screenshot could flatter.
5. Save, then render headless per `references/render.md`.

## References

- `references/setup.md` — uv, addon install/enable, port 9876, official addon
  alternative, restart timing.
- `references/control.md` — scene queries, naming, proxies and parenting,
  cameras, visibility/exposure, minimal patches.
- `references/render.md` — Blender 5.x output settings, PNG sequences, headless
  workers, chunking, ffprobe, atomic rename.
- `references/blender-5x.md` — API traps: enums via RNA, layered Actions,
  `world_to_camera_view`, per-object `hide_render`, depsgraph.
- `references/troubleshooting.md` — `uvx` not found, connection refused, port
  collisions, stale caches, conda Python.
- `references/mcp-landscape.md` — why this server, how the four options compare.

## Hard rules

1. Success from `execute_blender_code` is not verification. Verify state and
   framing separately.
2. Never assume the connection; probe it.
3. One addon server per port. Two enabled addons on 9876 cannot both work.
4. Save before bulk edits; never overwrite the user's `.blend`.
5. Long renders run headless, in chunks, validated by `ffprobe`.
6. Do not silently disable features. If the pinned Blender cannot do something,
   fail loud.
