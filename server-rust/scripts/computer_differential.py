#!/usr/bin/env python3
"""Go/Rust computer tool runtime differential with a fake macOS helper."""
import argparse
import base64
import json
import os
import shutil
import sys
import tempfile
import time

import rest_differential as rd
import turn_differential as td

HELPER_SOURCE = r'''#!{python}
import json, os, sys
args = sys.argv[1:]
log = os.environ.get("DQ_MOCK_LOG")
if log:
    with open(log, "a") as handle:
        handle.write(json.dumps({{"cmd": "helper", "args": args}}) + "\n")
if not args:
    sys.exit(1)
state = {{}}
state_path = os.environ.get("DQ_MOCK_STATE")
if state_path:
    try:
        with open(state_path) as handle:
            state = json.load(handle)
    except Exception:
        state = {{}}
if args[0] == "probe":
    print(state.get("probe", "screen=1 accessibility=1"))
elif args[0] == "displays":
    for display in state.get("displays", [[1, 0, 0, 1280, 800]]):
        print("\t".join(str(part) for part in display))
elif args[0] == "windows":
    print("101\t501\tTextEdit\t100\t120\t400\t300\tNotes")
    print("102\t502\tBrowser\t700\t80\t500\t600\tShop")
elif args[0] == "cursor":
    print("50,60")
'''

SCREENSHOT_SOURCE = r'''#!{python}
import json, os, struct, sys, zlib
args = sys.argv[1:]
rect = (0, 0, 10, 10)
path = args[-1] if args else ""
if "-R" in args:
    idx = args.index("-R")
    if idx + 1 < len(args):
        try:
            rect = tuple(int(part) for part in args[idx + 1].split(","))
        except Exception:
            pass
log = os.environ.get("DQ_MOCK_LOG")
if log:
    logged = [("<tmp>" if "-R" not in args or arg != args[-1] and arg.endswith(".png") else arg) for arg in args]
    with open(log, "a") as handle:
        handle.write(json.dumps({{"cmd": "screencapture", "args": logged}}) + "\n")
width, height = max(1, rect[2]), max(1, rect[3])
raw = b"\x00" + bytes([230, 230, 230]) * width
data = zlib.compress(raw * height, 6)
def chunk(kind, payload):
    return struct.pack("!I", len(payload)) + kind + payload + struct.pack("!I", zlib.crc32(kind + payload) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack("!IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", data) + chunk(b"IEND", b"")
with open(path, "wb") as handle:
    handle.write(png)
'''

OSASCRIPT_SOURCE = r'''#!{python}
import json, os, sys
args = sys.argv[1:]
log = os.environ.get("DQ_MOCK_LOG")
if log:
    with open(log, "a") as handle:
        handle.write(json.dumps({{"cmd": "osascript", "args": args}}) + "\n")
'''


def write_scripts(bin_dir):
    os.makedirs(bin_dir, exist_ok=True)
    for name, source in [
        ("dq-darwin-input", HELPER_SOURCE),
        ("screencapture", SCREENSHOT_SOURCE),
        ("osascript", OSASCRIPT_SOURCE),
    ]:
        path = os.path.join(bin_dir, name)
        with open(path, "w") as handle:
            handle.write(source.format(python=sys.executable))
        os.chmod(path, 0o755)


def read_log(path):
    if not os.path.exists(path):
        return []
    entries = []
    with open(path) as handle:
        for line in handle:
            line = line.strip()
            if line:
                entries.append(json.loads(line))
    return entries


