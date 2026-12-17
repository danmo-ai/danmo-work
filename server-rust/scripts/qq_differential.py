#!/usr/bin/env python3
"""Isolated Go/Rust QQ channel runtime differential.

Uses channel_https_proxy.py to redirect the frozen Go binary's hardcoded QQ
endpoints to per-side Python mocks, then drives the same Gateway/HTTP flows
through Go and Rust and compares REST, events, outbound requests and bindings.
"""
import argparse
import base64
import hashlib
import http.server
import json
import os
import shutil
import socket
import sqlite3
import struct
import tempfile
import threading
import time

import channel_https_proxy as proxy_mod
import rest_differential as rd
import turn_differential as td

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CRLF = chr(13) + chr(10)


class MockQqWs:
    def __init__(self):
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(5)
        self.port = self.sock.getsockname()[1]
        self.url = f"ws://127.0.0.1:{self.port}"
        self.frames = []
        self.conn = None
        self.ready = threading.Event()
        self.lock = threading.Lock()
        self.stop = False
        self.seq = 0
        self.thread = threading.Thread(target=self.accept_loop, daemon=True)
        self.thread.start()

    def accept_loop(self):
        while not self.stop:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                break
            threading.Thread(target=self.handle, args=(conn,), daemon=True).start()

    def read_exact(self, conn, count):
        data = b""
        while len(data) < count:
            chunk = conn.recv(count - len(data))
            if not chunk:
                return None
            data += chunk
        return data

    def read_frame(self, conn):
        header = self.read_exact(conn, 2)
        if header is None:
            return None
        opcode = header[0] & 0x0F
        masked = bool(header[1] & 0x80)
        length = header[1] & 0x7F
        if length == 126:
            raw = self.read_exact(conn, 2)
            if raw is None:
                return None
            length = struct.unpack("!H", raw)[0]
        elif length == 127:
            raw = self.read_exact(conn, 8)
            if raw is None:
                return None
            length = struct.unpack("!Q", raw)[0]
        mask = self.read_exact(conn, 4) if masked else b""
        payload = self.read_exact(conn, length) if length else b""
        if payload is None:
            return None
        if masked:
            payload = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
        return opcode, payload

    def send_frame(self, conn, opcode, payload):
        header = bytes([0x80 | opcode])
        length = len(payload)
        if length < 126:
            header += bytes([length])
        elif length < 65536:
            header += bytes([126]) + struct.pack("!H", length)
        else:
            header += bytes([127]) + struct.pack("!Q", length)
        conn.sendall(header + payload)

    def send_json(self, conn, value):
        self.send_frame(conn, 1, json.dumps(value).encode())

    def handle(self, conn):
        conn.settimeout(60)
        try:
            data = b""
            while b"\r\n\r\n" not in data:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                data += chunk
            headers = {}
            for line in data.decode("utf-8", "replace").split(CRLF)[1:]:
                if ":" in line:
                    key, value = line.split(":", 1)
                    headers[key.strip().lower()] = value.strip()
            key = headers.get("sec-websocket-key", "")
            accept = base64.b64encode(
                hashlib.sha1((key + WS_GUID).encode()).digest()
            ).decode()
            response = (
                "HTTP/1.1 101 Switching Protocols" + CRLF
                + "Upgrade: websocket" + CRLF
                + "Connection: Upgrade" + CRLF
                + f"Sec-WebSocket-Accept: {accept}" + CRLF + CRLF
            )
            conn.sendall(response.encode())
            self.conn = conn
            self.send_json(conn, {"op": 10, "d": {"heartbeat_interval": 30000}})
            while not self.stop:
                frame = self.read_frame(conn)
                if frame is None:
                    break
                opcode, payload = frame
                if opcode == 8:
                    break
                if opcode == 9:
                    self.send_frame(conn, 10, payload)
                    continue
                if opcode != 1:
                    continue
                try:
                    value = json.loads(payload.decode("utf-8"))
                except Exception:
                    continue
                with self.lock:
                    self.frames.append(value)
                if value.get("op") == 2:
                    self.send_json(conn, {
                        "op": 0, "s": 1, "t": "READY", "d": {"session_id": "qq-session-1"},
                    })
                    self.ready.set()
                elif value.get("op") == 1:
                    self.send_json(conn, {"op": 11})
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def send_dispatch(self, event_type, data):
        if not self.ready.wait(10):
            raise RuntimeError("qq gateway not ready")
        with self.lock:
            self.seq += 2
            seq = self.seq
        self.send_json(self.conn, {
            "op": 0, "s": seq, "t": event_type, "d": data,
        })

    def send_interaction(self, interaction_id, token, user_openid="u5", scene="c2c", chat_type=2, group_openid="", group_member_openid=""):
        self.send_dispatch("INTERACTION_CREATE", {
            "id": interaction_id,
            "type": 0,
            "scene": scene,
            "chat_type": chat_type,
            "user_openid": user_openid,
            "group_openid": group_openid,
            "group_member_openid": group_member_openid,
            "data": {"resolved": {
                "button_data": token,
                "button_id": "btn",
                "message_id": "qm-int-1",
            }},
        })

    def snapshot(self):
        with self.lock:
            return list(self.frames)

    def stop_server(self):
        self.stop = True
        try:
            self.sock.close()
        except Exception:
            pass
        try:
            if self.conn:
                self.conn.close()
        except Exception:
            pass


