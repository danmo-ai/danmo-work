#!/usr/bin/env python3
"""Go/Rust interactive browser and live WebSocket differential."""
import argparse
import base64
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
import urllib.parse

import rest_differential as rd
import turn_differential as td

CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CRLF = chr(13) + chr(10)


class PageServer:
    def __init__(self):
        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                path = urllib.parse.urlsplit(self.path).path
                if path == "/events":
                    body = """<!doctype html>
<html><head><title>Events</title></head>
<body>
<input id="evt-input" name="evt" placeholder="Evt" onkeydown="log('kd')" oninput="log('in')" onchange="log('ch')">
<select id="evt-select" name="sel" onchange="log('selch')"><option value="a">A</option><option value="b">B</option></select>
<button id="evt-button" onclick="log('click')" onmousedown="log('md')" onmouseup="log('mu')">Evt Button</button>
<button id="evt-log" type="button">log</button>
<script>window.__ev=[]; function log(x){window.__ev.push(x); document.getElementById('evt-log').textContent=window.__ev.join(',');}</script>
</body></html>""".encode()
                    ctype = "text/html; charset=utf-8"
                elif path == "/page":
                    body = """<!doctype html>
<html><head><title>Browser Test</title></head>
<body style="min-height:2000px">
<h1>Hello</h1>
<input id="name" name="username" placeholder="Name">
<select id="color" name="color"><option value="red">Red</option><option value="blue">Blue</option></select>
<button id="btn" onclick="document.getElementById('out').textContent='clicked'; document.title='After Click';">Click me</button>
<textarea id="notes" name="notes" placeholder="Notes">old</textarea>
<div id="out" role="button" onclick="this.textContent='clicked'">init</div>
<a href="/next">Next</a>
<span id="tick">0</span>
<script>let tick=0; setInterval(()=>{tick+=1; document.getElementById('tick').textContent=String(tick);}, 80);</script>
</body></html>""".encode()
                    ctype = "text/html; charset=utf-8"
                elif path == "/next":
                    body = """<!doctype html>
<html><head><title>Second Page</title></head>
<body><button>Second button</button><a href="/page">Back</a></body></html>""".encode()
                    ctype = "text/html; charset=utf-8"
                else:
                    body = b"not found"
                    ctype = "text/plain"
                self.send_response(200 if path in ("/page", "/next") else 404)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self):
        try:
            self.server.shutdown()
        except Exception:
            pass


