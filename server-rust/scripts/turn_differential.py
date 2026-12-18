#!/usr/bin/env python3
"""Isolated Go/Rust E2E product turn differential with a mock LLM server."""
import argparse
import base64
import http.server
import io
import zipfile
import json
import os
import re
import shutil
import tempfile
import threading
import time
import urllib.request

import rest_differential as rd

CATALOG_MODEL = "gpt-4o"


class MockLlm:
    def __init__(self):
        self.queues = {}
        self.matches = {}
        self.compaction_overrides = {}
        self.calls = []
        self.lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                body = json.dumps({
                    "object": "list",
                    "data": [{"id": CATALOG_MODEL, "object": "model"}],
                }).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                parts = self.path.strip("/").split("/")
                side = parts[0] if parts else "default"
                request_body = {}
                try:
                    request_body = json.loads(raw)
                except Exception:
                    pass
                with outer.lock:
                    outer.calls.append((side, self.path, request_body))
                    serialized_request = json.dumps(request_body, ensure_ascii=False)
                    if "session title generator" in serialized_request:
                        response = {"content": "Auto Title"}
                    elif "compaction handoff for an AI agent" in serialized_request:
                        response = outer.compaction_overrides.get(side, {"content": "Earlier handoff summary"})
                    else:
                        matched = None
                        for needle, candidate in outer.matches.get(side, []):
                            if needle in serialized_request:
                                matched = candidate
                                break
                        if matched is not None:
                            response = matched
                        else:
                            queue = outer.queues.get(side, [])
                            if queue:
                                response = queue.pop(0)
                            else:
                                response = {"http_error": 500, "error": "unexpected mock llm call"}
                delay = response.get("delay", 0)
                if delay:
                    time.sleep(float(delay))
                if response.get("http_error"):
                    status = int(response["http_error"])
                    body = json.dumps({"error": response.get("error", "mock error")}).encode()
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                content = response.get("content", "")
                calls = []
                for index, tool_call in enumerate(response.get("tool_calls", [])):
                    arguments = tool_call.get("arguments", {})
                    if not isinstance(arguments, str):
                        arguments = json.dumps(arguments)
                    calls.append({
                        "id": tool_call.get("id", f"call-{index + 1}"),
                        "type": "function",
                        "function": {
                            "name": tool_call["name"],
                            "arguments": arguments,
                        },
                    })
                message = {"role": "assistant", "content": content}
                if calls:
                    message["tool_calls"] = calls
                usage = response.get("usage", {
                    "prompt_tokens": 5,
                    "completion_tokens": 2,
                    "total_tokens": 7,
                })
                body = json.dumps({
                    "id": "chatcmpl-mock",
                    "object": "chat.completion",
                    "created": 0,
                    "model": CATALOG_MODEL,
                    "choices": [{
                        "index": 0,
                        "message": message,
                        "finish_reason": "tool_calls" if calls else "stop",
                    }],
                    "usage": usage,
                }).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def set_compaction(self, side, response):
        with self.lock:
            self.compaction_overrides[side] = response

    def set_match(self, side, needle, response):
        with self.lock:
            current = [
                (existing, candidate)
                for existing, candidate in self.matches.get(side, [])
                if existing != needle
            ]
            current.append((needle, response))
            self.matches[side] = current

    def queue(self, side, responses):
        with self.lock:
            self.queues[side] = list(responses)

    def stop(self):
        self.server.shutdown()


class MockMcpHttp:
    def __init__(self):
        self.requests = []
        self.lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, status, body=None, headers=None):
                raw = json.dumps(body).encode() if body is not None else b""
                self.send_response(status)
                if body is not None:
                    self.send_header("Content-Type", "application/json")
                for key, value in (headers or {}).items():
                    self.send_header(key, value)
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                if raw:
                    self.wfile.write(raw)

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b""
                try:
                    message = json.loads(raw) if raw else {}
                except Exception:
                    message = {}
                with outer.lock:
                    outer.requests.append((
                        self.path,
                        dict(self.headers),
                        message,
                    ))
                method = message.get("method")
                request_id = message.get("id")
                if request_id is None:
                    self._send(202, None)
                    return
                if method == "initialize":
                    self._send(200, {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "mock-http-mcp", "version": "1.0.0"},
                        },
                    }, {"Mcp-Session-Id": "sess-http"})
                elif method == "tools/list":
                    self._send(200, {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {
                            "tools": [
                                {
                                    "name": "echo",
                                    "description": "HTTP echo",
                                    "inputSchema": {
                                        "type": "object",
                                        "properties": {"text": {"type": "string"}},
                                        "required": ["text"],
                                    },
                                },
                                {
                                    "name": "sse",
                                    "description": "SSE echo",
                                    "inputSchema": {
                                        "type": "object",
                                        "properties": {"text": {"type": "string"}},
                                        "required": ["text"],
                                    },
                                },
                                {
                                    "name": "fail",
                                    "description": "HTTP fail",
                                    "inputSchema": {"type": "object", "properties": {}},
                                },
                            ]
                        },
                    }, {"Mcp-Session-Id": "sess-http"})
                elif method == "tools/call":
                    params = message.get("params") or {}
                    name = params.get("name")
                    arguments = params.get("arguments") or {}
                    if name == "echo":
                        result = {"content": [{"type": "text", "text": "HTTP ECHO: " + str(arguments.get("text", ""))}]}
                        self._send(200, {"jsonrpc": "2.0", "id": request_id, "result": result})
                    elif name == "sse":
                        result = {"content": [{"type": "text", "text": "SSE ECHO: " + str(arguments.get("text", ""))}]}
                        payload = json.dumps({"jsonrpc": "2.0", "id": request_id, "result": result})
                        body = ("event: message" + chr(10) + "data: " + payload + chr(10) + chr(10)).encode()
                        self.send_response(200)
                        self.send_header("Content-Type", "text/event-stream")
                        self.send_header("Content-Length", str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)
                    elif name == "fail":
                        result = {"content": [{"type": "text", "text": "http boom"}], "isError": True}
                        self._send(200, {"jsonrpc": "2.0", "id": request_id, "result": result})
                    else:
                        self._send(200, {
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "error": {"code": -32601, "message": "unknown tool"},
                        })
                else:
                    self._send(200, {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {"code": -32601, "message": "unknown method"},
                    })

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}/mcp"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self):
        self.server.shutdown()