def sanitize_tool_events(server, session_id):
    status, payload, _ = server.request("GET", f"/sessions/{session_id}/events/poll?since=0")
    if status != 200:
        raise RuntimeError(f"events poll failed: {status}")
    events = json.loads(payload.decode("utf-8"))
    normalized = rd.normalize(events, server.base_paths)
    out = []
    for event in normalized:
        if not isinstance(event, dict):
            continue
        if "tool" not in str(event.get("type") or ""):
            continue
        if isinstance(event.get("sessionId"), str):
            event["sessionId"] = "<sid>"
        if isinstance(event.get("turnId"), str):
            event["turnId"] = "<turn>"
        if isinstance(event.get("createdAt"), str):
            event["createdAt"] = "<time>"
        payload = event.get("payload")
        if isinstance(payload, dict):
            parts = payload.get("parts")
            if isinstance(parts, list):
                for part in parts:
                    if isinstance(part, dict) and part.get("type") == "image":
                        part["data"] = "<image>"
            meta = payload.get("meta")
            if isinstance(meta, dict) and meta.get("op") in ("screenshot", "zoom"):
                if "bytes" in meta:
                    meta["bytes"] = "<bytes>"
        out.append(event)
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="computer-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="computer-diff-catalog-")
    mock = td.MockLlm()
    go = rust = None
    try:
        with open(os.path.join(catalog_dir, "openai.json"), "w") as handle:
            json.dump({
                "id": "openai", "name": "OpenAI", "env": [],
                "models": {
                    td.CATALOG_MODEL: {
                        "id": td.CATALOG_MODEL, "name": "GPT-4o", "release_date": "2025-01-01",
                        "modalities": {"input": ["text"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    },
                    "gpt-4o-vision": {
                        "id": "gpt-4o-vision", "name": "GPT-4o Vision", "release_date": "2025-01-01",
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    },
                },
            }, handle)
        bin_dirs = {}
        logs = {}
        for side in ("go", "rust"):
            bin_dirs[side] = os.path.join(tmp, f"bin-{side}")
            write_scripts(bin_dirs[side])
            logs[side] = os.path.join(tmp, f"actions-{side}.log")
        state_path = os.path.join(tmp, "mock-state.json")
        def set_state(**values):
            state = {
                "probe": "screen=1 accessibility=1",
                "displays": [[1, 0, 0, 1280, 800]],
            }
            state.update(values)
            with open(state_path, "w") as handle:
                json.dump(state, handle)
        set_state()
        common_env = {"WORK_AUTO_APPROVE": "true", "DQ_MOCK_STATE": state_path}
        go_env = dict(common_env)
        go_env.update({
            "DQ_DARWIN_INPUT": os.path.join(bin_dirs["go"], "dq-darwin-input"),
            "DQ_MOCK_LOG": logs["go"],
            "PATH": f"{bin_dirs['go']}:{os.environ.get('PATH', '')}",
        })
        rust_env = dict(common_env)
        rust_env.update({
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "DQ_DARWIN_INPUT": os.path.join(bin_dirs["rust"], "dq-darwin-input"),
            "DQ_MOCK_LOG": logs["rust"],
            "PATH": f"{bin_dirs['rust']}:{os.environ.get('PATH', '')}",
        })
        go = rd.Server("go", args.go_bin, go_env, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, rust_env, [], os.path.join(tmp, "rust.log"))
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)
        passed = 0
        failures = []

        def compare(label, go_value, rust_value):
            nonlocal passed
            if go_value == rust_value:
                passed += 1
                print(f"PASS {label}")
            else:
                failures.append(label)
                print(f"FAIL {label}")
                print("  go  :", json.dumps(go_value, ensure_ascii=False, sort_keys=True)[:4000])
                print("  rust:", json.dumps(rust_value, ensure_ascii=False, sort_keys=True)[:4000])

        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            if status != 200:
                raise RuntimeError(f"{side} config get failed: {status}")
            runtime = cfg.setdefault("runtime", {})
            runtime["autoApprove"] = True
            computer = runtime.setdefault("computer", {})
            computer["enabled"] = True
            computer["target"] = "host"
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} config put failed: {status} {updated}")
        model_configs = [{"model": "gpt-4o-vision", "vision": True}]
        gs, gn, _ = e2e.request("go", "PUT", "/model-configs", model_configs)
        rs, rn, _ = e2e.request("rust", "PUT", "/model-configs", model_configs)
        compare("computer.model_configs", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        agent_body = {
            "id": "computer-agent", "name": "Computer Agent", "description": "Computer parity",
            "persona": "computer", "mode": "primary", "systemPrompt": "Use computer tool.",
            "steps": 40, "skillIds": [],
            "tools": [{"toolId": "computer", "riskLevel": "high"}],
            "mcpServers": [], "knowledgeIds": [], "canDelegate": False,
        }
        gs, gn, _ = e2e.request("go", "POST", "/agents", agent_body)
        rs, rn, _ = e2e.request("rust", "POST", "/agents", agent_body)
        compare("computer.agent.create", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        gs, gn, _ = e2e.request("go", "GET", "/computer/status")
        rs, rn, _ = e2e.request("rust", "GET", "/computer/status")
        compare("computer.status.enabled", {"status": gs, "body": gn}, {"status": rs, "body": rn})
        set_state(probe="screen=0 accessibility=1")
        gs, gn, _ = e2e.request("go", "GET", "/computer/status")
        rs, rn, _ = e2e.request("rust", "GET", "/computer/status")
        compare("computer.status.permission_denied", {"status": gs, "body": gn}, {"status": rs, "body": rn})
        set_state()

        calls = [
            ("cw-list", {"action": "list_windows"}),
            ("cw-filter", {"action": "list_windows", "query": "notes"}),
            ("cw-focus", {"action": "focus_window", "window_id": "101"}),
            ("cw-size", {"action": "get_screen_size"}),
            ("cw-shot", {"action": "screenshot"}),
            ("cw-zoom", {"action": "zoom", "zoom": {"x": 10, "y": 20, "width": 100, "height": 80}}),
            ("cw-winshot", {"action": "screenshot", "window_id": "101"}),
            ("cw-move", {"action": "mouse_move", "coordinate": [12, 34]}),
            ("cw-click", {"action": "left_click", "coordinate": [20, 30]}),
            ("cw-dblclick", {"action": "double_click", "coordinate": [21, 31], "modifiers": ["shift"]}),
            ("cw-down", {"action": "left_mouse_down"}),
            ("cw-up", {"action": "left_mouse_up"}),
            ("cw-drag", {"action": "left_click_drag", "start_coordinate": [5, 6], "coordinate": [15, 16]}),
            ("cw-scroll", {"action": "scroll", "coordinate": [30, 40], "scroll_direction": "down", "scroll_amount": 2}),
            ("cw-type", {"action": "type", "text": "hello world"}),
            ("cw-key", {"action": "key", "text": "ctrl+s"}),
            ("cw-cursor", {"action": "cursor_position"}),
            ("cw-wait", {"action": "wait", "duration": 1}),
            ("cw-right", {"action": "right_click", "coordinate": [7, 8]}),
            ("cw-dedup", {"action": "screenshot", "window_id": "101"}),
        ]
        responses = [{"tool_calls": [{"id": cid, "name": "computer", "arguments": arguments}]}
                     for cid, arguments in calls]
        responses.append({"content": "computer done"})
        def finish_with_approvals(side, sid, timeout=120.0):
            deadline = time.time() + timeout
            decided = set()
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") != "permission.ask":
                        continue
                    approval_id = (event.get("payload") or {}).get("approvalId")
                    if not approval_id or approval_id in decided:
                        continue
                    decided.add(approval_id)
                    status, _, body = e2e.request(
                        side, "POST", f"/approvals/{approval_id}/decide",
                        {"approved": True, "scope": "once"},
                    )
                    if status != 200:
                        raise RuntimeError(f"{side} approval {approval_id} failed: {status} {body}")
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                _, _, session = e2e.request(side, "GET", f"/sessions/{sid}")
                if (
                    isinstance(turns, list) and turns
                    and turns[-1].get("status") != "running"
                    and session.get("status") != "active"
                ):
                    return
                time.sleep(0.05)
            raise RuntimeError(f"{side} computer turn did not finish")

        sessions = {}
        for side, project in (("go", go_project), ("rust", rust_project)):
            mock.queue(side, responses)
            status, _, raw = e2e.request(side, "POST", "/sessions", {
                "content": "run computer actions",
                "agentId": "computer-agent",
                "projectId": project,
                "modelId": "openai/gpt-4o-vision",
                "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} create session failed: {status} {raw}")
            sid = raw["id"]
            sessions[side] = sid
            finish_with_approvals(side, sid)
        compare("computer.tool_events",
                sanitize_tool_events(go, sessions["go"]),
                sanitize_tool_events(rust, sessions["rust"]))

        def run_tool_session(label, calls, content, model="openai/gpt-4o-vision"):
            responses = [{"tool_calls": [{"id": cid, "name": "computer", "arguments": arguments}]}
                         for cid, arguments in calls]
            responses.append({"content": "done"})
            session_ids = {}
            for side, project in (("go", go_project), ("rust", rust_project)):
                mock.queue(side, responses)
                status, _, raw = e2e.request(side, "POST", "/sessions", {
                    "content": content,
                    "agentId": "computer-agent",
                    "projectId": project,
                    "modelId": model,
                    "skipAutoTitle": True,
                })
                if status != 201:
                    raise RuntimeError(f"{side} create session failed: {status} {raw}")
                sid = raw["id"]
                session_ids[side] = sid
                finish_with_approvals(side, sid)
            compare(f"computer.{label}.events",
                    sanitize_tool_events(go, session_ids["go"]),
                    sanitize_tool_events(rust, session_ids["rust"]))

        set_state(displays=[[1, 0, 0, 1280, 800], [2, 1280, 0, 800, 600]])
        run_tool_session("multi_display", [
            ("md-shot", {"action": "screenshot"}),
            ("md-zoom", {"action": "zoom", "zoom": {"x": 1300, "y": 20, "width": 100, "height": 80}}),
            ("md-win", {"action": "screenshot", "window_id": "102"}),
        ], "multi display screenshots")
        set_state()
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "GET", "/computer/status")
            if status != 200:
                raise RuntimeError(f"{side} status restore failed: {status} {body}")
        run_tool_session("errors", [
            ("er-move", {"action": "mouse_move", "coordinate": [1, 1]}),
            ("er-shot", {"action": "screenshot"}),
            ("er-badmod", {"action": "mouse_move", "coordinate": [1, 1], "modifiers": ["hyper"]}),
            ("er-unknown", {"action": "bogus"}),
            ("er-nofocus", {"action": "focus_window", "window_id": "999"}),
            ("er-outzoom", {"action": "zoom", "zoom": {"x": 1200, "y": 0, "width": 200, "height": 100}}),
            ("er-nowin", {"action": "screenshot", "window_id": "999"}),
            ("er-scrolldir", {"action": "scroll", "scroll_direction": "sideways"}),
            ("er-drag", {"action": "left_click_drag", "coordinate": [2, 2]}),
            ("er-type", {"action": "type", "text": ""}),
            ("er-zoommissing", {"action": "zoom"}),
            ("er-triple", {"action": "triple_click", "coordinate": [5, 5]}),
            ("er-middle", {"action": "middle_click", "coordinate": [6, 6]}),
            ("er-scroll-cursor", {"action": "scroll", "scroll_direction": "up", "scroll_amount": 1}),
        ], "computer errors")

        run_tool_session("vision_error", [
            ("ve-shot", {"action": "screenshot"}),
        ], "non-vision screenshot", model=td.catalog_model if hasattr(td, "catalog_model") else "openai/" + td.CATALOG_MODEL)

        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            if status != 200:
                raise RuntimeError(f"{side} config reload failed: {status}")
            runtime = cfg.setdefault("runtime", {})
            computer = runtime.setdefault("computer", {})
            computer["maxShotEdge"] = 100
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} config scale failed: {status} {updated}")
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "GET", "/computer/status")
            if status != 200:
                raise RuntimeError(f"{side} status scaled failed: {status} {body}")
        run_tool_session("scaled", [
            ("sc-shot", {"action": "screenshot"}),
            ("sc-click", {"action": "left_click", "coordinate": [50, 31]}),
        ], "downscaled screenshot mapping")

        def normalized_actions(path):
            out = []
            for entry in read_log(path):
                if entry.get("cmd") == "helper" and entry.get("args") == ["probe"] and out and out[-1] == entry:
                    continue
                if entry.get("cmd") == "screencapture":
                    entry = dict(entry)
                    entry["args"] = [("<png>" if str(a).endswith(".png") else a) for a in entry.get("args", [])]
                out.append(entry)
            return out
        compare("computer.helper_actions", normalized_actions(logs["go"]), normalized_actions(logs["rust"]))
        print("\n== SUMMARY ==")
        print(f"passed={passed} failed={len(failures)}")
        if failures:
            print("failed checks:", ", ".join(failures))
        return 0 if not failures else 1
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
