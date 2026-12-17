#!/usr/bin/env python3
"""Isolated Go/Rust Feishu channel runtime differential.

Uses channel_https_proxy.py for the frozen Go binary's hardcoded Feishu hosts
and drives both runtimes with a mock OpenAPI + binary-frame WebSocket server.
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


def enc_varint(value):
    out = bytearray()
    while value >= 0x80:
        out.append((value & 0x7F) | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def enc_tag(field, wire):
    return enc_varint((field << 3) | wire)


def enc_len(field, data):
    if isinstance(data, str):
        data = data.encode()
    return enc_tag(field, 2) + enc_varint(len(data)) + data


def encode_feishu_frame(method, headers, payload, service=7, seq_id=1, log_id=2):
    out = bytearray()
    out += enc_tag(1, 0) + enc_varint(seq_id)
    out += enc_tag(2, 0) + enc_varint(log_id)
    out += enc_tag(3, 0) + enc_varint(service)
    out += enc_tag(4, 0) + enc_varint(method)
    for key, value in headers.items():
        header = enc_len(1, key) + enc_len(2, value)
        out += enc_len(5, header)
    out += enc_len(6, "")
    out += enc_len(7, "")
    out += enc_len(8, payload)
    out += enc_len(9, "")
    return bytes(out)


def read_varint(data, pos):
    value = 0
    shift = 0
    while pos < len(data):
        byte = data[pos]
        pos += 1
        value |= (byte & 0x7F) << shift
        if byte & 0x80 == 0:
            return value, pos
        shift += 7
    raise ValueError("varint")


def read_len(data, pos):
    length, pos = read_varint(data, pos)
    return data[pos:pos + length], pos + length


def decode_feishu_frame(data):
    frame = {"seq": 0, "log_id": 0, "service": 0, "method": 0, "headers": {}, "payload": None}
    pos = 0
    while pos < len(data):
        tag, pos = read_varint(data, pos)
        field, wire = tag >> 3, tag & 7
        if wire == 0:
            value, pos = read_varint(data, pos)
            if field == 1:
                frame["seq"] = value
            elif field == 2:
                frame["log_id"] = value
            elif field == 3:
                frame["service"] = value
            elif field == 4:
                frame["method"] = value
        elif wire == 2:
            value, pos = read_len(data, pos)
            if field == 5:
                hkey = hval = ""
                hp = 0
                while hp < len(value):
                    htag, hp = read_varint(value, hp)
                    hfield, hwire = htag >> 3, htag & 7
                    if hwire == 2:
                        hval_bytes, hp = read_len(value, hp)
                        if hfield == 1:
                            hkey = hval_bytes.decode("utf-8", "replace")
                        elif hfield == 2:
                            hval = hval_bytes.decode("utf-8", "replace")
                    else:
                        _, hp = read_varint(value, hp)
                frame["headers"][hkey] = hval
            elif field == 8:
                frame["payload"] = value
        else:
            if wire == 1:
                pos += 8
            elif wire == 5:
                pos += 4
            else:
                raise ValueError("wire")
    return frame


class MockFeishuWs:
    def __init__(self):
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(5)
        self.port = self.sock.getsockname()[1]
        self.url = f"ws://127.0.0.1:{self.port}/?device_id=d1&service_id=7"
        self.conn = None
        self.connected = threading.Event()
        self.client_frames = []
        self.lock = threading.Lock()
        self.stop = False
        self.msg_counter = 0
        self.thread = threading.Thread(target=self.accept_loop, daemon=True)
        self.thread.start()

    def accept_loop(self):
        while not self.stop:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                break
            threading.Thread(target=self.handle, args=(conn,), daemon=True).start()

    @staticmethod
    def read_exact(conn, count):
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
            conn.sendall((
                "HTTP/1.1 101 Switching Protocols" + CRLF
                + "Upgrade: websocket" + CRLF
                + "Connection: Upgrade" + CRLF
                + f"Sec-WebSocket-Accept: {accept}" + CRLF + CRLF
            ).encode())
            self.conn = conn
            self.connected.set()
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
                if opcode not in (1, 2):
                    continue
                try:
                    decoded = decode_feishu_frame(payload)
                except Exception:
                    continue
                with self.lock:
                    self.client_frames.append(decoded)
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def send_event(self, event_type, payload_obj):
        if not self.connected.wait(10):
            raise RuntimeError("feishu ws not connected")
        self.msg_counter += 1
        mid = f"evtmsg-{self.msg_counter}"
        event = {
            "schema": "2.0",
            "header": {
                "event_id": f"ev-{self.msg_counter}",
                "event_type": event_type,
                "create_time": "1760000000000",
                "token": "verify-token",
                "app_id": "app-1",
                "tenant_key": "tenant-1",
            },
            "event": payload_obj,
        }
        frame = encode_feishu_frame(
            1,
            {
                "type": "event",
                "message_id": mid,
                "sum": "1",
                "seq": "0",
                "trace_id": f"tr-{self.msg_counter}",
            },
            json.dumps(event).encode(),
            service=7,
            seq_id=self.msg_counter,
            log_id=self.msg_counter,
        )
        self.send_frame(self.conn, 2, frame)

    def send_message(self, text, message_id, open_id="ou_1", chat_id="oc_1"):
        self.send_event("im.message.receive_v1", {
            "sender": {"sender_id": {"open_id": open_id}},
            "message": {
                "message_id": message_id,
                "chat_id": chat_id,
                "chat_type": "p2p",
                "message_type": "text",
                "content": json.dumps({"text": text}),
            },
        })

    def send_media(self, message_type, content, message_id, open_id="ou_4", chat_id="oc_4"):
        self.send_event("im.message.receive_v1", {
            "sender": {"sender_id": {"open_id": open_id}},
            "message": {
                "message_id": message_id,
                "chat_id": chat_id,
                "chat_type": "p2p",
                "message_type": message_type,
                "content": json.dumps(content),
            },
        })

    def send_card_action(self, token, open_id="ou_1", chat_id="oc_1", message_id="om-2", form_value=None):
        action = {"value": {"dw": token}, "tag": "button", "name": ""}
        if form_value is not None:
            action["form_value"] = form_value
            action["name"] = "submit"
        self.send_event("card.action.trigger", {
            "operator": {"open_id": open_id},
            "token": "card-token",
            "action": action,
            "context": {"open_chat_id": chat_id, "open_message_id": message_id},
        })

    def frames(self):
        with self.lock:
            return list(self.client_frames)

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


class MockFeishuBackend:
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
                status, headers, payload = outer.handle_http(
                    self.command, self.path, dict(self.headers), body
                )
                self.send_response(status)
                for k, v in headers.items():
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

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
        parsed = None
        if body:
            try:
                parsed = json.loads(body.decode("utf-8"))
            except Exception:
                parsed = body.decode("utf-8", "replace")
        lower = {str(k).lower(): v for k, v in headers.items()}
        with self.lock:
            self.requests.append({
                "method": method,
                "path": path,
                "body": parsed,
                "authorization": lower.get("authorization", ""),
            })
        clean = path.split("?", 1)[0]
        if clean == "/callback/ws/endpoint":
            payload = {"code": 0, "msg": "ok", "data": {"URL": self.ws.url}}
        elif clean == "/open-apis/auth/v3/tenant_access_token/internal":
            payload = {"code": 0, "msg": "ok", "tenant_access_token": "tok-1", "expire": 7200}
        elif clean == "/open-apis/im/v1/messages" and method == "POST":
            payload = {"code": 0, "msg": "ok", "data": {"message_id": self.next_id("om")}}
        elif clean.startswith("/open-apis/im/v1/messages/") and "/resources/" in clean and method == "GET":
            if "file_key_1" in clean:
                return 200, {"Content-Type": "application/octet-stream"}, b"PDFDATA-feishu-file"
            if "audio_key_1" in clean:
                return 200, {"Content-Type": "audio/ogg"}, b"AUDIODATA-feishu-audio"
            if "media_key_1" in clean:
                return 200, {"Content-Type": "video/mp4"}, b"VIDEODATA-feishu-media"
            return 200, {"Content-Type": "image/png"}, b"PNGDATA-feishu-media"
        elif clean.startswith("/open-apis/im/v1/messages/") and method == "PATCH":
            payload = {"code": 0, "msg": "ok"}
        else:
            payload = {"code": 0, "msg": "ok"}
        return 200, {"Content-Type": "application/json"}, json.dumps(payload).encode()

    def snapshot(self):
        with self.lock:
            return list(self.requests)

    def stop(self):
        try:
            self.server.shutdown()
        except Exception:
            pass


def normalize_text(value):
    if isinstance(value, dict):
        return {k: normalize_text(v) for k, v in value.items()}
    if isinstance(value, list):
        return [normalize_text(v) for v in value]
    if isinstance(value, str):
        return value.replace("E2E-go", "E2E").replace("E2E-rust", "E2E")
    return value


def summarize_requests(requests):
    out = []
    for item in requests:
        body = item["body"]
        if isinstance(body, dict) and isinstance(body.get("content"), str):
            try:
                body = dict(body)
                body["content"] = json.loads(body["content"])
            except Exception:
                pass
        out.append(normalize_text({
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


def card_from_message_request(request):
    body = request.get("body")
    if not isinstance(body, dict):
        return None
    content = body.get("content")
    if not isinstance(content, str):
        return None
    try:
        return json.loads(content)
    except Exception:
        return None


def find_permission_token(requests):
    for item in reversed(requests):
        card = card_from_message_request(item)
        if not isinstance(card, dict):
            continue
        text = json.dumps(card, ensure_ascii=False)
        marker = "dw|p|"
        start = text.find(marker)
        if start < 0:
            continue
        # Search the structured actions instead of string splitting on card text.
        stack = [card]
        while stack:
            node = stack.pop()
            if isinstance(node, dict):
                behaviors = node.get("behaviors")
                if isinstance(behaviors, list):
                    for behavior in behaviors:
                        value = behavior.get("value") if isinstance(behavior, dict) else None
                        if isinstance(value, dict) and str(value.get("dw", "")).startswith(marker) and str(value.get("dw", "")).endswith("|once"):
                            return value["dw"]
                for value in node.values():
                    stack.append(value)
            elif isinstance(node, list):
                stack.extend(node)
    raise RuntimeError("feishu permission callback token not found")


def find_callback_token(requests, prefix, suffix=None):
    for item in reversed(requests):
        card = card_from_message_request(item)
        if not isinstance(card, dict):
            continue
        stack = [card]
        while stack:
            node = stack.pop()
            if isinstance(node, dict):
                behaviors = node.get("behaviors")
                if isinstance(behaviors, list):
                    for behavior in behaviors:
                        value = behavior.get("value") if isinstance(behavior, dict) else None
                        if isinstance(value, dict):
                            dw = str(value.get("dw", ""))
                            if dw.startswith(prefix) and (suffix is None or dw.endswith(suffix)):
                                return dw
                for value in node.values():
                    stack.append(value)
            elif isinstance(node, list):
                stack.extend(node)
    raise RuntimeError(f"feishu callback token not found: {prefix}{suffix or ''}")


def find_callback_by_label(requests, label, prefix):
    for item in reversed(requests):
        card = card_from_message_request(item)
        if not isinstance(card, dict):
            continue
        stack = [card]
        while stack:
            node = stack.pop()
            if isinstance(node, dict):
                text = node.get("text")
                behaviors = node.get("behaviors")
                if isinstance(text, dict) and text.get("content") == label and isinstance(behaviors, list):
                    for behavior in behaviors:
                        value = behavior.get("value") if isinstance(behavior, dict) else None
                        if isinstance(value, dict):
                            dw = str(value.get("dw", ""))
                            if dw.startswith(prefix):
                                return dw
                for value in node.values():
                    stack.append(value)
            elif isinstance(node, list):
                stack.extend(node)
    raise RuntimeError(f"feishu callback token not found for label {label}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="feishu-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="feishu-diff-catalog-")
    mock_llm = td.MockLlm()
    go_ws = MockFeishuWs()
    rust_ws = MockFeishuWs()
    go_backend = MockFeishuBackend("go", go_ws)
    rust_backend = MockFeishuBackend("rust", rust_ws)

    def proxy_handler(host, method, path, headers, body):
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
        go = rd.Server("go", args.go_bin, proxy.go_env(), [mock_llm.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "WORK_FEISHU_API_ORIGIN": rust_backend.url,
        }, [mock_llm.url], os.path.join(tmp, "rust.log"))
        go.base_paths.append(mock_llm.url)
        rust.base_paths.append(mock_llm.url)
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)

        configs = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, body = e2e.request(side, "PUT", "/channels/feishu", {
                "enabled": True,
                "defaultAgentId": "team",
                "defaultModelId": "openai/gpt-4o",
                "autoApprove": False,
                "appId": "app-1",
                "appSecret": "secret-1",
                "projectId": project,
            })
            if status != 200:
                raise RuntimeError(f"{side} feishu configure failed: {status} {body}")
            configs[side] = body
        wait_until(lambda: go_ws.connected.is_set() and rust_ws.connected.is_set(), 10, "feishu ws connect")
        e2e.compare("feishu.configure", configs["go"], configs["rust"])
        e2e.compare_call("feishu.status", "GET", "/channels/feishu/status", "/channels/feishu/status")

        def session_list(side):
            return e2e.request(side, "GET", "/sessions")[2]

        # Turn 1: plain text reply with rich progress card patch.
        mock_llm.queue("go", [{"content": "hello from feishu"}])
        mock_llm.queue("rust", [{"content": "hello from feishu"}])
        go_ws.send_message("hello feishu", "om-in-1")
        rust_ws.send_message("hello feishu", "om-in-1")

        def final_card(backend, needle):
            for req in backend.snapshot():
                card = card_from_message_request(req)
                if not isinstance(card, dict):
                    continue
                title = card.get("header", {}).get("title", {}).get("content")
                if title == "已完成" and needle in json.dumps(card, ensure_ascii=False):
                    return True
            return False

        wait_until(lambda: final_card(go_backend, "hello from feishu"), 15, "go feishu final card")
        wait_until(lambda: final_card(rust_backend, "hello from feishu"), 15, "rust feishu final card")
        wait_until(lambda: any(
            s.get("content") == "hello feishu" and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go feishu session")
        wait_until(lambda: any(
            s.get("content") == "hello feishu" and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust feishu session")

        # Turn 2: exec_shell permission card -> card action callback -> final patch.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "fs-exec-1", "name": "exec_shell", "arguments": {
                    "command": "echo fs-approved",
                }}]},
                {"content": "feishu command finished"},
            ])
        go_ws.send_message("run command", "om-in-2")
        rust_ws.send_message("run command", "om-in-2")
        wait_until(lambda: "等待授权" in json.dumps(go_backend.snapshot(), ensure_ascii=False), 15, "go feishu permission card")
        wait_until(lambda: "等待授权" in json.dumps(rust_backend.snapshot(), ensure_ascii=False), 15, "rust feishu permission card")
        go_token = find_permission_token(go_backend.snapshot())
        rust_token = find_permission_token(rust_backend.snapshot())
        go_ws.send_card_action(go_token)
        rust_ws.send_card_action(rust_token)
        wait_until(lambda: final_card(go_backend, "feishu command finished"), 15, "go feishu approval final")
        wait_until(lambda: final_card(rust_backend, "feishu command finished"), 15, "rust feishu approval final")
        wait_until(lambda: any(
            s.get("content") == "hello feishu" and len(e2e.request("go", "GET", f"/sessions/{s['id']}/turns")[2]) >= 2
            for s in session_list("go")
        ), 15, "go feishu second turn")
        wait_until(lambda: any(
            s.get("content") == "hello feishu" and len(e2e.request("rust", "GET", f"/sessions/{s['id']}/turns")[2]) >= 2
            for s in session_list("rust")
        ), 15, "rust feishu second turn")
        time.sleep(0.4)

        # Turn 3: /project picker card -> project card callback -> new session in project 2.
        projects = {}
        for side in ("go", "rust"):
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": "FeishuTwo", "directory": "",
            })
            if status != 201:
                raise RuntimeError(f"{side} feishu second project failed: {status} {project}")
            projects[side] = project["id"]
        go_ws.send_message("/project", "om-in-p1", open_id="ou_2", chat_id="oc_2")
        rust_ws.send_message("/project", "om-in-p1", open_id="ou_2", chat_id="oc_2")
        wait_until(lambda: "选择项目" in json.dumps(go_backend.snapshot(), ensure_ascii=False), 15, "go feishu project menu")
        wait_until(lambda: "选择项目" in json.dumps(rust_backend.snapshot(), ensure_ascii=False), 15, "rust feishu project menu")
        go_proj_token = find_callback_by_label(go_backend.snapshot(), "FeishuTwo", "dw|j|")
        rust_proj_token = find_callback_by_label(rust_backend.snapshot(), "FeishuTwo", "dw|j|")
        go_ws.send_card_action(go_proj_token, open_id="ou_2", chat_id="oc_2", message_id="om-proj")
        rust_ws.send_card_action(rust_proj_token, open_id="ou_2", chat_id="oc_2", message_id="om-proj")
        wait_until(lambda: "已切换到项目" in json.dumps(go_backend.snapshot(), ensure_ascii=False), 15, "go feishu project switch")
        wait_until(lambda: "已切换到项目" in json.dumps(rust_backend.snapshot(), ensure_ascii=False), 15, "rust feishu project switch")
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [{"content": "feishu project two reply"}])
        go_ws.send_message("hello project two", "om-in-p2", open_id="ou_2", chat_id="oc_2")
        rust_ws.send_message("hello project two", "om-in-p2", open_id="ou_2", chat_id="oc_2")
        wait_until(lambda: final_card(go_backend, "feishu project two reply"), 15, "go feishu project two final")
        wait_until(lambda: final_card(rust_backend, "feishu project two reply"), 15, "rust feishu project two final")
        wait_until(lambda: any(
            s.get("projectId") == projects["go"] and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go feishu project two session")
        wait_until(lambda: any(
            s.get("projectId") == projects["rust"] and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust feishu project two session")

        # Turn 4: ask_user card -> callback option B -> final card.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "fs-ask-1", "name": "ask_user", "arguments": {
                    "question": "Pick one", "options": ["A", "B"],
                }}]},
                {"content": "picked B via feishu"},
            ])
        go_ws.send_message("ask feishu", "om-in-a1", open_id="ou_3", chat_id="oc_3")
        rust_ws.send_message("ask feishu", "om-in-a1", open_id="ou_3", chat_id="oc_3")
        wait_until(lambda: "Pick one" in json.dumps(go_backend.snapshot(), ensure_ascii=False), 15, "go feishu ask card")
        wait_until(lambda: "Pick one" in json.dumps(rust_backend.snapshot(), ensure_ascii=False), 15, "rust feishu ask card")
        go_ask_token = find_callback_token(go_backend.snapshot(), "dw|a|", "|B")
        rust_ask_token = find_callback_token(rust_backend.snapshot(), "dw|a|", "|B")
        go_ws.send_card_action(go_ask_token, open_id="ou_3", chat_id="oc_3", message_id="om-ask")
        rust_ws.send_card_action(rust_ask_token, open_id="ou_3", chat_id="oc_3", message_id="om-ask")
        wait_until(lambda: final_card(go_backend, "picked B via feishu"), 15, "go feishu ask final")
        wait_until(lambda: final_card(rust_backend, "picked B via feishu"), 15, "rust feishu ask final")
        wait_until(lambda: any(
            s.get("content") == "ask feishu" and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go feishu ask session")
        wait_until(lambda: any(
            s.get("content") == "ask feishu" and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust feishu ask session")
        time.sleep(0.4)

        # Turn 5: inbound image media is downloaded to channel media and passed as vision attachment.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "feishu image reply"}])
        go_ws.send_media("image", {"image_key": "img_key_1"}, "om-in-img")
        rust_ws.send_media("image", {"image_key": "img_key_1"}, "om-in-img")
        wait_until(lambda: final_card(go_backend, "feishu image reply"), 15, "go feishu image final")
        wait_until(lambda: final_card(rust_backend, "feishu image reply"), 15, "rust feishu image final")
        for side, server in (("go", go), ("rust", rust)):
            found = None
            deadline = time.time() + 10
            while time.time() < deadline:
                root = os.path.join(server.home, "data", "channels", "feishu")
                for dirpath, _, filenames in os.walk(root):
                    for filename in filenames:
                        if filename.endswith("_img_key_1.png"):
                            path = os.path.join(dirpath, filename)
                            found = path
                            break
                    if found:
                        break
                if found:
                    break
                time.sleep(0.1)
            if not found:
                raise RuntimeError(f"{side} feishu media file missing under {server.home}")
            with open(found, "rb") as handle:
                if handle.read() != b"PNGDATA-feishu-media":
                    raise RuntimeError(f"{side} feishu media content mismatch")
        # Turn 5b: inbound file/audio/media messages are saved and formatted for the agent.
        media_cases = [
            ("file", {"file_key": "file_key_1", "file_name": "report.pdf"}, "om-in-file",
             "ou_file", "oc_file", "feishu file reply", "om-in-file_report.pdf", b"PDFDATA-feishu-file"),
            ("audio", {"file_key": "audio_key_1"}, "om-in-audio",
             "ou_audio", "oc_audio", "feishu audio reply", "om-in-audio_audio_key_1", b"AUDIODATA-feishu-audio"),
            ("media", {"file_key": "media_key_1", "file_name": "clip.mp4"}, "om-in-media",
             "ou_media", "oc_media", "feishu media reply", "om-in-media_clip.mp4", b"VIDEODATA-feishu-media"),
        ]
        for msg_type, content, message_id, open_id, chat_id, reply, filename, expected in media_cases:
            for side in ("go", "rust"):
                mock_llm.queue(side, [{"content": reply}])
            go_ws.send_media(msg_type, content, message_id, open_id=open_id, chat_id=chat_id)
            rust_ws.send_media(msg_type, content, message_id, open_id=open_id, chat_id=chat_id)
            wait_until(lambda reply=reply: final_card(go_backend, reply), 15, f"go feishu {msg_type} final")
            wait_until(lambda reply=reply: final_card(rust_backend, reply), 15, f"rust feishu {msg_type} final")
            for side, server in (("go", go), ("rust", rust)):
                found = None
                deadline = time.time() + 10
                while time.time() < deadline:
                    root = os.path.join(server.home, "data", "channels", "feishu")
                    for dirpath, _, filenames in os.walk(root):
                        if filename in filenames:
                            found = os.path.join(dirpath, filename)
                            break
                    if found:
                        break
                    time.sleep(0.1)
                if not found:
                    raise RuntimeError(f"{side} feishu {msg_type} file missing")
                with open(found, "rb") as handle:
                    if handle.read() != expected:
                        raise RuntimeError(f"{side} feishu {msg_type} content mismatch")
        # Ignored inbound event types still get acked but create no session.
        go_ws.send_media("sticker", {"file_key": "sticker_key"}, "om-in-sticker", open_id="ou_sticker", chat_id="oc_sticker")
        rust_ws.send_media("sticker", {"file_key": "sticker_key"}, "om-in-sticker", open_id="ou_sticker", chat_id="oc_sticker")
        go_ws.send_media("file", {"file_key": ""}, "om-in-empty-file", open_id="ou_empty", chat_id="oc_empty")
        rust_ws.send_media("file", {"file_key": ""}, "om-in-empty-file", open_id="ou_empty", chat_id="oc_empty")
        time.sleep(0.3)
        # Turn 6: ask_user formFields card -> form_value submit callback -> final card.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "fs-form-1", "name": "ask_user", "arguments": {
                    "question": "Fill form",
                    "form_fields": [
                        {"name": "name", "label": "Name", "type": "text", "required": True, "placeholder": "Your name"},
                        {"name": "choice", "label": "Choice", "type": "select", "required": True, "options": ["X", "Y"]},
                        {"name": "agree", "label": "Agree", "type": "boolean"},
                    ],
                }}]},
                {"content": "feishu form final"},
            ])
        go_ws.send_message("fill form", "om-in-f1", open_id="ou_5", chat_id="oc_5")
        rust_ws.send_message("fill form", "om-in-f1", open_id="ou_5", chat_id="oc_5")
        wait_until(lambda: "Fill form" in json.dumps(go_backend.snapshot(), ensure_ascii=False), 15, "go feishu form card")
        wait_until(lambda: "Fill form" in json.dumps(rust_backend.snapshot(), ensure_ascii=False), 15, "rust feishu form card")
        go_form_token = find_callback_token(go_backend.snapshot(), "dw|a|", "|form")
        rust_form_token = find_callback_token(rust_backend.snapshot(), "dw|a|", "|form")
        form_value = {"name": "Alice", "choice": "Y", "agree": "true"}
        go_ws.send_card_action(go_form_token, open_id="ou_5", chat_id="oc_5", message_id="om-form", form_value=form_value)
        rust_ws.send_card_action(rust_form_token, open_id="ou_5", chat_id="oc_5", message_id="om-form", form_value=form_value)
        wait_until(lambda: final_card(go_backend, "feishu form final"), 15, "go feishu form final")
        wait_until(lambda: final_card(rust_backend, "feishu form final"), 15, "rust feishu form final")
        wait_until(lambda: any(
            s.get("content") == "fill form" and s.get("status") != "active"
            for s in session_list("go")
        ), 15, "go feishu form session")
        wait_until(lambda: any(
            s.get("content") == "fill form" and s.get("status") != "active"
            for s in session_list("rust")
        ), 15, "rust feishu form session")
        # Verify the formatted answer reached the follow-up LLM request identically.
        form_calls = {}
        form_answers = {}
        for side in ("go", "rust"):
            calls = [call[2] for call in mock_llm.calls if call[0] == side]
            matching = [call for call in calls if "Name: Alice" in json.dumps(call, ensure_ascii=False)]
            if not matching:
                raise RuntimeError(f"{side} feishu form answer not found in LLM calls")
            form_calls[side] = matching[-1]
            answer = ""
            for message in matching[-1].get("messages", []):
                text = message.get("content")
                if isinstance(text, list):
                    text = "".join(part.get("text", "") for part in text if isinstance(part, dict))
                if isinstance(text, str) and "Name: Alice" in text:
                    answer = text
            form_answers[side] = answer
            if "Choice: Y" not in answer or "Agree: 是" not in answer:
                raise RuntimeError(f"{side} feishu form answer malformed: {answer!r}")
        e2e.compare("feishu.form.answer", form_answers["go"], form_answers["rust"])
        for side in ("go", "rust"):
            body = form_calls[side]
            if body.get("max_tokens") != 16384:
                raise RuntimeError(f"{side} max_tokens missing/wrong: {body.get('max_tokens')}")
            if body.get("tool_choice") != "auto":
                raise RuntimeError(f"{side} tool_choice missing/wrong: {body.get('tool_choice')}")
        time.sleep(0.4)

        go_sessions = session_list("go")
        rust_sessions = session_list("rust")
        e2e.compare("feishu.sessions", go_sessions, rust_sessions)
        for idx, (g_sess, r_sess) in enumerate(zip(go_sessions, rust_sessions)):
            for suffix in ("turns", "events"):
                path = "/turns" if suffix == "turns" else "/events/poll?since=0"
                _, _, gb = e2e.request("go", "GET", f"/sessions/{g_sess['id']}{path}")
                _, _, rb = e2e.request("rust", "GET", f"/sessions/{r_sess['id']}{path}")
                e2e.compare(f"feishu.{suffix}.{idx}", gb, rb)

        # Card request bodies contain generated callback ids; normalize them.
        def normalized_requests(backend):
            items = summarize_requests(backend.snapshot())
            # Replace generated approval/ask/project IDs inside card callback tokens.
            import re
            def scrub(obj):
                if isinstance(obj, dict):
                    return {k: scrub(v) for k, v in obj.items()}
                if isinstance(obj, list):
                    return [scrub(v) for v in obj]
                if isinstance(obj, str):
                    return re.sub(r"(dw\|[apj]\|)([^|\"]+)(\|)", r"\1<id>\3", obj)
                return obj
            return scrub(items)

        e2e.compare("feishu.requests", normalized_requests(go_backend), normalized_requests(rust_backend))

        def ack_frames(ws):
            out = []
            for frame in ws.frames():
                payload = frame.get("payload")
                parsed = None
                if payload is not None:
                    try:
                        parsed = json.loads(payload.decode("utf-8"))
                    except Exception:
                        parsed = payload.decode("utf-8", "replace")
                out.append({
                    "method": frame.get("method"),
                    "headers": {k: v for k, v in frame.get("headers", {}).items() if k not in ("biz_rt", "timestamp")},
                    "payload": parsed,
                })
            return out

        def sort_acks(items):
            return sorted(items, key=lambda item: (item.get("method", 0), item.get("headers", {}).get("message_id", ""), json.dumps(item, ensure_ascii=False, sort_keys=True)))

        e2e.compare("feishu.acks", sort_acks(ack_frames(go_ws)), sort_acks(ack_frames(rust_ws)))
        e2e.compare_call("feishu.status.after", "GET", "/channels/feishu/status", "/channels/feishu/status")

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

        e2e.compare("feishu.bindings", bindings("go", go), bindings("rust", rust))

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