class E2E:
    def __init__(self, go, rust, mock):
        self.go = go
        self.rust = rust
        self.mock = mock
        self.passed = 0
        self.failures = []

    def request(self, side, method, path, body=None):
        server = self.go if side == "go" else self.rust
        status, payload, ctype = server.request(method, path, body)
        try:
            raw = json.loads(payload.decode("utf-8")) if payload else None
        except Exception:
            raw = payload.decode("utf-8", "replace")
        normalized = rd.normalize(raw, server.base_paths + [f"127.0.0.1:{server.port}"])
        return status, normalized, raw

    def compare(self, label, go_value, rust_value):
        server_go = self.go
        server_rust = self.rust
        gn = rd.normalize(go_value, server_go.base_paths + [f"127.0.0.1:{server_go.port}"])
        rn = rd.normalize(rust_value, server_rust.base_paths + [f"127.0.0.1:{server_rust.port}"])
        if gn == rn:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failures.append(label)
            print(f"FAIL {label}")
            print("  go  :", json.dumps(gn, ensure_ascii=False, sort_keys=True)[:20000])
            print("  rust:", json.dumps(rn, ensure_ascii=False, sort_keys=True)[:50000])

    def compare_call(self, label, method, go_path, rust_path, body=None):
        gs, gn, _ = self.request("go", method, go_path, body)
        rs, rn, _ = self.request("rust", method, rust_path, body)
        if gs == rs:
            self.compare(label + ".body", gn, rn)
        else:
            self.failures.append(label)
            print(f"FAIL {label}: status go={gs} rust={rs}")
            print("  go  :", json.dumps(gn, ensure_ascii=False, sort_keys=True)[:2000])
            print("  rust:", json.dumps(rn, ensure_ascii=False, sort_keys=True)[:2000])

    def sse_events(self, side, session_id, expected, since=0, timeout=6.0):
        import socket
        server = self.go if side == "go" else self.rust
        sock = socket.create_connection(("127.0.0.1", server.port), timeout=timeout)
        sock.settimeout(timeout)
        if side == "rust":
            cursor = server.timeline_state["cursors"].get(since, 0)
            path = f"/api/v2/sessions/{session_id}/timeline/stream?after={cursor}"
        else:
            path = f"/api/v1/sessions/{session_id}/events?since_seq={since}"
        request = (
            f"GET {path} HTTP/1.0\r\n"
            f"Host: 127.0.0.1:{server.port}\r\n"
            "Accept: text/event-stream\r\nConnection: close\r\n\r\n"
        )
        sock.sendall(request.encode())
        buffer = b""
        events = []
        try:
            while len(events) < expected:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                buffer += chunk
                while b"\n\n" in buffer and len(events) < expected:
                    raw, buffer = buffer.split(b"\n\n", 1)
                    name = None
                    data_lines = []
                    for line in raw.decode("utf-8", "replace").splitlines():
                        if line.startswith(":"):
                            continue
                        if line.startswith("event:"):
                            name = line.split(":", 1)[1].strip()
                        elif line.startswith("data:"):
                            data_lines.append(line.split(":", 1)[1].strip())
                    if data_lines:
                        raw_data = "\n".join(data_lines)
                        try:
                            parsed = json.loads(raw_data)
                        except Exception:
                            parsed = raw_data
                        base_paths = server.base_paths + [f"127.0.0.1:{server.port}"]
                        if side == "rust" and name == "timeline" and isinstance(parsed, dict):
                            for event in rd.timeline_item_events(parsed, server.timeline_state):
                                events.append({"event": "message", "data": rd.normalize(event, base_paths)})
                        else:
                            events.append({"event": name, "data": rd.normalize(parsed, base_paths)})
        finally:
            sock.close()
        return events

    def turn_log(self, side, session_id, turn_id):
        server = self.go if side == "go" else self.rust
        status, payload, _ = server.request(
            "GET", f"/sessions/{session_id}/turns/{turn_id}/log"
        )
        if status != 200:
            return status, None
        entries = {}
        with zipfile.ZipFile(io.BytesIO(payload)) as archive:
            for name in sorted(archive.namelist()):
                text = archive.read(name).decode("utf-8")
                base_paths = server.base_paths + [f"127.0.0.1:{server.port}"]
                key = rd.normalize(name, base_paths)
                if name.endswith(".jsonl"):
                    lines = [
                        json.loads(line)
                        for line in text.splitlines()
                        if line.strip()
                    ]
                    if name == "events.jsonl":
                        # v2 uses Journal cursors, not the Go global event sequence.
                        # Compare the exported order and semantic payloads instead.
                        for index, line in enumerate(lines):
                            line["seq"] = index + 1
                    entries[key] = rd.normalize(lines, base_paths)
                else:
                    try:
                        entries[key] = rd.normalize(json.loads(text), base_paths)
                    except Exception:
                        entries[key] = text
        return status, entries

    def setup_side(self, side, mock):
        url = f"{mock.url}/{side}/v1"
        status, _, _ = self.request(side, "POST", "/llm/configs", {
            "provider": "openai",
            "name": "openai",
            "apiKey": "test-key",
            "baseUrl": url,
            "defaultProtocolDialect": "openai",
            "models": [
                {"name": CATALOG_MODEL, "enabled": True},
                {"name": "gpt-4o-vision", "enabled": True},
            ],
        })
        if status != 201:
            raise RuntimeError(f"config setup failed for {side}: {status}")
        status, _, project = self.request(side, "POST", "/projects", {
            "name": f"E2E-{side}",
            "directory": "",
        })
        if status != 201:
            raise RuntimeError(f"project setup failed for {side}: {status}")
        return project["id"]

    def wait_idle(self, side, session_id, timeout=8.0):
        deadline = time.time() + timeout
        raw = None
        while time.time() < deadline:
            status, _, raw = self.request(side, "GET", f"/sessions/{session_id}")
            if status == 200 and raw.get("status") != "active":
                return raw
            time.sleep(0.05)
        raise RuntimeError(f"{side} session {session_id} did not settle: {raw}")

    def wait_turn_done(self, side, session_id, expected_turns=1, timeout=8.0):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            status, _, turns = self.request(side, "GET", f"/sessions/{session_id}/turns")
            if status == 200 and isinstance(turns, list) and len(turns) >= expected_turns:
                last = turns[expected_turns - 1]
                if last.get("status") != "running":
                    # allow session status projection to catch up
                    _, _, session = self.request(side, "GET", f"/sessions/{session_id}")
                    if session.get("status") != "active":
                        return turns, session
            time.sleep(0.05)
        raise RuntimeError(f"{side} turn did not finish: {last}")

    def create_session(self, side, project_id, content, mock_responses, expected_turns=1):
        url = f"{side}/v1"
        # queue is keyed by side prefix passed to mock
        self.mock.queue(side, mock_responses)
        status, _, session = self.request(side, "POST", "/sessions", {
            "content": content,
            "agentId": "team",
            "projectId": project_id,
            "modelId": "openai/gpt-4o",
            "skipAutoTitle": True,
        })
        if status != 201:
            raise RuntimeError(f"{side} create session failed: {status} {session}")
        turns, final_session = self.wait_turn_done(side, session["id"], expected_turns)
        return session["id"], final_session

    def collect_session(self, side, project_id, session_id):
        data = {}
        data["session"] = self.request(side, "GET", f"/sessions/{session_id}")[2]
        data["turns"] = self.request(side, "GET", f"/sessions/{session_id}/turns")[2]
        data["events"] = self.request(side, "GET", f"/sessions/{session_id}/events/poll?since=0")[2]
        data["usage"] = self.request(side, "GET", f"/sessions/{session_id}/usage")[2]
        data["project_usage"] = self.request(side, "GET", f"/projects/{project_id}/usage")[2]
        data["file_changes"] = self.request(side, "GET", f"/sessions/{session_id}/file-changes")[2]
        data["usage_summary"] = self.request(side, "GET", "/usage/summary")[2]
        data["usage_series"] = self.request(side, "GET", "/usage/series")[2]
        data["usage_models"] = self.request(side, "GET", "/usage/models")[2]
        data["usage_agents"] = self.request(side, "GET", "/usage/agents")[2]
        data["activity"] = self.request(side, "GET", "/sessions/activity")[2]
        data["project_sessions"] = self.request(side, "GET", f"/projects/{project_id}/sessions")[2]
        return data


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="turn-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="turn-diff-catalog-")
    mock = MockLlm()
    go = rust = None
    try:
        with open(os.path.join(catalog_dir, "openai.json"), "w") as handle:
            json.dump({
                "id": "openai",
                "name": "OpenAI",
                "env": [],
                "models": {
                    CATALOG_MODEL: {
                        "id": CATALOG_MODEL,
                        "name": "GPT-4o",
                        "release_date": "2025-01-01",
                        "modalities": {"input": ["text"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    },
                    "gpt-4o-vision": {
                        "id": "gpt-4o-vision",
                        "name": "GPT-4o Vision",
                        "release_date": "2025-01-01",
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    },
                },
            }, handle)
        go_mcp_http = MockMcpHttp()
        rust_mcp_http = MockMcpHttp()
        go = rd.Server("go", args.go_bin, {}, [go_mcp_http.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, [rust_mcp_http.url], os.path.join(tmp, "rust.log"))
        e2e = E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)

        # 1. Simple text turn
        go_data = e2e.collect_after_simple = None
        go_sid, _ = e2e.create_session("go", go_project, "hello", [{"content": "world"}])
        rust_sid, _ = e2e.create_session("rust", rust_project, "hello", [{"content": "world"}])
        go_data = e2e.collect_session("go", go_project, go_sid)
        rust_data = e2e.collect_session("rust", rust_project, rust_sid)
        for key in go_data:
            e2e.compare(f"simple.{key}", go_data[key], rust_data[key])
        go_tid = go_data["turns"][0]["id"]
        rust_tid = rust_data["turns"][0]["id"]
        gs, gb = e2e.turn_log("go", go_sid, go_tid)
        rs, rb = e2e.turn_log("rust", rust_sid, rust_tid)
        if gs == rs:
            e2e.compare("simple.turn_log", gb, rb)
        else:
            e2e.failures.append("simple.turn_log")
            print(f"FAIL simple.turn_log: status go={gs} rust={rs}")
        go_sse = e2e.sse_events("go", go_sid, len(go_data["events"]))
        rust_sse = e2e.sse_events("rust", rust_sid, len(rust_data["events"]))
        e2e.compare("simple.sse", go_sse, rust_sse)
        _, _, go_poll = e2e.request("go", "GET", f"/sessions/{go_sid}/events/poll?since=0")
        _, _, rust_poll = e2e.request("rust", "GET", f"/sessions/{rust_sid}/events/poll?since=0")
        e2e.compare("simple.sse_matches_poll", go_sse, [
            {"event": "message", "data": rd.normalize(ev, e2e.go.base_paths + [f"127.0.0.1:{e2e.go.port}"])}
            for ev in go_poll
        ])

        # 1b. Follow-up turn on same session (history + global event seq)
        mock.queue("go", [{"content": "second"}])
        mock.queue("rust", [{"content": "second"}])
        gs, gn, _ = e2e.request("go", "POST", f"/sessions/{go_sid}/turns", {
            "userInput": "again", "modelId": "openai/gpt-4o",
        })
        rs, rn, _ = e2e.request("rust", "POST", f"/sessions/{rust_sid}/turns", {
            "userInput": "again", "modelId": "openai/gpt-4o",
        })
        if gs == rs:
            e2e.compare("followup.send.body", gn, rn)
        else:
            e2e.failures.append("followup.send")
            print(f"FAIL followup.send: status go={gs} rust={rs}")
        e2e.wait_turn_done("go", go_sid, 2)
        e2e.wait_turn_done("rust", rust_sid, 2)
        go_data = e2e.collect_session("go", go_project, go_sid)
        rust_data = e2e.collect_session("rust", rust_project, rust_sid)
        for key in go_data:
            e2e.compare(f"followup.{key}", go_data[key], rust_data[key])

        # 2. Single write tool call turn
        write_responses = [
            {"tool_calls": [{"id": "call-write-1", "name": "write", "arguments": {
                "path": "note.txt", "content": "hello tool\n",
            }}]},
            {"content": "wrote file"},
        ]
        go_sid, _ = e2e.create_session("go", go_project, "write note", write_responses)
        rust_sid, _ = e2e.create_session("rust", rust_project, "write note", write_responses)
        go_data = e2e.collect_session("go", go_project, go_sid)
        rust_data = e2e.collect_session("rust", rust_project, rust_sid)
        for key in go_data:
            e2e.compare(f"tool.{key}", go_data[key], rust_data[key])
        e2e.compare_call("tool.file",
                         "GET", f"/projects/{go_project}/files/content?path=note.txt",
                         f"/projects/{rust_project}/files/content?path=note.txt")

        # 3. ask_user tool call turn
        ask_responses = [
            {"tool_calls": [{"id": "call-ask-1", "name": "ask_user", "arguments": {
                "question": "Pick one", "options": ["A", "B"],
            }}]},
            {"content": "picked"},
        ]
        # Drive both sides manually so each gets its own dynamic ask id.
        results = {}
        sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, ask_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "ask me", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} ask session failed: {status} {session}")
            sessions[side] = session["id"]
            deadline = time.time() + 8
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{session['id']}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "ask_user.pending":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} ask_user.pending missing")
            ask_id = ask_event["payload"].get("askId") or ask_event["payload"].get("callId")
            status, _, resolved = e2e.request(side, "POST", f"/asks/{ask_id}/resolve", {"answer": "B"})
            if status != 200:
                raise RuntimeError(f"{side} ask resolve failed: {status} {resolved}")
            results[side] = e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
        for key in go_data:
            e2e.compare(f"ask.{key}", go_data[key], rust_data[key])

        # 4. Approval-required exec_shell turn
        approval_responses = [
            {"tool_calls": [{"id": "call-exec-1", "name": "exec_shell", "arguments": {
                "command": "echo approved",
            }}]},
            {"content": "ran command"},
        ]
        results = {}
        sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, approval_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "run command", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} approval session failed: {status} {session}")
            sessions[side] = session["id"]
            deadline = time.time() + 8
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{session['id']}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} permission.ask missing")
            approval_id = ask_event["payload"].get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} approval decide failed: {status} {decided}")
            results[side] = e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
        for key in go_data:
            e2e.compare(f"approval.{key}", go_data[key], rust_data[key])

        # 5. Rejected approval turn
        reject_responses = [
            {"tool_calls": [{"id": "call-reject-1", "name": "exec_shell", "arguments": {
                "command": "echo should-not-run",
            }}]},
            {"content": "after reject"},
        ]
        sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, reject_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "reject command", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} reject session failed: {status} {session}")
            sessions[side] = session["id"]
            deadline = time.time() + 8
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{session['id']}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} reject permission.ask missing")
            approval_id = ask_event["payload"].get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": False, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} reject decide failed: {status} {decided}")
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
        for key in go_data:
            e2e.compare(f"reject.{key}", go_data[key], rust_data[key])

        # 6. Parallel write tool calls in one response
        parallel_responses = [
            {"tool_calls": [
                {"id": "call-p1", "name": "write", "arguments": {"path": "a.txt", "content": "A"}},
                {"id": "call-p2", "name": "write", "arguments": {"path": "b.txt", "content": "B"}},
            ]},
            {"content": "wrote both"},
        ]
        go_sid, _ = e2e.create_session("go", go_project, "write both", parallel_responses)
        rust_sid, _ = e2e.create_session("rust", rust_project, "write both", parallel_responses)
        go_data = e2e.collect_session("go", go_project, go_sid)
        rust_data = e2e.collect_session("rust", rust_project, rust_sid)
        for key in go_data:
            e2e.compare(f"parallel.{key}", go_data[key], rust_data[key])
        e2e.compare_call("parallel.file.a",
                         "GET", f"/projects/{go_project}/files/content?path=a.txt",
                         f"/projects/{rust_project}/files/content?path=a.txt")
        e2e.compare_call("parallel.file.b",
                         "GET", f"/projects/{go_project}/files/content?path=b.txt",
                         f"/projects/{rust_project}/files/content?path=b.txt")

        # 7. Cancel running turn while sleep tool is active
        cancel_responses = [
            {"tool_calls": [{"id": "call-sleep-1", "name": "sleep", "arguments": {"seconds": 30}}]},
        ]
        cancel_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, cancel_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "sleep long", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} cancel session failed: {status} {session}")
            sid = session["id"]
            cancel_sessions[side] = sid
            deadline = time.time() + 8
            running = False
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                if any(event.get("type") == "tool.running" for event in events or []):
                    running = True
                    break
                time.sleep(0.05)
            if not running:
                raise RuntimeError(f"{side} tool did not start")
            _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
            turn_id = turns[0]["id"]
            status, _, cancelled = e2e.request(side, "DELETE", f"/sessions/{sid}/turns/{turn_id}")
            if status != 200:
                raise RuntimeError(f"{side} cancel failed: {status} {cancelled}")
            e2e.wait_turn_done(side, sid, 1)
        go_data = e2e.collect_session("go", go_project, cancel_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, cancel_sessions["rust"])
        for key in go_data:
            e2e.compare(f"cancel.{key}", go_data[key], rust_data[key])

        # 8. Pending message enqueued while approval is waiting drains into next turn
        queued_responses = [
            {"tool_calls": [{"id": "call-q-1", "name": "exec_shell", "arguments": {"command": "echo first"}}]},
            {"content": "first done"},
            {"content": "queued done"},
        ]
        queued_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, queued_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "first request", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} queued session failed: {status} {session}")
            sid = session["id"]
            queued_sessions[side] = sid
            deadline = time.time() + 8
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} queued approval ask missing")
            status, _, pending = e2e.request(side, "POST", f"/sessions/{sid}/pending", {
                "content": "queued follow-up", "agentId": "team", "modelId": "openai/gpt-4o",
            })
            if status != 200:
                raise RuntimeError(f"{side} pending enqueue failed: {status} {pending}")
            approval_id = ask_event["payload"].get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} queued decide failed: {status} {decided}")
            e2e.wait_turn_done(side, sid, 2)
        go_data = e2e.collect_session("go", go_project, queued_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, queued_sessions["rust"])
        for key in go_data:
            e2e.compare(f"queued.{key}", go_data[key], rust_data[key])
        for side, project, sid in [
            ("go", go_project, queued_sessions["go"]),
            ("rust", rust_project, queued_sessions["rust"]),
        ]:
            pass
        e2e.compare_call("queued.pending.empty",
                         "GET", f"/sessions/{queued_sessions['go']}/pending",
                         f"/sessions/{queued_sessions['rust']}/pending")

        # 9. Plan mode with create_plan tool
        plan_responses = [
            {"tool_calls": [{"id": "call-plan-1", "name": "create_plan", "arguments": {
                "name": "Plan A",
                "overview": "Do the thing",
                "plan": "# Plan A\n\n1. Do the thing\n",
                "todos": [{"id": "todo-1", "content": "Do the thing", "status": "pending"}],
            }}]},
            {"content": "plan ready"},
        ]
        plan_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, plan_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "make plan", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True, "planMode": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} plan session failed: {status} {session}")
            plan_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, plan_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, plan_sessions["rust"])
        for key in go_data:
            e2e.compare(f"plan.{key}", go_data[key], rust_data[key])

        # 10. Delegation to builtin explorer subagent
        delegate_responses = [
            {"tool_calls": [{"id": "call-delegate-1", "name": "delegate_agent", "arguments": {
                "agent_id": "explorer", "goal": "child goal",
            }}]},
            {"content": "child result"},
            {"content": "parent final"},
        ]
        delegate_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, delegate_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "delegate work", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} delegate session failed: {status} {session}")
            delegate_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, delegate_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, delegate_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegate.{key}", go_data[key], rust_data[key])
        go_tid = go_data["turns"][0]["id"]
        rust_tid = rust_data["turns"][0]["id"]
        gs, gb = e2e.turn_log("go", delegate_sessions["go"], go_tid)
        rs, rb = e2e.turn_log("rust", delegate_sessions["rust"], rust_tid)
        if gs == rs:
            e2e.compare("delegate.turn_log", gb, rb)
        else:
            e2e.failures.append("delegate.turn_log")
            print(f"FAIL delegate.turn_log: status go={gs} rust={rs}")

        # 11. Soft steer while turn is waiting for approval
        steer_responses = [
            {"tool_calls": [{"id": "call-steer-1", "name": "exec_shell", "arguments": {"command": "echo steer"}}]},
            {"content": "steered final"},
        ]
        steer_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, steer_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "start work", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} steer session failed: {status} {session}")
            sid = session["id"]
            steer_sessions[side] = sid
            deadline = time.time() + 8
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} steer approval ask missing")
            status, _, pending = e2e.request(side, "POST", f"/sessions/{sid}/pending", {
                "content": "change course", "agentId": "team", "modelId": "openai/gpt-4o",
            })
            if status != 200:
                raise RuntimeError(f"{side} steer enqueue failed: {status} {pending}")
            pending_id = pending["id"]
            status, _, steered = e2e.request(side, "POST", f"/sessions/{sid}/pending/{pending_id}/steer")
            if status != 200:
                raise RuntimeError(f"{side} steer failed: {status} {steered}")
            approval_id = ask_event["payload"].get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} steer decide failed: {status} {decided}")
            e2e.wait_turn_done(side, sid, 1)
        go_data = e2e.collect_session("go", go_project, steer_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, steer_sessions["rust"])
        for key in go_data:
            e2e.compare(f"steer.{key}", go_data[key], rust_data[key])
        e2e.compare_call("steer.pending.empty",
                         "GET", f"/sessions/{steer_sessions['go']}/pending",
                         f"/sessions/{steer_sessions['rust']}/pending")

        # 12. Resume a cancelled turn
        resume_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [
                {"tool_calls": [{"id": "call-resume-1", "name": "sleep", "arguments": {"seconds": 30}}]},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "sleep then resume", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} resume session failed: {status} {session}")
            sid = session["id"]
            deadline = time.time() + 8
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                if any(event.get("type") == "tool.running" for event in events or []):
                    break
                time.sleep(0.05)
            _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
            turn_id = turns[0]["id"]
            e2e.request(side, "DELETE", f"/sessions/{sid}/turns/{turn_id}")
            e2e.wait_turn_done(side, sid, 1)
            mock.queue(side, [{"content": "resumed after cancel"}])
            status, _, resumed = e2e.request(side, "POST", f"/sessions/{sid}/turns/{turn_id}/resume")
            if status != 200:
                raise RuntimeError(f"{side} resume failed: {status} {resumed}")
            e2e.wait_turn_done(side, sid, 1)
            resume_sessions[side] = sid
        go_data = e2e.collect_session("go", go_project, resume_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, resume_sessions["rust"])
        for key in go_data:
            e2e.compare(f"resume.{key}", go_data[key], rust_data[key])

        # 13. Memory + todowrite tools
        memory_responses = [
            {"tool_calls": [{"id": "call-mem-1", "name": "memory_update", "arguments": {
                "scope": "project", "key": "style", "content": "Use tabs", "mode": "set",
            }}]},
            {"tool_calls": [{"id": "call-mem-1b", "name": "memory_update", "arguments": {
                "scope": "project", "key": "style", "content": "and spaces", "mode": "append",
            }}]},
            {"tool_calls": [{"id": "call-mem-2", "name": "memory_update", "arguments": {
                "scope": "user", "key": "lang", "content": "Chinese", "mode": "set",
            }}]},
            {"tool_calls": [{"id": "call-mem-3", "name": "memory_read", "arguments": {
                "query": "tabs",
            }}]},
            {"tool_calls": [{"id": "call-mem-4", "name": "memory_read", "arguments": {
                "key": "lang",
            }}]},
            {"tool_calls": [{"id": "call-todo-1", "name": "todowrite", "arguments": {
                "todos": [
                    {"id": "todo-1", "content": "first", "status": "in_progress", "priority": "high"},
                    {"id": "todo-2", "content": "second", "status": "pending"},
                ],
            }}]},
            {"content": "memory done"},
        ]
        memory_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, memory_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "remember and plan", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} memory session failed: {status} {session}")
            memory_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, memory_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, memory_sessions["rust"])
        for key in go_data:
            e2e.compare(f"memory.{key}", go_data[key], rust_data[key])
        gs, gn, graw = e2e.request("go", "GET", f"/memories?projectId={go_project}&agentId=team")
        rs, rn, rraw = e2e.request("rust", "GET", f"/memories?projectId={rust_project}&agentId=team")
        if gs == rs:
            gsort = sorted(gn or [], key=lambda item: (item.get("scope", ""), item.get("key", "")))
            rsort = sorted(rn or [], key=lambda item: (item.get("scope", ""), item.get("key", "")))
            e2e.compare("memory.list.body", gsort, rsort)
        else:
            e2e.failures.append("memory.list")
            print(f"FAIL memory.list: status go={gs} rust={rs}")

        # 14. Table tools
        table_responses = [
            {"tool_calls": [{"id": "call-tbl-1", "name": "table_upsert", "arguments": {
                "scope": "project", "table": "notes", "key": "k1",
                "data": {"title": "One", "n": 1},
            }}]},
            {"tool_calls": [{"id": "call-tbl-2", "name": "table_upsert", "arguments": {
                "scope": "project", "table": "notes", "key": "k1",
                "data": {"title": "Updated", "tag": "x"}, "mode": "merge",
            }}]},
            {"tool_calls": [{"id": "call-tbl-3", "name": "table_upsert", "arguments": {
                "scope": "project", "table": "notes", "key": "k2",
                "data": {"title": "Two", "n": 2}, "mode": "replace",
            }}]},
            {"tool_calls": [{"id": "call-tbl-4", "name": "table_query", "arguments": {
                "scope": "project", "table": "notes", "order": "key_asc",
            }}]},
            {"tool_calls": [{"id": "call-tbl-5", "name": "table_get", "arguments": {
                "scope": "project", "table": "notes", "key": "k1",
            }}]},
            {"tool_calls": [{"id": "call-tbl-6", "name": "table_delete", "arguments": {
                "scope": "project", "table": "notes", "key": "k2",
            }}]},
            {"tool_calls": [{"id": "call-tbl-7", "name": "table_list", "arguments": {}}]},
            {"content": "table done"},
        ]
        table_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, table_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "use tables", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} table session failed: {status} {session}")
            table_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, table_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, table_sessions["rust"])
        for key in go_data:
            e2e.compare(f"table.{key}", go_data[key], rust_data[key])
        e2e.compare_call("table.rows",
                         "GET",
                         f"/tables/notes/rows?scope=project&scopeId={go_project}",
                         f"/tables/notes/rows?scope=project&scopeId={rust_project}")
        e2e.compare_call("table.list",
                         "GET",
                         f"/tables?scope=project&scopeId={go_project}",
                         f"/tables?scope=project&scopeId={rust_project}")

        # 15. File tool suite: read/edit/apply_patch/grep/glob/file_op
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, _ = e2e.request(side, "PUT", f"/projects/{project}/files/content", {
                "path": "edit.txt", "content": "alpha\nbeta\ngamma\n",
            })
            if status not in (200, 204):
                raise RuntimeError(f"{side} seed edit.txt failed: {status}")
        file_responses = [
            {"tool_calls": [{"id": "call-f-1", "name": "read_file", "arguments": {"path": "edit.txt"}}]},
            {"tool_calls": [{"id": "call-f-2", "name": "edit", "arguments": {
                "path": "edit.txt", "oldString": "beta", "newString": "BETA",
            }}]},
            {"tool_calls": [{"id": "call-f-3", "name": "apply_patch", "arguments": {
                "patch": "*** Begin Patch\n*** Add File: added.txt\n+hello patch\n*** Update File: edit.txt\n@@\n alpha\n-BETA\n+BETA2\n gamma\n*** End Patch\n",
            }}]},
            {"tool_calls": [{"id": "call-f-4", "name": "grep", "arguments": {
                "pattern": "BETA", "path": "edit.txt",
            }}]},
            {"tool_calls": [{"id": "call-f-5", "name": "glob", "arguments": {
                "pattern": "**/*.txt",
            }}]},
            {"tool_calls": [{"id": "call-f-6", "name": "file_op", "arguments": {
                "action": "copy", "path": "edit.txt", "destination": "copy.txt",
            }}]},
            {"tool_calls": [{"id": "call-f-7", "name": "read_file", "arguments": {"path": "copy.txt"}}]},
            {"content": "files done"},
        ]
        file_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, file_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "edit files", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} file tool session failed: {status} {session}")
            file_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, file_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, file_sessions["rust"])
        for key in go_data:
            e2e.compare(f"filetools.{key}", go_data[key], rust_data[key])
        for path in ("edit.txt", "added.txt", "copy.txt"):
            e2e.compare_call(f"filetools.{path}",
                             "GET",
                             f"/projects/{go_project}/files/content?path={path}",
                             f"/projects/{rust_project}/files/content?path={path}")

        # 16. Knowledge tools (get_kb_doc/search_kb/list_kb_docs)
        knowledge_ids = {}
        for side in ("go", "rust"):
            status, _, base = e2e.request(side, "POST", "/knowledge/bases", {
                "name": f"E2E KB {side}", "description": "knowledge parity",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} kb create failed: {status} {base}")
            status, _, doc = e2e.request(side, "POST", f"/knowledge/bases/{base['id']}/docs", {
                "title": "Guide", "content": "# Guide" + chr(10) + chr(10) + "Use the tool wisely." + chr(10),
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} kb doc create failed: {status} {doc}")
            knowledge_ids[side] = doc["id"]
        knowledge_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            knowledge_responses = [
                {"tool_calls": [{"id": "call-kb-1", "name": "get_kb_doc", "arguments": {
                    "doc_id": knowledge_ids[side],
                }}]},
                {"tool_calls": [{"id": "call-kb-2", "name": "search_kb", "arguments": {
                    "query": "tool",
                }}]},
                {"tool_calls": [{"id": "call-kb-3", "name": "list_kb_docs", "arguments": {}}]},
                {"content": "knowledge done"},
            ]
            mock.queue(side, knowledge_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "check knowledge", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} knowledge session failed: {status} {session}")
            knowledge_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, knowledge_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, knowledge_sessions["rust"])
        for key in go_data:
            e2e.compare(f"knowledge.{key}", go_data[key], rust_data[key])

        # 17. Session with image attachment (data URL)
        png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
        attachment_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [{"content": "image seen"}])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "look at image", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
                "attachments": [{
                    "type": "image", "name": "pixel.png", "mimeType": "image/png",
                    "data": f"data:image/png;base64,{png_b64}",
                }],
            })
            if status != 201:
                raise RuntimeError(f"{side} attachment session failed: {status} {session}")
            attachment_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, attachment_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, attachment_sessions["rust"])
        for key in go_data:
            e2e.compare(f"attachment.{key}", go_data[key], rust_data[key])

        # 18. Usage query filters (project/model/agent/series grains)
        for label, suffix_go, suffix_rust in [
            ("usage.models.project", f"/usage/models?project_id={go_project}", f"/usage/models?project_id={rust_project}"),
            ("usage.agents.project", f"/usage/agents?project_id={go_project}", f"/usage/agents?project_id={rust_project}"),
            ("usage.summary.project", f"/usage/summary?project_id={go_project}", f"/usage/summary?project_id={rust_project}"),
            ("usage.summary.model", "/usage/summary?model=openai/gpt-4o", "/usage/summary?model=openai/gpt-4o"),
            ("usage.summary.project_model", f"/usage/summary?project_id={go_project}&model=openai/gpt-4o", f"/usage/summary?project_id={rust_project}&model=openai/gpt-4o"),
            ("usage.series.model", f"/usage/series?grain=model&project_id={go_project}", f"/usage/series?grain=model&project_id={rust_project}"),
            ("usage.series.agent", f"/usage/series?grain=agent&project_id={go_project}", f"/usage/series?grain=agent&project_id={rust_project}"),
            ("usage.series.week", f"/usage/series?period=week&project_id={go_project}", f"/usage/series?period=week&project_id={rust_project}"),
            ("usage.series.month", "/usage/series?period=month", "/usage/series?period=month"),
        ]:
            e2e.compare_call(label, "GET", suffix_go, suffix_rust)

        # 19. Tool error parity (missing match, invalid patch, missing row/file)
        error_responses_base = [
            {"tool_calls": [{"id": "call-err-1", "name": "read_file", "arguments": {"path": "edit.txt"}}]},
            {"tool_calls": [{"id": "call-err-2", "name": "edit", "arguments": {
                "path": "edit.txt", "oldString": "delta", "newString": "x",
            }}]},
            {"tool_calls": [{"id": "call-err-3", "name": "apply_patch", "arguments": {
                "patch": "not a patch",
            }}]},
            {"tool_calls": [{"id": "call-err-4", "name": "table_get", "arguments": {
                "scope": "project", "table": "notes", "key": "missing-key",
            }}]},
            {"tool_calls": [{"id": "call-err-5", "name": "read_file", "arguments": {"path": "missing.txt"}}]},
            {"content": "errors done"},
        ]
        error_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, error_responses_base)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "trigger errors", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} error session failed: {status} {session}")
            error_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, error_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, error_sessions["rust"])
        for key in go_data:
            e2e.compare(f"toolerrors.{key}", go_data[key], rust_data[key])

        # 20. Auto title generation (async title call routed by mock marker)
        title_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [{"content": "main answer"}])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "discuss rust ownership", "agentId": "team",
                "projectId": project, "modelId": "openai/gpt-4o",
            })
            if status != 201:
                raise RuntimeError(f"{side} title session failed: {status} {session}")
            sid = session["id"]
            title_sessions[side] = sid
            e2e.wait_turn_done(side, sid, 1)
            deadline = time.time() + 8
            while time.time() < deadline:
                _, _, current = e2e.request(side, "GET", f"/sessions/{sid}")
                if current.get("title") == "Auto Title":
                    break
                time.sleep(0.05)
        go_data = e2e.collect_session("go", go_project, title_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, title_sessions["rust"])
        for key in go_data:
            e2e.compare(f"autotitle.{key}", go_data[key], rust_data[key])

        # 21. read_skill body/resource/missing parity
        skill_responses = [
            {"tool_calls": [{"id": "call-skill-1", "name": "read_skill", "arguments": {
                "id": "debugging",
            }}]},
            {"tool_calls": [{"id": "call-skill-2", "name": "read_skill", "arguments": {
                "path": "debugging/SKILL.md",
            }}]},
            {"tool_calls": [{"id": "call-skill-3", "name": "read_skill", "arguments": {
                "id": "missing-skill",
            }}]},
            {"content": "skills done"},
        ]
        skill_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, skill_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "read skills", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} skill session failed: {status} {session}")
            skill_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        go_data = e2e.collect_session("go", go_project, skill_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, skill_sessions["rust"])
        for key in go_data:
            e2e.compare(f"readskill.{key}", go_data[key], rust_data[key])

        def skill_request(side):
            for call in mock.calls:
                if call[0] != side:
                    continue
                body = call[2]
                messages = body.get("messages", []) if isinstance(body, dict) else []
                raw = json.dumps(messages, ensure_ascii=False)
                if "read skills" not in raw:
                    continue
                system_text = ""
                for message in messages:
                    if message.get("role") == "system":
                        content = message.get("content")
                        if isinstance(content, str):
                            system_text = content
                        elif isinstance(content, list):
                            system_text = "".join(
                                part.get("text", "") for part in content
                                if isinstance(part, dict)
                            )
                        break
                start = system_text.find("<available_skills>")
                end = system_text.find("</available_skills>")
                block = system_text[start:end + len("</available_skills>")] if start >= 0 and end >= 0 else ""
                tool_schema = None
                for tool in body.get("tools", []) if isinstance(body, dict) else []:
                    function = tool.get("function", tool) if isinstance(tool, dict) else {}
                    if function.get("name") == "read_skill":
                        tool_schema = function
                        break
                return block, tool_schema
            return "", None
        go_block, go_schema = skill_request("go")
        rust_block, rust_schema = skill_request("rust")
        retired_skill_block = re.compile(
            r"\n  <skill>\n    <id>(?:document-writing|playable-slides|sheet-writing)</id>\n    <description>.*?</description>\n  </skill>",
            re.S,
        )
        go_block = retired_skill_block.sub("", go_block)
        if not go_block or not rust_block:
            raise RuntimeError(f"available_skills block missing: go={bool(go_block)} rust={bool(rust_block)}")
        e2e.compare("readskill.prompt_block", go_block, rust_block)
        e2e.compare("readskill.schema", go_schema, rust_schema)

        # 22. read_image with vision model + non-vision error parity
        image_paths = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            boundary = "----e2eimage" + side
            png = base64.b64decode(
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
            )
            body = (
                f"--{boundary}" + chr(13) + chr(10)
                + 'Content-Disposition: form-data; name="file"; filename="pixel.png"' + chr(13) + chr(10)
                + "Content-Type: image/png" + chr(13) + chr(10) + chr(13) + chr(10)
            ).encode() + png + (chr(13) + chr(10) + f"--{boundary}--" + chr(13) + chr(10)).encode()
            server = e2e.go if side == "go" else e2e.rust
            status, payload, _ = server.request(
                "POST", f"/projects/{project}/files/upload",
                headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
                raw_body=body,
            )
            if status != 200:
                raise RuntimeError(f"{side} png upload failed: {status} {payload}")
            uploaded = json.loads(payload.decode("utf-8"))
            image_paths[side] = uploaded.get("path") or "uploads/pixel.png"
            status, _, cfg = e2e.request(side, "PUT", "/model-configs", [
                {"model": "gpt-4o-vision", "context_window": 128000, "max_output": 4096, "vision": True},
            ])
            if status != 200:
                raise RuntimeError(f"{side} model configs failed: {status} {cfg}")
        image_sessions = {}
        novision_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            path = image_paths[side]
            mock.queue(side, [
                {"tool_calls": [{"id": "call-img-1", "name": "read_image", "arguments": {"path": path}}]},
                {"content": "image read done"},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "read image", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o-vision", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} vision session failed: {status} {session}")
            image_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
            mock.queue(side, [
                {"tool_calls": [{"id": "call-img-2", "name": "read_image", "arguments": {"path": path}}]},
                {"content": "no vision done"},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "read image no vision", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} novision session failed: {status} {session}")
            novision_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        for label, sessions in [("readimage", image_sessions), ("readimage.novision", novision_sessions)]:
            go_data = e2e.collect_session("go", go_project, sessions["go"])
            rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
            for key in go_data:
                e2e.compare(f"{label}.{key}", go_data[key], rust_data[key])

        # 23. delegate child ask_user round trip
        delegate_ask_responses = [
            {"tool_calls": [{"id": "call-da-1", "name": "delegate_agent", "arguments": {
                "agent_id": "explorer", "goal": "ask the child",
            }}]},
            {"tool_calls": [{"id": "call-da-2", "name": "ask_user", "arguments": {
                "question": "Child question", "options": ["Yes", "No"],
            }}]},
            {"content": "child picked"},
            {"content": "parent done"},
        ]
        delegate_ask_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, delegate_ask_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "delegate ask", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} delegate ask session failed: {status} {session}")
            sid = session["id"]
            delegate_ask_sessions[side] = sid
            deadline = time.time() + 10
            ask_event = None
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "ask_user.pending":
                        ask_event = event
                        break
                if ask_event:
                    break
                time.sleep(0.05)
            if not ask_event:
                raise RuntimeError(f"{side} child ask missing")
            ask_id = ask_event["payload"].get("askId") or ask_event["payload"].get("callId")
            status, _, resolved = e2e.request(side, "POST", f"/asks/{ask_id}/resolve", {"answer": "Yes"})
            if status != 200:
                raise RuntimeError(f"{side} child ask resolve failed: {status} {resolved}")
            e2e.wait_turn_done(side, sid, 1)
        go_data = e2e.collect_session("go", go_project, delegate_ask_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, delegate_ask_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegateask.{key}", go_data[key], rust_data[key])

        # 24. MCP stdio server discovery + tool call success/error
        mcp_script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "mock_mcp_server.py")
        mcp_servers = {}
        for side in ("go", "rust"):
            status, _, server = e2e.request(side, "POST", "/mcp/servers", {
                "id": "mockmcp",
                "name": "Mock MCP",
                "description": "mock stdio mcp",
                "transport": "stdio",
                "command": "python3",
                "args": mcp_script,
                "enabled": True,
                "ambientMount": True,
                "toolTimeout": 30,
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} mcp create failed: {status} {server}")
            mcp_servers[side] = server.get("id") or "mockmcp"
        e2e.compare_call("mcp.get",
                         "GET", f"/mcp/servers/{mcp_servers['go']}",
                         f"/mcp/servers/{mcp_servers['rust']}")
        e2e.compare_call("mcp.refresh",
                         "POST", f"/mcp/servers/{mcp_servers['go']}/refresh-tools",
                         f"/mcp/servers/{mcp_servers['rust']}/refresh-tools", body={})
        e2e.compare_call("mcp.catalog",
                         "GET", "/mcp/catalog", "/mcp/catalog")
        mcp_responses = [
            {"tool_calls": [{"id": "call-mcp-1", "name": "mcp_mock_mcp_echo", "arguments": {
                "text": "hello mcp",
            }}]},
            {"tool_calls": [{"id": "call-mcp-2", "name": "mcp_mock_mcp_fail", "arguments": {}}]},
            {"content": "mcp done"},
        ]
        mcp_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, mcp_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "use mcp", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} mcp session failed: {status} {session}")
            sid = session["id"]
            mcp_sessions[side] = sid
            decided = set()
            deadline = time.time() + 20
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                ask = None
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        approval_id = event.get("payload", {}).get("approvalId")
                        if approval_id and approval_id not in decided:
                            ask = approval_id
                if ask:
                    status, _, body = e2e.request(side, "POST", f"/approvals/{ask}/decide", {
                        "approved": True, "scope": "once",
                    })
                    if status != 200:
                        raise RuntimeError(f"{side} mcp approval failed: {status} {body}")
                    decided.add(ask)
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                if turns and turns[-1].get("status") != "running":
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} mcp turn timeout")
            e2e.wait_turn_done(side, sid, 1, timeout=10)
        go_data = e2e.collect_session("go", go_project, mcp_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, mcp_sessions["rust"])
        for key in go_data:
            e2e.compare(f"mcp.{key}", go_data[key], rust_data[key])

        # 25. Session compaction + incremental compaction projection
        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            if status != 200:
                raise RuntimeError(f"{side} get config failed: {status} {cfg}")
            runtime = cfg.setdefault("runtime", {})
            compaction = runtime.setdefault("compaction", {})
            compaction["enabled"] = True
            compaction["triggerRatio"] = 0.000001
            compaction["cutTokens"] = 1
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} put config failed: {status} {updated}")
        compaction_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [{"content": "first answer"}])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "first goal", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} compaction session failed: {status} {session}")
            sid = session["id"]
            compaction_sessions[side] = sid
            e2e.wait_turn_done(side, sid, 1)
            for turn_no, (goal, answer) in enumerate([
                ("second goal", "second answer"),
                ("third goal", "third answer"),
                ("fourth goal", "fourth answer"),
            ], start=2):
                mock.queue(side, [{"content": answer}])
                status, _, sent = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                    "userInput": goal, "modelId": "openai/gpt-4o",
                })
                if status not in (200, 201):
                    raise RuntimeError(f"{side} compaction turn {turn_no} failed: {status} {sent}")
                e2e.wait_turn_done(side, sid, turn_no)
            e2e.wait_turn_done(side, sid, 4)
        go_data = e2e.collect_session("go", go_project, compaction_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, compaction_sessions["rust"])
        for key in go_data:
            e2e.compare(f"compaction.{key}", go_data[key], rust_data[key])
        go_tid = go_data["turns"][0]["id"]
        rust_tid = rust_data["turns"][0]["id"]
        gs, gb = e2e.turn_log("go", compaction_sessions["go"], go_tid)
        rs, rb = e2e.turn_log("rust", compaction_sessions["rust"], rust_tid)
        if gs == rs:
            e2e.compare("compaction.turn_log", gb, rb)
        else:
            e2e.failures.append("compaction.turn_log")
        # 26. MCP streamable-http transport (JSON + SSE tool results)
        http_servers = {}
        for side, mock_url in [("go", go_mcp_http.url), ("rust", rust_mcp_http.url)]:
            status, _, server = e2e.request(side, "POST", "/mcp/servers", {
                "id": "httpmcp",
                "name": "HTTP MCP",
                "description": "mock streamable http mcp",
                "transport": "streamable-http",
                "url": mock_url,
                "enabled": True,
                "ambientMount": True,
                "toolTimeout": 30,
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} http mcp create failed: {status} {server}")
            http_servers[side] = server.get("id") or "httpmcp"
        e2e.compare_call("mcpmcp.get",
                         "GET", f"/mcp/servers/{http_servers['go']}",
                         f"/mcp/servers/{http_servers['rust']}")
        http_responses = [
            {"tool_calls": [{"id": "call-httpmcp-1", "name": "mcp_http_mcp_echo", "arguments": {
                "text": "hi http",
            }}]},
            {"tool_calls": [{"id": "call-httpmcp-2", "name": "mcp_http_mcp_sse", "arguments": {
                "text": "hi sse",
            }}]},
            {"tool_calls": [{"id": "call-httpmcp-3", "name": "mcp_http_mcp_fail", "arguments": {}}]},
            {"content": "http mcp done"},
        ]
        http_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, http_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "use http mcp", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} http mcp session failed: {status} {session}")
            sid = session["id"]
            http_sessions[side] = sid
            decided = set()
            deadline = time.time() + 20
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                ask = None
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        approval_id = event.get("payload", {}).get("approvalId")
                        if approval_id and approval_id not in decided:
                            ask = approval_id
                if ask:
                    status, _, body = e2e.request(side, "POST", f"/approvals/{ask}/decide", {
                        "approved": True, "scope": "once",
                    })
                    if status != 200:
                        raise RuntimeError(f"{side} http mcp approval failed: {status} {body}")
                    decided.add(ask)
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                if turns and turns[-1].get("status") != "running":
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} http mcp turn timeout")
            e2e.wait_turn_done(side, sid, 1, timeout=10)
        go_data = e2e.collect_session("go", go_project, http_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, http_sessions["rust"])
        for key in go_data:
            e2e.compare(f"httpmcp.{key}", go_data[key], rust_data[key])
        def http_mcp_requests(mock):
            out = []
            for path, headers, message in mock.requests:
                method = message.get("method")
                lower_headers = {key.lower(): value for key, value in headers.items()}
                item = {"path": path, "method": method}
                session = lower_headers.get("mcp-session-id")
                if session:
                    item["session"] = session
                if method == "initialize":
                    item["params"] = message.get("params")
                elif method == "notifications/initialized":
                    item["params"] = message.get("params")
                elif method == "tools/list":
                    item["params"] = message.get("params")
                elif method == "tools/call":
                    params = message.get("params") or {}
                    item["name"] = params.get("name")
                    item["arguments"] = params.get("arguments")
                out.append(item)
            return out
        e2e.compare("httpmcp.requests", http_mcp_requests(go_mcp_http), http_mcp_requests(rust_mcp_http))

        # 27. Delegate child approval round trip
        sheller = {
            "id": "sheller",
            "name": "Sheller",
            "description": "Subagent that runs shell commands",
            "persona": "Shell specialist",
            "mode": "subagent",
            "systemPrompt": "You run one shell command.",
            "steps": 8,
            "skillIds": [],
            "tools": [{"toolId": "exec_shell", "riskLevel": "low"}],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        }
        for side in ("go", "rust"):
            status, _, created = e2e.request(side, "POST", "/agents", sheller)
            if status not in (200, 201):
                raise RuntimeError(f"{side} sheller create failed: {status} {created}")
        child_approval_responses = [
            {"tool_calls": [{"id": "call-da-shell-1", "name": "delegate_agent", "arguments": {
                "agent_id": "sheller", "goal": "run child command",
            }}]},
            {"tool_calls": [{"id": "call-child-exec-1", "name": "exec_shell", "arguments": {
                "command": "echo child-approved",
            }}]},
            {"content": "child shell finished"},
            {"content": "parent shell finished"},
        ]
        child_approval_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, child_approval_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "delegate shell approval", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} child approval session failed: {status} {session}")
            sid = session["id"]
            child_approval_sessions[side] = sid
            deadline = time.time() + 15
            approval_id = None
            while time.time() < deadline and not approval_id:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        approval_id = event.get("payload", {}).get("approvalId")
                        if approval_id:
                            break
                if not approval_id:
                    time.sleep(0.05)
            if not approval_id:
                raise RuntimeError(f"{side} child approval ask missing")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} child approval decide failed: {status} {decided}")
            deadline = time.time() + 15
            while time.time() < deadline:
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                _, _, session_state = e2e.request(side, "GET", f"/sessions/{sid}")
                if (
                    len(turns or []) >= 2
                    and all(turn.get("status") != "running" for turn in turns)
                    and session_state.get("status") != "active"
                ):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} child approval turn did not settle")
            time.sleep(0.15)
        go_data = e2e.collect_session("go", go_project, child_approval_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, child_approval_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegateapproval.{key}", go_data[key], rust_data[key])

        # 28. Cancel parent while delegate child awaits approval
        child_cancel_responses = [
            {"tool_calls": [{"id": "call-da-shell-2", "name": "delegate_agent", "arguments": {
                "agent_id": "sheller", "goal": "wait for approval",
            }}]},
            {"tool_calls": [{"id": "call-child-exec-2", "name": "exec_shell", "arguments": {
                "command": "echo child-cancelled",
            }}]},
        ]
        child_cancel_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, child_cancel_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "delegate cancel child", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} child cancel session failed: {status} {session}")
            sid = session["id"]
            child_cancel_sessions[side] = sid
            deadline = time.time() + 15
            approval_seen = False
            while time.time() < deadline and not approval_seen:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                approval_seen = any(
                    event.get("type") == "permission.ask"
                    for event in (events or [])
                )
                if not approval_seen:
                    time.sleep(0.05)
            if not approval_seen:
                raise RuntimeError(f"{side} child cancel approval ask missing")
            _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
            parent_turn = next(turn for turn in turns if not turn.get("nested"))
            status, _, cancelled = e2e.request(
                side, "DELETE", f"/sessions/{sid}/turns/{parent_turn['id']}"
            )
            if status != 200:
                raise RuntimeError(f"{side} parent cancel failed: {status} {cancelled}")
            deadline = time.time() + 15
            while time.time() < deadline:
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                _, _, session_state = e2e.request(side, "GET", f"/sessions/{sid}")
                if (
                    turns
                    and all(turn.get("status") != "running" for turn in turns)
                    and session_state.get("status") != "active"
                ):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} child cancel turn did not settle")
            time.sleep(0.15)
        go_data = e2e.collect_session("go", go_project, child_cancel_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, child_cancel_sessions["rust"])
        for key in go_data:
            if key == "events":
                continue
            e2e.compare(f"delegatecancel.{key}", go_data[key], rust_data[key])

        # Go itself emits permission.decided / nested turn.failed / parent
        # turn.failed concurrently during CancelTurn, so their relative order
        # varies between runs.  Compare the deterministic prefix strictly and
        # the concurrent cancellation tail as an exact multiset.
        def split_cancel_events(events):
            events = events or []
            for index, event in enumerate(events):
                if event.get("type") == "permission.ask":
                    return events[: index + 1], events[index + 1 :]
            return events, []

        go_prefix, go_tail = split_cancel_events(go_data.get("events"))
        rust_prefix, rust_tail = split_cancel_events(rust_data.get("events"))
        e2e.compare("delegatecancel.events.prefix", go_prefix, rust_prefix)
        def canonical_cancel_tail(events):
            out = []
            for event in events:
                item = {
                    key: value
                    for key, value in event.items()
                    if key not in ("seq", "createdAt")
                }
                out.append(item)
            return sorted(out, key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))

        e2e.compare(
            "delegatecancel.events.tail",
            canonical_cancel_tail(go_tail),
            canonical_cancel_tail(rust_tail),
        )

        # 29. Cancel while ask_user is waiting
        ask_cancel_responses = [
            {"tool_calls": [{"id": "call-ask-cancel-1", "name": "ask_user", "arguments": {
                "question": "Cancelable question", "options": ["A", "B"],
            }}]},
        ]
        ask_cancel_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, ask_cancel_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "ask then cancel", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} ask cancel session failed: {status} {session}")
            sid = session["id"]
            ask_cancel_sessions[side] = sid
            deadline = time.time() + 10
            ask_id = None
            while time.time() < deadline and not ask_id:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "ask_user.pending":
                        payload = event.get("payload", {})
                        ask_id = payload.get("askId") or payload.get("callId")
                        if ask_id:
                            break
                if not ask_id:
                    time.sleep(0.05)
            if not ask_id:
                raise RuntimeError(f"{side} ask cancel pending missing")
            _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
            turn_id = turns[0]["id"]
            status, _, cancelled = e2e.request(side, "DELETE", f"/sessions/{sid}/turns/{turn_id}")
            if status != 200:
                raise RuntimeError(f"{side} ask cancel failed: {status} {cancelled}")
            e2e.wait_turn_done(side, sid, 1)
            time.sleep(0.1)
        go_data = e2e.collect_session("go", go_project, ask_cancel_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, ask_cancel_sessions["rust"])
        for key in go_data:
            e2e.compare(f"askcancel.{key}", go_data[key], rust_data[key])
        e2e.compare_call(
            "askcancel.resolve_expired",
            "POST",
            "/asks/missing/resolve",
            "/asks/missing/resolve",
            {"answer": "late"},
        )

        # 30. Cancel while approval is waiting (approval expires + decided event)
        approval_cancel_responses = [
            {"tool_calls": [{"id": "call-appr-cancel-1", "name": "exec_shell", "arguments": {
                "command": "echo cancel-me",
            }}]},
        ]
        approval_cancel_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, approval_cancel_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "approve then cancel", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} approval cancel session failed: {status} {session}")
            sid = session["id"]
            approval_cancel_sessions[side] = sid
            deadline = time.time() + 10
            approval_id = None
            while time.time() < deadline and not approval_id:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == "permission.ask":
                        approval_id = event.get("payload", {}).get("approvalId")
                        if approval_id:
                            break
                if not approval_id:
                    time.sleep(0.05)
            if not approval_id:
                raise RuntimeError(f"{side} approval cancel ask missing")
            _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
            turn_id = turns[0]["id"]
            status, _, cancelled = e2e.request(side, "DELETE", f"/sessions/{sid}/turns/{turn_id}")
            if status != 200:
                raise RuntimeError(f"{side} approval cancel failed: {status} {cancelled}")
            e2e.wait_turn_done(side, sid, 1)
            time.sleep(0.1)
        go_data = e2e.collect_session("go", go_project, approval_cancel_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, approval_cancel_sessions["rust"])
        for key in go_data:
            if key == "events":
                continue
            e2e.compare(f"approvalcancel.{key}", go_data[key], rust_data[key])

        def split_approval_cancel_events(events):
            events = events or []
            for index, event in enumerate(events):
                if event.get("type") == "permission.ask":
                    return events[: index + 1], events[index + 1 :]
            return events, []

        go_prefix, go_tail = split_approval_cancel_events(go_data.get("events"))
        rust_prefix, rust_tail = split_approval_cancel_events(rust_data.get("events"))
        e2e.compare("approvalcancel.events.prefix", go_prefix, rust_prefix)

        def canonical_events(events):
            out = []
            for event in events:
                out.append({
                    key: value
                    for key, value in event.items()
                    if key not in ("seq", "createdAt")
                })
            return sorted(out, key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))

        e2e.compare(
            "approvalcancel.events.tail",
            canonical_events(go_tail),
            canonical_events(rust_tail),
        )


        # 31. Parallel delegation: two child agents in one parent response
        def wait_session_turns(side, sid, expected, timeout=20):
            deadline = time.time() + timeout
            while time.time() < deadline:
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                _, _, state = e2e.request(side, "GET", f"/sessions/{sid}")
                if (
                    isinstance(turns, list)
                    and len(turns) >= expected
                    and all(turn.get("status") != "running" for turn in turns)
                    and state.get("status") != "active"
                ):
                    return turns, state
                time.sleep(0.05)
            raise RuntimeError(f"{side} session {sid} turns did not settle")

        def canonical_events(events):
            out = []
            for event in events or []:
                item = {
                    key: value
                    for key, value in event.items()
                    if key not in ("seq", "createdAt")
                }
                out.append(item)
            return sorted(out, key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))

        parallel_responses = [
            {"tool_calls": [
                {"id": "call-par-1", "name": "delegate_agent", "arguments": {
                    "agent_id": "explorer", "goal": "parallel branch one",
                }},
                {"id": "call-par-2", "name": "delegate_agent", "arguments": {
                    "agent_id": "explorer", "goal": "parallel branch two",
                }},
            ]},
            {"content": "parallel child result"},
            {"content": "parallel child result"},
            {"content": "parallel parent done"},
        ]
        parallel_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, parallel_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "parallel delegate", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} parallel delegate session failed: {status} {session}")
            parallel_sessions[side] = session["id"]
            wait_session_turns(side, session["id"], 3)
            time.sleep(0.2)
        go_data = e2e.collect_session("go", go_project, parallel_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, parallel_sessions["rust"])
        for key in ("session", "usage", "file_changes"):
            e2e.compare(f"delegateparallel.{key}", go_data[key], rust_data[key])
        e2e.compare(
            "delegateparallel.turns",
            sorted(go_data["turns"], key=lambda item: (item.get("goal", ""), item.get("nested", False))),
            sorted(rust_data["turns"], key=lambda item: (item.get("goal", ""), item.get("nested", False))),
        )
        e2e.compare(
            "delegateparallel.events",
            canonical_events(go_data["events"]),
            canonical_events(rust_data["events"]),
        )
        e2e.compare(
            "delegateparallel.usage_summary",
            go_data["usage_summary"],
            rust_data["usage_summary"],
        )

        # 32. Nested delegation: child subagent delegates to a leaf subagent
        leaf = {
            "id": "leaf",
            "name": "Leaf",
            "description": "Leaf worker",
            "persona": "Leaf specialist",
            "mode": "subagent",
            "systemPrompt": "You are a leaf worker.",
            "steps": 6,
            "skillIds": [],
            "tools": [],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        }
        coordinator = {
            "id": "coordinator",
            "name": "Coordinator",
            "description": "Subagent that delegates",
            "persona": "Coordinator",
            "mode": "subagent",
            "systemPrompt": "You coordinate other agents.",
            "steps": 8,
            "skillIds": [],
            "tools": [],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": True,
        }
        for side in ("go", "rust"):
            for body in (leaf, coordinator):
                status, _, created = e2e.request(side, "POST", "/agents", body)
                if status not in (200, 201):
                    raise RuntimeError(f"{side} create {body['id']} failed: {status} {created}")
        nested_responses = [
            {"tool_calls": [{"id": "call-nest-1", "name": "delegate_agent", "arguments": {
                "agent_id": "coordinator", "goal": "outer goal",
            }}]},
            {"tool_calls": [{"id": "call-nest-2", "name": "delegate_agent", "arguments": {
                "agent_id": "leaf", "goal": "inner goal",
            }}]},
            {"content": "leaf result"},
            {"content": "coordinator result"},
            {"content": "nested parent final"},
        ]
        nested_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, nested_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "nested delegate", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} nested delegate session failed: {status} {session}")
            nested_sessions[side] = session["id"]
            wait_session_turns(side, session["id"], 3)
            time.sleep(0.2)
        go_data = e2e.collect_session("go", go_project, nested_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, nested_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegatenested.{key}", go_data[key], rust_data[key])
        go_tid = next(t["id"] for t in go_data["turns"] if not t.get("nested"))
        rust_tid = next(t["id"] for t in rust_data["turns"] if not t.get("nested"))
        gs, gb = e2e.turn_log("go", nested_sessions["go"], go_tid)
        rs, rb = e2e.turn_log("rust", nested_sessions["rust"], rust_tid)
        if gs == rs:
            e2e.compare("delegatenested.turn_log", gb, rb)
        else:
            e2e.failures.append("delegatenested.turn_log")
            print(f"FAIL delegatenested.turn_log: status go={gs} rust={rs}")

        # 33. Delegation depth is driven by runtime.team.maxDelegationDepth
        saved_depth = {}
        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            if status != 200:
                raise RuntimeError(f"{side} get config for depth failed: {status}")
            runtime = cfg.setdefault("runtime", {})
            team = runtime.setdefault("team", {})
            saved_depth[side] = team.get("maxDelegationDepth", 3)
            team["maxDelegationDepth"] = 1
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} put depth config failed: {status} {updated}")
        depth_responses = [
            {"tool_calls": [{"id": "call-depth-1", "name": "delegate_agent", "arguments": {
                "agent_id": "coordinator", "goal": "outer depth",
            }}]},
            {"tool_calls": [{"id": "call-depth-2", "name": "delegate_agent", "arguments": {
                "agent_id": "leaf", "goal": "inner depth",
            }}]},
            {"content": "depth fallback"},
            {"content": "depth parent final"},
        ]
        depth_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            try:
                mock.queue(side, depth_responses)
                status, _, session = e2e.request(side, "POST", "/sessions", {
                    "content": "depth limit", "agentId": "team", "projectId": project,
                    "modelId": "openai/gpt-4o", "skipAutoTitle": True,
                })
                if status != 201:
                    raise RuntimeError(f"{side} depth session failed: {status} {session}")
                depth_sessions[side] = session["id"]
                wait_session_turns(side, session["id"], 2)
                time.sleep(0.2)
            finally:
                status, _, cfg = e2e.request(side, "GET", "/config")
                runtime = cfg.setdefault("runtime", {})
                runtime.setdefault("team", {})["maxDelegationDepth"] = saved_depth[side]
                e2e.request(side, "PUT", "/config", cfg)
        go_data = e2e.collect_session("go", go_project, depth_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, depth_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegatedepth.{key}", go_data[key], rust_data[key])

        # 34. Unknown delegated agent error text
        unknown_responses = [
            {"tool_calls": [{"id": "call-unknown-1", "name": "delegate_agent", "arguments": {
                "agent_id": "missing-agent", "goal": "no such worker",
            }}]},
            {"content": "unknown handled"},
        ]
        unknown_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, unknown_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "missing worker", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} unknown delegate session failed: {status} {session}")
            unknown_sessions[side] = session["id"]
            wait_session_turns(side, session["id"], 1)
            time.sleep(0.2)
        go_data = e2e.collect_session("go", go_project, unknown_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, unknown_sessions["rust"])
        for key in go_data:
            e2e.compare(f"delegateunknown.{key}", go_data[key], rust_data[key])

        # 35. Pending message REST CRUD: update, delete, reorder, clear while turn runs.
        pending_ops_results = {}
        pending_ops_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [
                {"tool_calls": [{"id": "call-pending-ops-sleep", "name": "sleep", "arguments": {"seconds": 3}}]},
                {"content": "pending ops done"},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "pending ops start", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} pending ops session failed: {status} {session}")
            sid = session["id"]
            pending_ops_sessions[side] = sid
            deadline = time.time() + 8
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                if any(event.get("type") == "tool.running" for event in events or []):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} pending ops tool did not start")
            results = {}
            ids = []
            for text in ("first pending", "second pending", "third pending"):
                status, _, msg = e2e.request(side, "POST", f"/sessions/{sid}/pending", {
                    "content": text, "agentId": "team", "modelId": "openai/gpt-4o",
                })
                if status != 200:
                    raise RuntimeError(f"{side} pending ops enqueue failed: {status} {msg}")
                ids.append(msg["id"])
            results["list.initial"] = e2e.request(side, "GET", f"/sessions/{sid}/pending")[2]
            results["update"] = e2e.request(side, "PATCH", f"/sessions/{sid}/pending/{ids[0]}", {
                "content": "first edited",
            })[2]
            results["delete"] = e2e.request(side, "DELETE", f"/sessions/{sid}/pending/{ids[1]}")[2]
            results["reorder"] = e2e.request(side, "PUT", f"/sessions/{sid}/pending/order", {
                "ids": [ids[2], ids[0]],
            })[2]
            results["list.reordered"] = e2e.request(side, "GET", f"/sessions/{sid}/pending")[2]
            results["clear"] = e2e.request(side, "POST", f"/sessions/{sid}/pending/clear")[2]
            results["list.cleared"] = e2e.request(side, "GET", f"/sessions/{sid}/pending")[2]
            results["update.empty"] = e2e.request(side, "PATCH", f"/sessions/{sid}/pending/missing", {
                "content": "x",
            })
            pending_ops_results[side] = results
        for key in pending_ops_results["go"]:
            e2e.compare(f"pendingops.{key}", pending_ops_results["go"][key], pending_ops_results["rust"][key])
        for side in ("go", "rust"):
            e2e.wait_turn_done(side, pending_ops_sessions[side], 1)
        go_data = e2e.collect_session("go", go_project, pending_ops_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, pending_ops_sessions["rust"])
        for key in go_data:
            e2e.compare(f"pendingops.{key}", go_data[key], rust_data[key])

        # 36. Model config generation parameters are applied to Chat Completions requests.
        for side in ("go", "rust"):
            status, _, configs = e2e.request(side, "GET", "/model-configs")
            if status != 200:
                raise RuntimeError(f"{side} get model-configs failed: {status} {configs}")
            models = configs.get("models", []) if isinstance(configs, dict) else []
            models = [
                dict(model, temperature=0.25, top_p=0.9, frequency_penalty=0.1,
                     presence_penalty=0.2, stop=["STOP_X"], max_output=2048)
                if model.get("model") == "gpt-4o" else model
                for model in models
            ]
            if not any(model.get("model") == "gpt-4o" for model in models):
                models.insert(0, {
                    "model": "gpt-4o", "context_window": 128000, "max_output": 2048,
                    "temperature": 0.25, "top_p": 0.9, "frequency_penalty": 0.1,
                    "presence_penalty": 0.2, "stop": ["STOP_X"],
                })
            status, _, updated = e2e.request(side, "PUT", "/model-configs", models)
            if status != 200:
                raise RuntimeError(f"{side} put model-configs failed: {status} {updated}")
        param_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, [{"content": "params answered"}])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "check generation params", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} params session failed: {status} {session}")
            param_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1)
        request_params = {}
        for side in ("go", "rust"):
            calls = [
                call[2] for call in mock.calls
                if call[0] == side and "check generation params" in json.dumps(call[2], ensure_ascii=False)
            ]
            if not calls:
                raise RuntimeError(f"{side} params LLM call missing")
            body = calls[-1]
            request_params[side] = {
                key: body.get(key)
                for key in ("max_tokens", "temperature", "top_p", "frequency_penalty",
                            "presence_penalty", "stop", "tool_choice")
            }
        expected = {
            "max_tokens": 2048, "temperature": 0.25, "top_p": 0.9,
            "frequency_penalty": 0.1, "presence_penalty": 0.2, "stop": ["STOP_X"],
            "tool_choice": "auto",
        }
        e2e.compare("modelparams.request", request_params["go"], request_params["rust"])
        if request_params["go"] != expected or request_params["rust"] != expected:
            e2e.failures.append("modelparams.expected")
            print("FAIL modelparams.expected", request_params)
        else:
            e2e.passed += 1
            print("PASS modelparams.expected")
        go_data = e2e.collect_session("go", go_project, param_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, param_sessions["rust"])
        for key in go_data:
            e2e.compare(f"modelparams.{key}", go_data[key], rust_data[key])

        # 24. Model tool schemas must match Go descriptions and JSON parameters.
        tool_sets = {}
        for side in ("go", "rust"):
            tools_found = None
            for call in mock.calls:
                if call[0] == side and isinstance(call[2], dict) and call[2].get("tools"):
                    tools_found = call[2]["tools"]
                    break
            if tools_found is None:
                raise RuntimeError(f"{side} tool schema request missing")
            tool_sets[side] = {tool["function"]["name"]: tool for tool in tools_found}
        for name in sorted(set(tool_sets["go"]) | set(tool_sets["rust"])):
            e2e.compare(
                f"toolschema.{name}",
                tool_sets["go"].get(name),
                tool_sets["rust"].get(name),
            )

        # 37. Mid-turn pressure compaction (dedup/prune/snip) and dynamic model context limits.
        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            if status != 200:
                raise RuntimeError(f"{side} get config failed: {status} {cfg}")
            runtime = cfg.setdefault("runtime", {})
            compaction = runtime.setdefault("compaction", {})
            compaction.update({
                "enabled": True,
                "triggerRatio": 0.5,
                "lowWaterRatio": 1.0,
                "toolTruncate": 200,
                "keepRecentToolSteps": 1,
                "turnInterval": 999,
                "subInterval": 999,
            })
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} put config failed: {status} {updated}")
            status, _, configs = e2e.request(side, "GET", "/model-configs")
            if status != 200:
                raise RuntimeError(f"{side} get model-configs failed: {status} {configs}")
            models = configs.get("models", []) if isinstance(configs, dict) else []
            updated_models = []
            for model in models:
                item = dict(model)
                if item.get("model") == "gpt-4o":
                    item["context_window"] = 4000
                    item["max_output"] = 200
                updated_models.append(item)
            if not any(model.get("model") == "gpt-4o" for model in updated_models):
                updated_models.insert(0, {
                    "model": "gpt-4o", "context_window": 4000, "max_output": 200,
                })
            status, _, updated = e2e.request(side, "PUT", "/model-configs", updated_models)
            if status != 200:
                raise RuntimeError(f"{side} put model-configs failed: {status} {updated}")
        mid_usage = {"prompt_tokens": 2500, "completion_tokens": 2, "total_tokens": 2502}
        mid_responses = [
            {"tool_calls": [{"id": "mt-write-1", "name": "write", "arguments": {
                "path": "big1.txt", "content": "X" * 4000,
            }}], "usage": mid_usage},
            {"tool_calls": [{"id": "mt-write-2", "name": "write", "arguments": {
                "path": "big2.txt", "content": "Y" * 4000,
            }}], "usage": mid_usage},
            {"tool_calls": [{"id": "mt-read-1", "name": "read_file", "arguments": {
                "path": "big1.txt",
            }}], "usage": mid_usage},
            {"tool_calls": [{"id": "mt-read-2", "name": "read_file", "arguments": {
                "path": "big2.txt",
            }}], "usage": mid_usage},
            {"tool_calls": [{"id": "mt-read-3", "name": "read_file", "arguments": {
                "path": "big1.txt",
            }}], "usage": mid_usage},
            {"tool_calls": [{"id": "mt-read-4", "name": "read_file", "arguments": {
                "path": "big2.txt",
            }}], "usage": mid_usage},
            {"content": "mid-turn compacted done", "usage": mid_usage},
        ]
        mid_sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, mid_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "mid-turn compaction goal",
                "agentId": "team",
                "projectId": project,
                "modelId": "openai/gpt-4o",
                "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} mid-turn session failed: {status} {session}")
            mid_sessions[side] = session["id"]
            e2e.wait_turn_done(side, session["id"], 1, timeout=15)
        go_data = e2e.collect_session("go", go_project, mid_sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, mid_sessions["rust"])
        for key in go_data:
            e2e.compare(f"midturn.{key}", go_data[key], rust_data[key])
        mid_requests = {}
        for side in ("go", "rust"):
            bodies = [
                call[2] for call in mock.calls
                if call[0] == side
                and "mid-turn compaction goal" in json.dumps(call[2], ensure_ascii=False)
            ]
            if len(bodies) != len(mid_responses):
                e2e.failures.append(f"midturn.request_count.{side}")
                print(f"FAIL midturn.request_count.{side}: got {len(bodies)} want {len(mid_responses)}")
            mid_requests[side] = [
                [message for message in body.get("messages", []) if message.get("role") != "system"]
                for body in bodies
            ]
        e2e.compare("midturn.requests", mid_requests["go"], mid_requests["rust"])
        go_request_text = json.dumps(mid_requests["go"], ensure_ascii=False)
        for evidence, marker in [
            ("prune", "[... tool result middle pruned ...]"),
            ("dedup", "[dedup] read_file"),
        ]:
            if marker in go_request_text:
                e2e.passed += 1
                print(f"PASS midturn.evidence.{evidence}")
            else:
                e2e.failures.append(f"midturn.evidence.{evidence}")
                print(f"FAIL midturn.evidence.{evidence}")
        go_tid = go_data["turns"][0]["id"]
        rust_tid = rust_data["turns"][0]["id"]
        gs, gb = e2e.turn_log("go", mid_sessions["go"], go_tid)
        rs, rb = e2e.turn_log("rust", mid_sessions["rust"], rust_tid)
        if gs == rs:
            e2e.compare("midturn.turn_log", gb, rb)
        else:
            e2e.failures.append("midturn.turn_log")

        print("\n== SUMMARY ==")
        print(f"passed={e2e.passed} failed={len(e2e.failures)}")
        for failure in e2e.failures:
            print(" -", failure)
        return 1 if e2e.failures else 0
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        try:
            go_mcp_http.stop()
            rust_mcp_http.stop()
        except Exception:
            pass
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