class MockQqBackend:
    def __init__(self, side, ws):
        self.side = side
        self.ws = ws
        self.requests = []
        self.counters = {}
        self.lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _handle(self):
                length = int(self.headers.get("Content-Length", "0") or "0")
                body = self.rfile.read(length) if length else b""
                status, headers, out = outer.handle_http(
                    self.command, self.path, dict(self.headers), body
                )
                self.send_response(status)
                for key, value in headers.items():
                    self.send_header(key, value)
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

            do_GET = _handle
            do_POST = _handle
            do_PUT = _handle
            do_PATCH = _handle

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def next_id(self, kind):
        with self.lock:
            self.counters[kind] = self.counters.get(kind, 0) + 1
            return f"{kind}-{self.counters[kind]}"

    def handle_http(self, method, path, headers, body):
        clean_path = path.split("?", 1)[0]
        canonical = clean_path
        if canonical == "/app/getAppAccessToken":
            canonical = "/token"
        parsed_body = None
        if body:
            try:
                parsed_body = json.loads(body.decode("utf-8"))
            except Exception:
                parsed_body = body.decode("utf-8", "replace")
        lower_headers = {str(k).lower(): v for k, v in headers.items()}
        with self.lock:
            self.requests.append({
                "method": method,
                "path": canonical,
                "body": parsed_body,
                "authorization": lower_headers.get("authorization", ""),
            })
        payload = None
        status = 200
        if canonical == "/token" and method == "POST":
            payload = {"access_token": "qq-token-1", "expires_in": 7200}
        elif canonical == "/gateway" and method == "GET":
            payload = {"url": self.ws.url}
        elif canonical.endswith("/stream_messages") and method == "POST":
            payload = {"id": self.next_id("stream")}
        elif canonical.endswith("/messages") and method == "POST":
            payload = {"id": self.next_id("msg")}
        elif canonical.startswith("/interactions/") and method == "PUT":
            payload = {"code": 0}
        else:
            payload = {}
        return status, {"Content-Type": "application/json"}, json.dumps(payload).encode()

    def snapshot_requests(self):
        with self.lock:
            return list(self.requests)

    def stop(self):
        try:
            self.server.shutdown()
        except Exception:
            pass


class MockQqMedia:
    def __init__(self):
        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                routes = {
                    "/pic.png": (b"PNGDATA-qq-media", "image/png"),
                    "/doc.pdf": (b"PDFDATA-qq-doc", "application/pdf"),
                    "/voice.silk": (b"AUDIODATA-qq-voice", "audio/silk"),
                    "/clip.mp4": (b"VIDEODATA-qq-video", "video/mp4"),
                }
                route = routes.get(self.path.split("?", 1)[0])
                if route:
                    body, ctype = route
                    self.send_response(200)
                    self.send_header("Content-Type", ctype)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    self.send_response(404)
                    self.end_headers()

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


def normalize_side_text(value):
    if isinstance(value, dict):
        return {k: normalize_side_text(v) for k, v in value.items()}
    if isinstance(value, list):
        return [normalize_side_text(v) for v in value]
    if isinstance(value, str):
        return value.replace("E2E-go", "E2E").replace("E2E-rust", "E2E")
    return value