class LiveClient:
    def __init__(self, server, session_id, timeout=10.0):
        self.sock = socket.create_connection(("127.0.0.1", server.port), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET /api/v1/sessions/{session_id}/browser/live HTTP/1.1" + CRLF
            + f"Host: 127.0.0.1:{server.port}" + CRLF
            + "Upgrade: websocket" + CRLF
            + "Connection: Upgrade" + CRLF
            + f"Sec-WebSocket-Key: {key}" + CRLF
            + "Sec-WebSocket-Version: 13" + CRLF + CRLF
        )
        self.sock.sendall(request.encode())
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("connection closed during handshake")
            data += chunk
        header_blob, rest = data.split(b"\r\n\r\n", 1)
        lines = header_blob.decode("utf-8", "replace").split(CRLF)
        status_line = lines[0].split(" ")
        self.status = int(status_line[1]) if len(status_line) > 1 else 0
        if self.status != 101:
            length = 0
            for line in lines[1:]:
                if line.lower().startswith("content-length:"):
                    length = int(line.split(":", 1)[1].strip())
            body = rest
            while len(body) < length:
                chunk = self.sock.recv(length - len(body))
                if not chunk:
                    break
                body += chunk
            self.body = body[:length].decode("utf-8", "replace")
            self.sock.close()
            self.messages = []
            self.cond = threading.Condition()
            self.closed = True
            return
        self.body = ""
        self.messages = []
        self.cond = threading.Condition()
        self.closed = False
        self.buffer = rest
        self.sock.settimeout(None)
        self.thread = threading.Thread(target=self.read_loop, daemon=True)
        self.thread.start()

    def read_exact(self, count):
        data = b""
        if self.buffer:
            take = min(count, len(self.buffer))
            data, self.buffer = self.buffer[:take], self.buffer[take:]
        while len(data) < count:
            chunk = self.sock.recv(count - len(data))
            if not chunk:
                return None
            data += chunk
        return data

    def read_loop(self):
        try:
            while True:
                header = self.read_exact(2)
                if header is None:
                    break
                opcode = header[0] & 0x0F
                masked = bool(header[1] & 0x80)
                length = header[1] & 0x7F
                if length == 126:
                    raw = self.read_exact(2)
                    if raw is None:
                        break
                    length = struct.unpack("!H", raw)[0]
                elif length == 127:
                    raw = self.read_exact(8)
                    if raw is None:
                        break
                    length = struct.unpack("!Q", raw)[0]
                mask = self.read_exact(4) if masked else b""
                payload = self.read_exact(length) if length else b""
                if payload is None:
                    break
                if masked:
                    payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
                if opcode == 8:
                    code = struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else 0
                    reason = payload[2:].decode("utf-8", "replace")
                    with self.cond:
                        self.messages.append({"kind": "close", "code": code, "reason": reason})
                        self.closed = True
                        self.cond.notify_all()
                    return
                if opcode == 9:
                    self.send_ws(10, payload)
                    continue
                if opcode == 1:
                    text = payload.decode("utf-8", "replace")
                    try:
                        parsed = json.loads(text)
                    except Exception:
                        parsed = {"raw": text}
                    with self.cond:
                        self.messages.append({"kind": "text", "data": parsed})
                        self.cond.notify_all()
                elif opcode == 2:
                    with self.cond:
                        self.messages.append({"kind": "binary", "data": payload})
                        self.cond.notify_all()
        except Exception:
            pass
        finally:
            with self.cond:
                self.closed = True
                self.cond.notify_all()

    def send_ws(self, opcode, payload):
        header = bytearray([0x80 | opcode])
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + mask + masked)

    def snapshot(self):
        with self.cond:
            return list(self.messages)

    def wait(self, predicate, timeout=12.0):
        deadline = time.time() + timeout
        with self.cond:
            while time.time() < deadline:
                if predicate(self.messages):
                    return True
                self.cond.wait(max(0.05, timeout if deadline - time.time() > timeout else deadline - time.time()))
        return False

    def wait_kind(self, kind, timeout=12.0):
        self.wait(lambda msgs: any(m["kind"] == kind for m in msgs), timeout)
        return self.snapshot()

    def drain(self, seconds=0.4):
        time.sleep(seconds)
        return self.snapshot()

    def close(self):
        try:
            self.send_ws(8, b"")
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass


def describe_diff(go_value, rust_value, path="$"):
    if type(go_value) is not type(rust_value):
        return f"{path}: type go={type(go_value).__name__} rust={type(rust_value).__name__} values={json.dumps(go_value, ensure_ascii=False)[:400]} != {json.dumps(rust_value, ensure_ascii=False)[:400]}"
    if isinstance(go_value, dict):
        for key in sorted(set(go_value) | set(rust_value)):
            if key not in go_value:
                return f"{path}.{key}: missing in go, rust={json.dumps(rust_value[key], ensure_ascii=False)[:500]}"
            if key not in rust_value:
                return f"{path}.{key}: missing in rust, go={json.dumps(go_value[key], ensure_ascii=False)[:500]}"
            if go_value[key] != rust_value[key]:
                return describe_diff(go_value[key], rust_value[key], f"{path}.{key}")
    elif isinstance(go_value, list):
        if len(go_value) != len(rust_value):
            return f"{path}: len go={len(go_value)} rust={len(rust_value)} go_tail={json.dumps(go_value[-2:], ensure_ascii=False)[:600]} rust_tail={json.dumps(rust_value[-2:], ensure_ascii=False)[:600]}"
        for index, (left, right) in enumerate(zip(go_value, rust_value)):
            if left != right:
                return describe_diff(left, right, f"{path}[{index}]")
    elif go_value != rust_value:
        return f"{path}: go={json.dumps(go_value, ensure_ascii=False)[:600]} rust={json.dumps(rust_value, ensure_ascii=False)[:600]}"
    return "equal"


class Checker:
    def __init__(self, normalizer):
        self.passed = 0
        self.failed = []
        self.normalizer = normalizer

    def check(self, label, go_value, rust_value):
        gv = self.normalizer(go_value)
        rv = self.normalizer(rust_value)
        if gv == rv:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}")
            print("  go  :", json.dumps(gv, ensure_ascii=False, sort_keys=True)[:4000])
            print("  rust:", json.dumps(rv, ensure_ascii=False, sort_keys=True)[:4000])
            print("  diff:", describe_diff(gv, rv))

    def truth(self, label, condition, detail=""):
        if condition:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}: {detail}")


def wait_chrome(port, timeout=15.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=1) as resp:
                if resp.status == 200:
                    return True
        except Exception:
            pass
        time.sleep(0.1)
    return False


def sanitize_live(messages, session_id, local_host):
    out = []
    binary_count = 0
    all_jpeg = True
    for msg in messages:
        if msg["kind"] == "binary":
            data = msg["data"]
            binary_count += 1
            if not (len(data) > 2 and data[:2] == b"\xff\xd8"):
                all_jpeg = False
            continue
        if msg["kind"] == "text":
            data = dict(msg["data"])
            if data.get("sessionId") == session_id:
                data["sessionId"] = "<sid>"
            if isinstance(data.get("url"), str):
                data["url"] = data["url"].replace(local_host, "<local>")
            out.append({"kind": "text", "data": data})
        elif msg["kind"] == "close":
            out.append({"kind": "close", "code": msg["code"], "reason": msg["reason"]})
    return out, binary_count, all_jpeg


def tool_events(server, session_id):
    status, payload, _ = server.request("GET", f"/sessions/{session_id}/events/poll?since=0")
    if status != 200:
        raise RuntimeError(f"events poll failed: {status}")
    events = json.loads(payload.decode("utf-8"))
    return events


def normalized_tool_events(server, session_id):
    events = tool_events(server, session_id)
    normalized = rd.normalize(events, server.base_paths)
    for item in normalized:
        if isinstance(item, dict):
            if isinstance(item.get("sessionId"), str):
                item["sessionId"] = "<sid>"
            if isinstance(item.get("turnId"), str):
                item["turnId"] = "<turn>"
            if isinstance(item.get("createdAt"), str):
                item["createdAt"] = "<time>"
    return normalizer_fix(sanitize_tool_events(normalized))

def normalizer_fix(value):
    return value

def sanitize_tool_events(events):
    out = []
    for event in events:
        event_type = event.get("type") or event.get("event") or event.get("kind") or ""
        if "tool" not in str(event_type):
            continue
        clean = json.loads(json.dumps(event))
        def walk(value):
            if isinstance(value, dict):
                return {k: ("<image-data>" if k in ("data", "base64") and isinstance(v, str) and len(v) > 80 else walk(v)) for k, v in value.items()}
            if isinstance(value, list):
                return [walk(v) for v in value]
            if isinstance(value, str):
                if value.startswith("data:image/") and len(value) > 100:
                    return "<image-data>"
                value = re.sub(r"^Browser (full-page )?screenshot \(\d+ bytes, image/png\)$", "Browser screenshot (<bytes>, image/png)", value)
                return value
            return value
        clean = walk(clean)
        payload = clean.get("payload")
        if isinstance(payload, dict):
            meta = payload.get("meta")
            if isinstance(meta, dict) and meta.get("op") == "browser_screenshot":
                if "bytes" in meta:
                    meta["bytes"] = "<bytes>"
            parts = payload.get("parts")
            if isinstance(parts, list):
                for part in parts:
                    if isinstance(part, dict) and part.get("type") == "image":
                        part["data"] = "<image-data>"
        out.append(clean)
    return out