def summarize_requests(requests):
    out = []
    for item in requests:
        body = item["body"]
        if isinstance(body, dict):
            body = dict(body)
            body.pop("msg_seq", None)
            body.pop("stream_msg_id", None)
        out.append(normalize_side_text({
            "method": item["method"],
            "path": item["path"],
            "body": body,
            "authorization": item["authorization"],
        }))
    return out


def wait_until(condition, timeout=15, label="condition"):
    deadline = time.time() + timeout
    while time.time() < deadline:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    raise RuntimeError(f"timeout waiting for {label}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="qq-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="qq-diff-catalog-")
    mock_llm = td.MockLlm()
    go_ws = MockQqWs()
    rust_ws = MockQqWs()
    go_backend = MockQqBackend("go", go_ws)
    rust_backend = MockQqBackend("rust", rust_ws)
    media = MockQqMedia()

    def proxy_handler(host, method, path, headers, body):
        if host == "bots.qq.com" and path.startswith("/app/getAppAccessToken"):
            path = "/token"
        return go_backend.handle_http(method, path, headers, body)

    proxy = proxy_mod.HttpsMockProxy(proxy_handler)
    go = rust = None
    try:
        with open(os.path.join(catalog_dir, "openai.json"), "w") as handle:
            json.dump({
                "id": "openai",
                "name": "OpenAI",
                "env": [],
                "models": {
                    td.CATALOG_MODEL: {
                        "id": td.CATALOG_MODEL,
                        "name": "GPT-4o",
                        "release_date": "2025-01-01",
                        "modalities": {"input": ["text"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock_llm.url}/v1"}},
                        "recommended_api": "chat-completions",
                    }
                },
            }, handle)
        go_env = proxy.go_env()
        go = rd.Server("go", args.go_bin, go_env, [mock_llm.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "WORK_QQ_TOKEN_URL": f"{rust_backend.url}/token",
            "WORK_QQ_API_BASE": rust_backend.url,
        }, [mock_llm.url], os.path.join(tmp, "rust.log"))
        go.base_paths.append(mock_llm.url)
        rust.base_paths.append(mock_llm.url)
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)

        configs = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, body = e2e.request(side, "PUT", "/channels/qq", {
                "enabled": True,
                "defaultAgentId": "team",
                "defaultModelId": "openai/gpt-4o",
                "autoApprove": False,
                "appId": "app-1",
                "clientSecret": "secret-1",
                "projectId": project,
                "groupDenyTools": ["exec_shell"],
            })
            if status != 200:
                raise RuntimeError(f"{side} qq configure failed: {status} {body}")
            configs[side] = body
        for label, ws in [("go_ws", go_ws), ("rust_ws", rust_ws)]:
            if not ws.ready.wait(10):
                raise RuntimeError(f"{label} qq gateway did not identify")
        e2e.compare("qq.configure", configs["go"], configs["rust"])
        e2e.compare_call("qq.status", "GET", "/channels/qq/status", "/channels/qq/status")

        def session_list(side):
            return e2e.request(side, "GET", "/sessions")[2]

        def send_text(ws, text, msg_id, openid="u1"):
            ws.send_dispatch("C2C_MESSAGE_CREATE", {
                "id": msg_id,
                "content": text,
                "author": {"user_openid": openid},
            })

        # Turn 1: plain C2C text.
        mock_llm.queue("go", [{"content": "hello from qq"}])
        mock_llm.queue("rust", [{"content": "hello from qq"}])
        send_text(go_ws, "hello qq", "m1")
        send_text(rust_ws, "hello qq", "m1")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "hello from qq" in str(r["body"].get("content_raw", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq reply")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "hello from qq" in str(r["body"].get("content_raw", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq reply")
        wait_until(lambda: any(
            s.get("content") == "hello qq" and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go qq session")
        wait_until(lambda: any(
            s.get("content") == "hello qq" and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust qq session")

        # Turn 2: exec_shell approval menu -> REST decide once -> final stream.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "qq-exec-1", "name": "exec_shell", "arguments": {
                    "command": "echo qq-approved",
                }}]},
                {"content": "qq command finished"},
            ])
        send_text(go_ws, "run command", "m2")
        send_text(rust_ws, "run command", "m2")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "需要授权工具执行" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq permission menu")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "需要授权工具执行" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq permission menu")
        def wait_event(side, sid, kind, timeout=15):
            deadline = time.time() + timeout
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") == kind:
                        return event
                time.sleep(0.05)
            raise RuntimeError(f"{side} event {kind} missing")

        for side in ("go", "rust"):
            sessions = session_list(side)
            target = next(s for s in sessions if s.get("content") == "hello qq")
            ask = wait_event(side, target["id"], "permission.ask")
            approval_id = ask.get("payload", {}).get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} qq approval decide failed: {status} {decided}")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "qq command finished" in str(r["body"].get("content_raw", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq approval final")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "qq command finished" in str(r["body"].get("content_raw", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq approval final")

        # Turn 3: group @ message uses group send endpoint.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "hello group"}])
        go_ws.send_dispatch("GROUP_AT_MESSAGE_CREATE", {
            "id": "g1", "content": "@bot hello group", "group_openid": "group-1",
            "author": {"member_openid": "member-1"},
        })
        rust_ws.send_dispatch("GROUP_AT_MESSAGE_CREATE", {
            "id": "g1", "content": "@bot hello group", "group_openid": "group-1",
            "author": {"member_openid": "member-1"},
        })
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-1/messages"
            and isinstance(r.get("body"), dict)
            and "hello group" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq group reply")
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-1/messages"
            and isinstance(r.get("body"), dict)
            and "hello group" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq group reply")

        # Turn 3: /project list & switch, then a new session in project 2.
        projects = {}
        for side in ("go", "rust"):
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": "QQTwo", "directory": "",
            })
            if status != 201:
                raise RuntimeError(f"{side} second project failed: {status} {project}")
            projects[side] = project["id"]
        send_text(go_ws, "/project", "m4", openid="u2")
        send_text(rust_ws, "/project", "m4", openid="u2")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "选择项目" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq project menu")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "选择项目" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq project menu")
        send_text(go_ws, "/project QQTwo", "m5", openid="u2")
        send_text(rust_ws, "/project QQTwo", "m5", openid="u2")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "已切换到项目" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq project switch")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "已切换到项目" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq project switch")
        mock_llm.queue("go", [{"content": "project two reply"}])
        mock_llm.queue("rust", [{"content": "project two reply"}])
        send_text(go_ws, "hello two", "m6", openid="u2")
        send_text(rust_ws, "hello two", "m6", openid="u2")
        wait_until(lambda: any(
            s.get("projectId") == projects["go"] and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go qq project two session")
        wait_until(lambda: any(
            s.get("projectId") == projects["rust"] and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust qq project two session")
        # Turn 4: ask_user menu -> REST resolve -> final stream.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "qq-ask-1", "name": "ask_user", "arguments": {
                    "question": "Pick one", "options": ["A", "B"],
                }}]},
                {"content": "picked B"},
            ])
        send_text(go_ws, "ask me", "m7", openid="u3")
        send_text(rust_ws, "ask me", "m7", openid="u3")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "Pick one" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq ask menu")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict)
            and "Pick one" in str(r["body"].get("markdown", {}).get("content", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq ask menu")
        for side in ("go", "rust"):
            target = next(s for s in session_list(side) if s.get("content") == "ask me")
            ask = wait_event(side, target["id"], "ask_user.pending")
            ask_id = ask.get("payload", {}).get("askId") or ask.get("payload", {}).get("callId")
            status, _, resolved = e2e.request(side, "POST", f"/asks/{ask_id}/resolve", {"answer": "B"})
            if status != 200:
                raise RuntimeError(f"{side} qq ask resolve failed: {status} {resolved}")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "picked B" in str(r["body"].get("content_raw", ""))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq ask final")
        wait_until(lambda: any(
            isinstance(r.get("body"), dict) and r["body"].get("input_state") == 10 and "picked B" in str(r["body"].get("content_raw", ""))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq ask final")
        wait_until(lambda: any(
            s.get("content") == "ask me" and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go qq ask session")
        wait_until(lambda: any(
            s.get("content") == "ask me" and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust qq ask session")
        # Turn 5: group image attachment with group deny-tools policy.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"delay": 0.3, "tool_calls": [{"id": "qq-policy-exec", "name": "exec_shell", "arguments": {
                    "command": "echo should-be-denied",
                }}]},
                {"content": "group policy final"},
            ])
        group_payload = {
            "id": "g2", "content": "@bot analyze image", "group_openid": "group-2",
            "author": {"member_openid": "member-2"},
            "attachments": [{
                "url": f"{media.url}/pic.png",
                "content_type": "image/png",
                "filename": "pic.png",
            }],
        }
        go_ws.send_dispatch("GROUP_AT_MESSAGE_CREATE", group_payload)
        rust_ws.send_dispatch("GROUP_AT_MESSAGE_CREATE", group_payload)
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-2/messages"
            and isinstance(r.get("body"), dict)
            and "群策略禁止工具" in str(r.get("body"))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq group deny notice")
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-2/messages"
            and isinstance(r.get("body"), dict)
            and "群策略禁止工具" in str(r.get("body"))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq group deny notice")
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-2/messages"
            and isinstance(r.get("body"), dict)
            and "group policy final" in str(r.get("body"))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq group policy final")
        wait_until(lambda: any(
            r["path"] == "/v2/groups/group-2/messages"
            and isinstance(r.get("body"), dict)
            and "group policy final" in str(r.get("body"))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq group policy final")
        wait_until(lambda: any(
            s.get("content", "").startswith("analyze image") and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go qq group media session")
        wait_until(lambda: any(
            s.get("content", "").startswith("analyze image") and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust qq group media session")
        for side, server in (("go", go), ("rust", rust)):
            found = None
            deadline = time.time() + 10
            while time.time() < deadline:
                root = os.path.join(server.home, "data", "channels", "qq")
                for dirpath, _, filenames in os.walk(root):
                    for filename in filenames:
                        if filename.endswith("_pic.png"):
                            found = os.path.join(dirpath, filename)
                            break
                    if found:
                        break
                if found:
                    break
                time.sleep(0.1)
            if not found:
                raise RuntimeError(f"{side} qq media file missing under {server.home}")
            with open(found, "rb") as handle:
                if handle.read() != b"PNGDATA-qq-media":
                    raise RuntimeError(f"{side} qq media content mismatch")
        # Turn 5b: C2C file/audio/video attachments saved alongside images.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "qq media variants final"}])
        media_payload = {
            "id": "m-media", "content": "inspect attachments",
            "author": {"user_openid": "u-media"},
            "attachments": [
                {"url": f"{media.url}/doc.pdf", "content_type": "application/pdf", "filename": "doc.pdf"},
                {"url": f"{media.url}/voice.silk", "content_type": "audio/silk", "filename": "voice.silk"},
                {"url": f"{media.url}/clip.mp4", "content_type": "video/mp4", "filename": "clip.mp4"},
            ],
        }
        go_ws.send_dispatch("C2C_MESSAGE_CREATE", media_payload)
        rust_ws.send_dispatch("C2C_MESSAGE_CREATE", media_payload)
        wait_until(lambda: any(
            "qq media variants final" in str(r.get("body"))
            for r in go_backend.snapshot_requests()
        ), 15, "go qq media variants final")
        wait_until(lambda: any(
            "qq media variants final" in str(r.get("body"))
            for r in rust_backend.snapshot_requests()
        ), 15, "rust qq media variants final")
        for side, server in (("go", go), ("rust", rust)):
            expected_files = {
                "_doc.pdf": b"PDFDATA-qq-doc",
                "_voice.silk": b"AUDIODATA-qq-voice",
                "_clip.mp4": b"VIDEODATA-qq-video",
            }
            for suffix, expected in expected_files.items():
                found = None
                deadline = time.time() + 10
                while time.time() < deadline:
                    root = os.path.join(server.home, "data", "channels", "qq")
                    for dirpath, _, filenames in os.walk(root):
                        for filename in filenames:
                            if filename.endswith(suffix):
                                found = os.path.join(dirpath, filename)
                                break
                        if found:
                            break
                    if found:
                        break
                    time.sleep(0.1)
                if not found:
                    raise RuntimeError(f"{side} qq {suffix} missing")
                with open(found, "rb") as handle:
                    if handle.read() != expected:
                        raise RuntimeError(f"{side} qq {suffix} content mismatch")
        # Turn 6: stale keyboard callbacks still ack and deliver status replies.
        def wait_interaction_done(side, backend, interaction_id, user, needle):
            wait_until(lambda: any(
                r.get("method") == "PUT" and r.get("path") == f"/interactions/{interaction_id}"
                for r in backend.snapshot_requests()
            ), 10, f"{side} interaction ack {interaction_id}")
            wait_until(lambda: any(
                r.get("path") == f"/v2/users/{user}/messages"
                and needle in str(r.get("body"))
                for r in backend.snapshot_requests()
            ), 10, f"{side} interaction reply {interaction_id}")

        for label, token, user, needle in [
            ("perm", "dw|p|missing-approval|once", "u5", "已处理授权。"),
            ("ask", "dw|a|missing-ask|A", "u6", "已收到。"),
            ("project", "dw|j|missing-project|", "u7", "项目不存在：missing-project"),
        ]:
            interaction_id = f"int-{label}-1"
            go_ws.send_interaction(interaction_id, token, user_openid=user)
            rust_ws.send_interaction(interaction_id, token, user_openid=user)
            wait_interaction_done("go", go_backend, interaction_id, user, needle)
            wait_interaction_done("rust", rust_backend, interaction_id, user, needle)
        time.sleep(0.3)

        go_sessions = session_list("go")
        rust_sessions = session_list("rust")
        e2e.compare("qq.sessions", go_sessions, rust_sessions)
        for idx, (g_sess, r_sess) in enumerate(zip(go_sessions, rust_sessions)):
            for suffix in ("turns", "events"):
                path = "/turns" if suffix == "turns" else "/events/poll?since=0"
                gs, gb, _ = e2e.request("go", "GET", f"/sessions/{g_sess['id']}{path}")
                rs, rb, _ = e2e.request("rust", "GET", f"/sessions/{r_sess['id']}{path}")
                e2e.compare(f"qq.{suffix}.{idx}", gb, rb)
        e2e.compare(
            "qq.requests",
            summarize_requests(go_backend.snapshot_requests()),
            summarize_requests(rust_backend.snapshot_requests()),
        )
        e2e.compare("qq.identify", [f for f in go_ws.snapshot() if f.get("op") == 2],
                    [f for f in rust_ws.snapshot() if f.get("op") == 2])
        e2e.compare_call("qq.status.after", "GET", "/channels/qq/status", "/channels/qq/status")

        # Compare channel binding rows.
        def bindings(side, server):
            path = os.path.join(server.home, "work.db" if side == "go" else "product.db")
            if side == "rust":
                candidate = os.path.join(server.home, "data", "product.db")
                if os.path.isfile(candidate):
                    path = candidate
            conn = sqlite3.connect(path, timeout=10)
            conn.row_factory = sqlite3.Row
            table = "channel_bindings" if side == "go" else "product_channel_bindings"
            try:
                rows = [dict(row) for row in conn.execute(
                    f"SELECT channel_type,account_id,peer_id,meta_json FROM {table}"
                )]
            finally:
                conn.close()
            out = []
            for row in rows:
                try:
                    row["meta_json"] = json.loads(row["meta_json"] or "{}")
                except Exception:
                    pass
                out.append(row)
            return sorted(out, key=lambda item: (item["channel_type"], item["account_id"], item["peer_id"]))

        e2e.compare("qq.bindings", bindings("go", go), bindings("rust", rust))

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
        go_ws.stop_server()
        rust_ws.stop_server()
        go_backend.stop()
        rust_backend.stop()
        media.stop()
        proxy.stop()
        mock_llm.stop()
        if not os.environ.get("KEEP_DIFF_TMP"):
            shutil.rmtree(tmp, ignore_errors=True)
            shutil.rmtree(catalog_dir, ignore_errors=True)
            shutil.rmtree(proxy.tempdir, ignore_errors=True)
        else:
            print("KEPT", tmp, catalog_dir, proxy.tempdir)


if __name__ == "__main__":
    raise SystemExit(main())