def run_turn(e2e, side, project_id, prompt, responses):
    e2e.mock.queue(side, responses)
    status, body, raw = e2e.request(side, "POST", "/sessions", {
        "content": prompt,
        "agentId": "browser-agent",
        "projectId": project_id,
        "modelId": "openai/gpt-4o-vision",
        "skipAutoTitle": True,
    })
    if status != 201:
        raise RuntimeError(f"{side} create session failed: {status} {raw}")
    sid = raw["id"]
    e2e.wait_turn_done(side, sid, 1, timeout=60.0)
    return sid


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    parser.add_argument("--keep-tmp", action="store_true")
    args = parser.parse_args()

    if not os.path.exists(CHROME):
        print(f"SKIP: Chrome not found at {CHROME}")
        return 0
    tmp = tempfile.mkdtemp(prefix="browser-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="browser-diff-catalog-")
    mock = td.MockLlm()
    page_server = PageServer()
    go = rust = None
    clients = []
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
        browser_env = {
            "WORK_BROWSER_ENABLED": "true",
            "WORK_BROWSER_EXECUTABLE": CHROME,
            "WORK_AUTO_APPROVE": "true",
        }
        rust_env = {
            "WORK_BROWSER_ENABLED": "true",
            "WORK_BROWSER_EXECUTABLE": CHROME,
            "WORK_AUTO_APPROVE": "true",
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }
        go = rd.Server("go", args.go_bin, browser_env, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, rust_env, [], os.path.join(tmp, "rust.log"))
        go.base_paths.append(f"127.0.0.1:{page_server.port}")
        rust.base_paths.append(f"127.0.0.1:{page_server.port}")
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)
        checker = Checker(lambda value: value)

        # Browser status parity in CDP attach mode.
        gs, gn, _ = e2e.request("go", "GET", "/browser/status")
        rs, rn, _ = e2e.request("rust", "GET", "/browser/status")
        checker.check("browser.status", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        agent_body = {
            "id": "browser-agent", "name": "Browser Agent", "description": "Browser parity",
            "persona": "browser", "mode": "primary", "systemPrompt": "Use browser tools.",
            "steps": 12, "skillIds": [],
            "tools": [
                {"toolId": "browser_navigate", "riskLevel": "medium"},
                {"toolId": "browser_snapshot", "riskLevel": "low"},
                {"toolId": "browser_act", "riskLevel": "high"},
                {"toolId": "browser_screenshot", "riskLevel": "low"},
                {"toolId": "browser_close", "riskLevel": "low"},
            ],
            "mcpServers": [], "knowledgeIds": [], "canDelegate": False,
        }
        gs, gn, _ = e2e.request("go", "POST", "/agents", agent_body)
        rs, rn, _ = e2e.request("rust", "POST", "/agents", agent_body)
        checker.check("browser.agent.create", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        page_url = f"{page_server.url}/page"
        def assert_browser_tool_schema(side):
            for call in list(mock.calls):
                if call[0] == side and isinstance(call[2], dict) and call[2].get("tools"):
                    tools = [t for t in call[2]["tools"] if t.get("function", {}).get("name", "").startswith("browser_")]
                    return sorted(
                        [t["function"]["name"], t["function"].get("description"), t["function"].get("parameters")]
                        for t in tools
                    )
            return None

        # Turn 1: navigate creates the sticky page and returns snapshot.
        go_sid = run_turn(e2e, "go", go_project, "open local page", [
            {"tool_calls": [{"id": "nav-1", "name": "browser_navigate", "arguments": {"url": page_url}}]},
            {"content": "opened"},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "open local page", [
            {"tool_calls": [{"id": "nav-1", "name": "browser_navigate", "arguments": {"url": page_url}}]},
            {"content": "opened"},
        ])
        g_events = tool_events(go, go_sid)
        r_events = tool_events(rust, rust_sid)
        if os.environ.get("BROWSER_DIFF_DEBUG"):
            print("GO EVENTS", json.dumps(g_events, ensure_ascii=False)[:3000])
        checker.check("browser.navigate.tool_events", normalized_tool_events(go, go_sid), normalized_tool_events(rust, rust_sid))
        checker.check("browser.tool_schema", assert_browser_tool_schema("go"), assert_browser_tool_schema("rust"))

        # Live viewer connects after navigate: connecting -> live -> binary JPEG.
        go_live = LiveClient(go, go_sid)
        rust_live = LiveClient(rust, rust_sid)
        clients.extend([go_live, rust_live])
        checker.check("browser.live.connect_status", {"go": go_live.status, "rust": rust_live.status},
                      {"go": 101, "rust": 101})
        go_msgs = go_live.wait_kind("binary")
        rust_msgs = rust_live.wait_kind("binary")
        g_norm, g_bin, g_jpeg = sanitize_live(go_live.drain(0.3), go_sid, page_server.url)
        r_norm, r_bin, r_jpeg = sanitize_live(rust_live.drain(0.3), rust_sid, page_server.url)
        checker.check("browser.live.initial_events", g_norm, r_norm)
        checker.truth("browser.live.initial_frames", g_bin >= 1 and r_bin >= 1 and g_jpeg and r_jpeg,
                      f"go_bin={g_bin} rust_bin={r_bin} jpeg={g_jpeg}/{r_jpeg}")

        # Viewer limit: 4 concurrent viewers, 5th gets 429 JSON.
        extra_clients = []
        for _ in range(3):
            extra_clients.append(LiveClient(go, go_sid))
            extra_clients.append(LiveClient(rust, rust_sid))
        clients.extend(extra_clients)
        time.sleep(0.3)
        g_limit = LiveClient(go, go_sid)
        r_limit = LiveClient(rust, rust_sid)
        checker.check("browser.live.limit",
                      {"go_status": g_limit.status, "go_body": json.loads(g_limit.body) if g_limit.body else None},
                      {"go_status": r_limit.status, "go_body": json.loads(r_limit.body) if r_limit.body else None})
        for c in extra_clients + [g_limit, r_limit]:
            c.close()
        time.sleep(0.4)

        # Turn 2: act/type/select/hover/scroll/snapshot/screenshot all compared via events.
        def pending_turn2():
            return [
                {"tool_calls": [{"id": "act-1", "name": "browser_act", "arguments": {"action": "click", "ref": "e3"}}]},
                {"tool_calls": [{"id": "act-2", "name": "browser_act", "arguments": {"action": "type", "ref": "e1", "text": "Alice"}}]},
                {"tool_calls": [{"id": "act-3", "name": "browser_act", "arguments": {"action": "select", "ref": "e2", "value": "blue"}}]},
                {"tool_calls": [{"id": "act-4", "name": "browser_act", "arguments": {"action": "type", "ref": "e4", "text": "memo"}}]},
                {"tool_calls": [{"id": "act-5", "name": "browser_act", "arguments": {"action": "hover", "ref": "e3"}}]},
                {"tool_calls": [{"id": "act-6", "name": "browser_act", "arguments": {"action": "scroll", "direction": "down", "amount": 50}}]},
                {"tool_calls": [{"id": "snap-1", "name": "browser_snapshot", "arguments": {}}]},
                {"tool_calls": [{"id": "shot-1", "name": "browser_screenshot", "arguments": {}}]},
                {"content": "interacted"},
            ]
        mock.queue("go", pending_turn2())
        mock.queue("rust", pending_turn2())
        for side, sid in (("go", go_sid), ("rust", rust_sid)):
            status, _, raw = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                "userInput": "interact with page", "modelId": "openai/gpt-4o-vision",
            })
            if status not in (200, 201, 202):
                raise RuntimeError(f"{side} turn2 send failed: {status} {raw}")
        e2e.wait_turn_done("go", go_sid, 2, timeout=90.0)
        e2e.wait_turn_done("rust", rust_sid, 2, timeout=90.0)
        g_events2 = tool_events(go, go_sid)
        r_events2 = tool_events(rust, rust_sid)
        checker.check("browser.tools.turn2_events", normalized_tool_events(go, go_sid), normalized_tool_events(rust, rust_sid))
        g_live2, g_bin2, g_jpeg2 = sanitize_live(go_live.drain(0.5), go_sid, page_server.url)
        r_live2, r_bin2, r_jpeg2 = sanitize_live(rust_live.drain(0.5), rust_sid, page_server.url)
        checker.check("browser.live.update_events", g_live2, r_live2)
        checker.truth("browser.live.update_frames", g_bin2 >= 1 and r_bin2 >= 1 and g_jpeg2 and r_jpeg2,
                      f"go_bin={g_bin2} rust_bin={r_bin2} jpeg={g_jpeg2}/{r_jpeg2}")

        # Turn 3: close page while live viewer attached.
        go_sid3 = go_sid
        rust_sid3 = rust_sid
        for side, sid in (("go", go_sid3), ("rust", rust_sid3)):
            e2e.mock.queue(side, [
                {"tool_calls": [{"id": "close-1", "name": "browser_close", "arguments": {}}]},
                {"content": "closed"},
            ])
            status, _, raw = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                "userInput": "close the tab", "modelId": "openai/gpt-4o-vision",
            })
            if status not in (200, 201, 202):
                raise RuntimeError(f"{side} turn3 send failed: {status} {raw}")
        e2e.wait_turn_done("go", go_sid3, 3, timeout=60.0)
        e2e.wait_turn_done("rust", rust_sid3, 3, timeout=60.0)
        go_live.wait(lambda msgs: any(m["kind"] == "close" for m in msgs), timeout=10)
        rust_live.wait(lambda msgs: any(m["kind"] == "close" for m in msgs), timeout=10)
        g_close_concat, g_bin_c, g_jpeg_c = sanitize_live(go_live.drain(0.2), go_sid3, page_server.url)
        r_close_concat, r_bin_c, r_jpeg_c = sanitize_live(rust_live.drain(0.2), rust_sid3, page_server.url)
        checker.check("browser.live.close_events", g_close_concat, r_close_concat)
        checker.truth("browser.live.close_frames", g_bin_c >= 1 and r_bin_c >= 1 and g_jpeg_c and r_jpeg_c,
                      f"go_bin={g_bin_c} rust_bin={r_bin_c}")

        # Closed page replay: last frame + status closed with url/title + close reason.
        g_replay = LiveClient(go, go_sid3)
        r_replay = LiveClient(rust, rust_sid3)
        clients.extend([g_replay, r_replay])
        if g_replay.status == 101:
            g_replay.wait_kind("close", timeout=8)
        if r_replay.status == 101:
            r_replay.wait_kind("close", timeout=8)
        g_replay_norm, g_replay_bin, g_replay_jpeg = sanitize_live(g_replay.drain(0.2), go_sid3, page_server.url)
        r_replay_norm, r_replay_bin, r_replay_jpeg = sanitize_live(r_replay.drain(0.2), rust_sid3, page_server.url)
        checker.check("browser.live.replay_events", g_replay_norm, r_replay_norm)
        checker.truth("browser.live.replay_frames",
                      g_replay_bin >= 1 and r_replay_bin >= 1 and g_replay_jpeg and r_replay_jpeg,
                      f"go_bin={g_replay_bin} rust_bin={r_replay_bin} jpeg={g_replay_jpeg}/{r_replay_jpeg}")

        # Event fidelity: real mouse/key events and select value update.
        events_url = f"{page_server.url}/events"
        go_evt = run_turn(e2e, "go", go_project, "event page", [
            {"tool_calls": [{"id": "evt-nav", "name": "browser_navigate", "arguments": {"url": events_url}}]},
            {"tool_calls": [{"id": "evt-click", "name": "browser_act", "arguments": {"action": "click", "ref": "e3"}}]},
            {"tool_calls": [{"id": "evt-type", "name": "browser_act", "arguments": {"action": "type", "ref": "e1", "text": "ab"}}]},
            {"tool_calls": [{"id": "evt-press", "name": "browser_act", "arguments": {"action": "press", "key": "Enter"}}]},
            {"tool_calls": [{"id": "evt-press-err", "name": "browser_act", "arguments": {"action": "press"}}]},
            {"tool_calls": [{"id": "evt-select", "name": "browser_act", "arguments": {"action": "select", "ref": "e2", "value": "b"}}]},
            {"tool_calls": [{"id": "evt-snap", "name": "browser_snapshot", "arguments": {}}]},
            {"tool_calls": [{"id": "evt-close", "name": "browser_close", "arguments": {}}]},
            {"content": "events done"},
        ])
        rust_evt = run_turn(e2e, "rust", rust_project, "event page", [
            {"tool_calls": [{"id": "evt-nav", "name": "browser_navigate", "arguments": {"url": events_url}}]},
            {"tool_calls": [{"id": "evt-click", "name": "browser_act", "arguments": {"action": "click", "ref": "e3"}}]},
            {"tool_calls": [{"id": "evt-type", "name": "browser_act", "arguments": {"action": "type", "ref": "e1", "text": "ab"}}]},
            {"tool_calls": [{"id": "evt-press", "name": "browser_act", "arguments": {"action": "press", "key": "Enter"}}]},
            {"tool_calls": [{"id": "evt-press-err", "name": "browser_act", "arguments": {"action": "press"}}]},
            {"tool_calls": [{"id": "evt-select", "name": "browser_act", "arguments": {"action": "select", "ref": "e2", "value": "b"}}]},
            {"tool_calls": [{"id": "evt-snap", "name": "browser_snapshot", "arguments": {}}]},
            {"tool_calls": [{"id": "evt-close", "name": "browser_close", "arguments": {}}]},
            {"content": "events done"},
        ])
        checker.check("browser.event_tool_events",
                      normalized_tool_events(go, go_evt), normalized_tool_events(rust, rust_evt))

        # Missing page: creates a session without opening a browser page.
        go_missing = run_turn(e2e, "go", go_project, "plain hello", [{"content": "hi"}])
        rust_missing = run_turn(e2e, "rust", rust_project, "plain hello", [{"content": "hi"}])
        g_missing = LiveClient(go, go_missing)
        r_missing = LiveClient(rust, rust_missing)
        clients.extend([g_missing, r_missing])
        if g_missing.status == 101:
            g_missing.wait_kind("close", timeout=8)
        if r_missing.status == 101:
            r_missing.wait_kind("close", timeout=8)
        g_missing_norm, g_missing_bin, _ = sanitize_live(g_missing.drain(0.2), go_missing, page_server.url)
        r_missing_norm, r_missing_bin, _ = sanitize_live(r_missing.drain(0.2), rust_missing, page_server.url)
        checker.check("browser.live.missing_page_events", g_missing_norm, r_missing_norm)

        print("\n== SUMMARY ==")
        print(f"passed={checker.passed} failed={len(checker.failed)}")
        if checker.failed:
            print("failed checks:", ", ".join(checker.failed))
        return 0 if not checker.failed else 1
    finally:
        for client in clients:
            try:
                client.close()
            except Exception:
                pass
        if go:
            go.stop()
        if rust:
            rust.stop()
        page_server.stop()
        mock.stop()
        if not args.keep_tmp:
            shutil.rmtree(tmp, ignore_errors=True)
            shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
