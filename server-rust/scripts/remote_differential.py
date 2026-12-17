#!/usr/bin/env python3
"""Go/Rust remote connector live tunnel differential.

Starts isolated Go and Rust servers, configures each to connect to a mock
danmo-hub WebSocket endpoint, then drives tunnel/v1 streams through the hub
and compares registration, HTTP forwarding frames, stream errors and pairing.
"""
import argparse
import base64
import hashlib
import http.server
import json
import os
import socket
import struct
import sys
import tempfile
import threading
import time
import urllib.parse

import rest_differential as rd

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CRLF = chr(13) + chr(10)

TYPE_REGISTER = 1
TYPE_REGISTER_OK = 2
TYPE_HEARTBEAT = 3
TYPE_HTTP_OPEN = 10
TYPE_HTTP_BODY = 11
TYPE_HTTP_RESP_OPEN = 12
TYPE_STREAM_CLOSE = 13
TYPE_ERROR = 15


def tunnel_encode(typ, sid, payload=b""):
    return struct.pack("!IBI", len(payload), typ, sid) + payload


def tunnel_decode(data):
    if len(data) < 9:
        raise ValueError("short tunnel frame")
    length, typ, sid = struct.unpack("!IBI", data[:9])
    if len(data) < 9 + length:
        raise ValueError("truncated tunnel frame")
    return typ, sid, data[9:9 + length]


def body_encode(data=b"", fin=False):
    return bytes([1 if fin else 0]) + data


def body_decode(payload):
    if len(payload) < 1:
        raise ValueError("empty HTTPBody")
    return payload[1:], bool(payload[0] & 1)


class HubConnection:
    def __init__(self, conn):
        self.conn = conn
        self.lock = threading.Lock()
        self.cond = threading.Condition()
        self.frames = []
        self.buffer = b""
        self.closed = False
        self.thread = threading.Thread(target=self.read_loop, daemon=True)
        self.thread.start()

    def read_exact(self, count):
        data = b""
        while len(data) < count:
            chunk = self.conn.recv(count - len(data))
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
                    break
                if opcode == 9:
                    self.send_ws(10, payload)
                    continue
                if opcode not in (1, 2):
                    continue
                self.buffer += payload
                while len(self.buffer) >= 9:
                    length, typ, sid = struct.unpack("!IBI", self.buffer[:9])
                    if len(self.buffer) < 9 + length:
                        break
                    frame_bytes = self.buffer[:9 + length]
                    self.buffer = self.buffer[9 + length:]
                    typ, sid, frame_payload = tunnel_decode(frame_bytes)
                    with self.cond:
                        self.frames.append((typ, sid, frame_payload))
                        self.cond.notify_all()
        except Exception:
            pass
        finally:
            with self.lock:
                self.closed = True
            with self.cond:
                self.cond.notify_all()
            try:
                self.conn.close()
            except Exception:
                pass

    def send_ws(self, opcode, payload):
        with self.lock:
            header = bytearray([0x80 | opcode])
            length = len(payload)
            if length < 126:
                header.append(length)
            elif length < 65536:
                header.append(126)
                header.extend(struct.pack("!H", length))
            else:
                header.append(127)
                header.extend(struct.pack("!Q", length))
            self.conn.sendall(bytes(header) + payload)

    def send_tunnel(self, typ, sid, payload=b""):
        self.send_ws(2, tunnel_encode(typ, sid, payload))

    def frames_since(self, index, sid=None):
        with self.cond:
            frames = list(self.frames[index:])
        if sid is None:
            return frames
        return [f for f in frames if f[1] == sid]

    def wait_register(self, timeout=12):
        deadline = time.time() + timeout
        with self.cond:
            while time.time() < deadline:
                for idx, frame in enumerate(self.frames):
                    if frame[0] == TYPE_REGISTER:
                        return idx, frame
                self.cond.wait(max(0.05, deadline - time.time()))
        raise RuntimeError("hub did not receive Register frame")

    def wait_close(self, sid, start, timeout=12):
        deadline = time.time() + timeout
        seen_close = False
        while time.time() < deadline:
            frames = self.frames_since(start, sid)
            if any(f[0] == TYPE_STREAM_CLOSE for f in frames):
                seen_close = True
                break
            with self.cond:
                self.cond.wait(0.05)
        if not seen_close:
            raise RuntimeError(f"timeout waiting for StreamClose stream={sid} frames={self.frames_since(start)}")
        with self.cond:
            self.cond.wait(0.05)
        return self.frames_since(start, sid)


class MockHub:
    def __init__(self):
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(16)
        self.port = self.sock.getsockname()[1]
        self.ws_url = f"ws://127.0.0.1:{self.port}"
        self.lock = threading.Lock()
        self.cond = threading.Condition()
        self.connections = []
        self.pair_requests = []
        self.pair_status = 200
        self.pair_response = {"code": "pair-abc", "expires_in": 300}
        self.stop = False
        self.thread = threading.Thread(target=self.accept_loop, daemon=True)
        self.thread.start()

    def accept_loop(self):
        while not self.stop:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                break
            threading.Thread(target=self.handle_conn, args=(conn,), daemon=True).start()

    def handle_conn(self, conn):
        conn.settimeout(10)
        data = b""
        try:
            while b"\r\n\r\n" not in data:
                chunk = conn.recv(4096)
                if not chunk:
                    conn.close()
                    return
                data += chunk
            header_blob, rest = data.split(b"\r\n\r\n", 1)
            lines = header_blob.decode("utf-8", "replace").split(CRLF)
            request_line = lines[0].split(" ")
            method = request_line[0]
            path = request_line[1] if len(request_line) > 1 else "/"
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    key, value = line.split(":", 1)
                    headers[key.strip().lower()] = value.strip()
            if path.startswith("/v1/connector") and headers.get("upgrade", "").lower() == "websocket":
                key = headers.get("sec-websocket-key", "")
                accept = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
                response = (
                    "HTTP/1.1 101 Switching Protocols" + CRLF
                    + "Upgrade: websocket" + CRLF
                    + "Connection: Upgrade" + CRLF
                    + f"Sec-WebSocket-Accept: {accept}" + CRLF + CRLF
                )
                conn.sendall(response.encode())
                hs = HubConnection(conn)
                with self.cond:
                    self.connections.append(hs)
                    self.cond.notify_all()
                return
            # Plain hub HTTP endpoint: pair code / revoke.
            length = int(headers.get("content-length", "0") or 0)
            body = rest
            while len(body) < length:
                chunk = conn.recv(length - len(body))
                if not chunk:
                    break
                body += chunk
            payload = body[:length]
            try:
                parsed = json.loads(payload.decode("utf-8")) if payload else {}
            except Exception:
                parsed = {"raw": payload.decode("utf-8", "replace")}
            with self.lock:
                self.pair_requests.append({"method": method, "path": path, "body": parsed})
                status = self.pair_status
                response_obj = self.pair_response
            if path == "/v1/pair/revoke":
                response_obj = {}
            raw = json.dumps(response_obj).encode()
            reason = {200: "OK", 400: "Bad Request", 500: "Internal Server Error"}.get(status, "OK")
            conn.sendall((
                f"HTTP/1.1 {status} {reason}" + CRLF
                + "Content-Type: application/json" + CRLF
                + f"Content-Length: {len(raw)}" + CRLF + CRLF
            ).encode() + raw)
            conn.close()
        except Exception:
            try:
                conn.close()
            except Exception:
                pass

    def wait_connection(self, index=0, timeout=12):
        deadline = time.time() + timeout
        with self.cond:
            while time.time() < deadline:
                if len(self.connections) > index:
                    return self.connections[index]
                self.cond.wait(max(0.05, deadline - time.time()))
        raise RuntimeError(f"hub did not receive connection {index}")

    def close_conn(self, item):
        try:
            item.send_ws(8, b"")
        except Exception:
            pass
        try:
            item.conn.shutdown(socket.SHUT_RDWR)
        except Exception:
            pass
        try:
            item.conn.close()
        except Exception:
            pass

    def close_conns(self):
        with self.cond:
            conns = list(self.connections)
        for item in conns:
            self.close_conn(item)

    def stop_hub(self):
        self.stop = True
        try:
            self.sock.close()
        except Exception:
            pass
        self.close_conns()


class LocalBackend:
    def __init__(self):
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _read_body(self):
                length = int(self.headers.get("Content-Length", "0") or 0)
                if length <= 0:
                    return b""
                return self.rfile.read(length)

            def _send(self, status, body=b"", headers=None):
                self.send_response(status)
                for name, value in headers or []:
                    self.send_header(name, value)
                if not any(name.lower() == "content-length" for name, _ in headers or []):
                    self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if body:
                    self.wfile.write(body)

            def handle_any(self):
                parsed = urllib.parse.urlsplit(self.path)
                path = parsed.path
                if path == "/echo":
                    body = self._read_body()
                    raw_headers = {}
                    for name in ("content-type", "x-test", "x-multi"):
                        values = self.headers.get_all(name) or []
                        if values:
                            raw_headers[name] = values
                    payload = {
                        "method": self.command,
                        "path": self.path,
                        "headers": raw_headers,
                        "body": body.decode("utf-8", "replace"),
                    }
                    encoded = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
                    self._send(200, encoded, [
                        ("Content-Type", "application/json"),
                        ("Cache-Control", "no-store"),
                        ("X-Echo", "1"),
                        ("X-Multi", "a"),
                        ("X-Multi", "b"),
                    ])
                elif path == "/stream":
                    self.send_response(200)
                    self.send_header("Content-Type", "text/plain")
                    self.send_header("Transfer-Encoding", "chunked")
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    for chunk in (b"chunk-one-", b"chunk-two-", b"chunk-three"):
                        self.wfile.write(b"%x\r\n" % len(chunk) + chunk + b"\r\n")
                        self.wfile.flush()
                        time.sleep(0.02)
                    self.wfile.write(b"0\r\n\r\n")
                    self.wfile.flush()
                elif path == "/redirect":
                    self._send(302, b"", [("Location", "/echo?redirected=1")])
                elif path == "/missing":
                    self._send(404, b'{"error":"missing"}', [("Content-Type", "application/json")])
                elif path == "/slow":
                    self._send(200, b"slow", [("Content-Type", "text/plain")])
                else:
                    self._send(200, b"ok", [("Content-Type", "text/plain")])

            do_GET = handle_any
            do_POST = handle_any
            do_PUT = handle_any
            do_PATCH = handle_any
            do_DELETE = handle_any
            do_HEAD = handle_any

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


def call_server(server, method, path, body=None):
    status, payload, _ = server.request(method, path, body)
    try:
        parsed = json.loads(payload.decode()) if payload else None
    except Exception:
        parsed = payload.decode("utf-8", "replace")
    return status, parsed, payload


def wait_connected(server, timeout=12):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        status, body, _ = call_server(server, "GET", "/remote/status")
        last = (status, body)
        if status == 200 and isinstance(body, dict) and body.get("connected"):
            return body
        time.sleep(0.05)
    raise RuntimeError(f"connector did not become connected: {last}")


def strip_volatile(status):
    if isinstance(status, dict):
        status = dict(status)
        status.pop("deviceId", None)
        status.pop("connectedAt", None)
        status.pop("lastError", None)
        if status.get("hubUrl"):
            status["hubUrl"] = "<hub>"
        if status.get("localBase"):
            status["localBase"] = "<local>"
    return status


def normalize_headers(headers):
    out = []
    for pair in headers or []:
        if isinstance(pair, list) and len(pair) == 2:
            name, value = str(pair[0]), str(pair[1])
            if name.lower() in ("date",):
                value = "<date>"
            out.append([name, value])
        else:
            out.append(pair)
    return sorted(out, key=lambda pair: (str(pair[0]).lower(), str(pair[1])))


def normalize_pair(value):
    if isinstance(value, dict):
        return {k: normalize_pair(v) for k, v in sorted(value.items())}
    if isinstance(value, list):
        return [normalize_pair(v) for v in value]
    return value


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, label, go_value, rust_value):
        gv = normalize_pair(go_value)
        rv = normalize_pair(rust_value)
        if gv == rv:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}")
            print("  go  :", json.dumps(gv, ensure_ascii=False, sort_keys=True)[:2500])
            print("  rust:", json.dumps(rv, ensure_ascii=False, sort_keys=True)[:2500])

    def truth(self, label, condition, detail=""):
        if condition:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}: {detail}")


def summarize_stream(frames):
    open_frame = None
    bodies = []
    fin = False
    close_frame = None
    errors = []
    types = []
    for typ, sid, payload in frames:
        types.append(typ)
        if typ == TYPE_HTTP_RESP_OPEN:
            open_frame = json.loads(payload.decode())
            if isinstance(open_frame, dict):
                open_frame = dict(open_frame)
                open_frame["headers"] = normalize_headers(open_frame.get("headers"))
        elif typ == TYPE_HTTP_BODY:
            data, is_fin = body_decode(payload)
            if data:
                bodies.append(data)
            if is_fin:
                fin = True
        elif typ == TYPE_STREAM_CLOSE:
            close_frame = json.loads(payload.decode())
        elif typ == TYPE_ERROR:
            errors.append(json.loads(payload.decode()))
    return {
        "open": open_frame,
        "body_b64": base64.b64encode(b"".join(bodies)).decode(),
        "fin": fin,
        "close": close_frame,
        "errors": errors,
        "types": types,
    }


def send_open(conn, sid, method, path, headers=None):
    payload = json.dumps({"method": method, "path": path, "headers": headers or []}).encode()
    conn.send_tunnel(TYPE_HTTP_OPEN, sid, payload)


def send_fin(conn, sid):
    conn.send_tunnel(TYPE_HTTP_BODY, sid, body_encode(b"", True))


def run_stream(hub, conn, sid, action):
    start = len(conn.frames)
    action()
    frames = conn.wait_close(sid, start)
    return summarize_stream(frames)


def setup_server(server, hub, local_url, checker):
    status, body, payload = call_server(server, "PUT", "/remote", {
        "enabled": True,
        "hubUrl": hub.ws_url,
        "localBase": local_url,
        "tlsInsecure": False,
    })
    conn = hub.wait_connection(0)
    idx, register_frame = conn.wait_register()
    typ, sid, reg_payload = register_frame
    register = json.loads(reg_payload.decode())
    ok_payload = json.dumps({"server_time_unix": 1}).encode()
    conn.send_tunnel(TYPE_REGISTER_OK, 0, ok_payload)
    status_obj = wait_connected(server)
    return {
        "configure_status": status,
        "configure_body": strip_volatile(body),
        "register_typ": typ,
        "register_sid": sid,
        "register": register,
        "status": strip_volatile(status_obj),
        "conn": conn,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    parser.add_argument("--keep-tmp", action="store_true")
    args = parser.parse_args()

    tmp = tempfile.mkdtemp(prefix="remote-diff-")
    local = LocalBackend()
    go_hub = MockHub()
    rust_hub = MockHub()
    go = rust = None
    try:
        env_extra = {"WORK_REMOTE_ENABLED": ""}
        go = rd.Server("go", args.go_bin, env_extra, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, env_extra, [], os.path.join(tmp, "rust.log"))
        checker = Checker()

        # Configure both connectors (hot-start loop) and complete registration.
        go_state = setup_server(go, go_hub, local.url, checker)
        rust_state = setup_server(rust, rust_hub, local.url, checker)
        checker.check("remote.configure.status", go_state["configure_status"], rust_state["configure_status"])
        checker.check("remote.configure.body", go_state["configure_body"], rust_state["configure_body"])
        checker.check("remote.register.type_sid", [go_state["register_typ"], go_state["register_sid"]],
                      [rust_state["register_typ"], rust_state["register_sid"]])
        g_reg = dict(go_state["register"])
        r_reg = dict(rust_state["register"])
        checker.truth(
            "remote.register.identity",
            len(g_reg.get("device_id", "")) == 32 and len(g_reg.get("device_secret", "")) == 64
            and len(r_reg.get("device_id", "")) == 32 and len(r_reg.get("device_secret", "")) == 64,
            f"go={g_reg} rust={r_reg}",
        )
        checker.check("remote.register.app_version",
                      {"app_version": g_reg.get("app_version")},
                      {"app_version": r_reg.get("app_version")})
        checker.check("remote.register.keys", sorted(g_reg.keys()), sorted(r_reg.keys()))
        checker.check("remote.status.connected", go_state["status"], rust_state["status"])

        # Pair code / revoke over hub HTTP.
        gs, gb, _ = call_server(go, "POST", "/remote/pair/code", {})
        rs, rb, _ = call_server(rust, "POST", "/remote/pair/code", {})
        checker.check("remote.pair.code.response", [gs, gb], [rs, rb])
        # Compare hub-observed pair payloads (device credentials already compared structurally).
        with go_hub.lock:
            gpairs = list(go_hub.pair_requests)
        with rust_hub.lock:
            rpairs = list(rust_hub.pair_requests)
        def pair_shape(requests):
            return [(r["method"], r["path"], sorted(r["body"].keys())) for r in requests]
        checker.check("remote.pair.code.requests", pair_shape(gpairs), pair_shape(rpairs))
        checker.check("remote.pair.code.credentials",
                      {"same": gpairs[-1]["body"].get("device_id") == g_reg["device_id"]
                       and gpairs[-1]["body"].get("device_secret") == g_reg["device_secret"]},
                      {"same": rpairs[-1]["body"].get("device_id") == r_reg["device_id"]
                       and rpairs[-1]["body"].get("device_secret") == r_reg["device_secret"]})
        gs, gb, _ = call_server(go, "POST", "/remote/pair/revoke", {})
        rs, rb, _ = call_server(rust, "POST", "/remote/pair/revoke", {})
        checker.check("remote.pair.revoke.response", [gs, gb], [rs, rb])
        with go_hub.lock:
            gpairs = list(go_hub.pair_requests)
        with rust_hub.lock:
            rpairs = list(rust_hub.pair_requests)
        checker.check("remote.pair.revoke.requests", pair_shape(gpairs), pair_shape(rpairs))

        # GET forwarding with filtered headers and query string.
        get_headers = [
            ["X-Test", "yes"],
            ["X-Multi", "a"],
            ["X-Multi", "b"],
            ["Host", "ignored.example"],
            ["Connection", "keep-alive"],
            ["Transfer-Encoding", "chunked"],
        ]
        go_get = run_stream(go_hub, go_state["conn"], 7, lambda: (
            send_open(go_state["conn"], 7, "GET", "/echo?x=1&y=two", get_headers),
            send_fin(go_state["conn"], 7),
        ))
        rust_get = run_stream(rust_hub, rust_state["conn"], 7, lambda: (
            send_open(rust_state["conn"], 7, "GET", "/echo?x=1&y=two", get_headers),
            send_fin(rust_state["conn"], 7),
        ))
        checker.check("remote.http.get.stream", go_get, rust_get)
        go_get_body = json.loads(base64.b64decode(go_get["body_b64"]).decode())
        rust_get_body = json.loads(base64.b64decode(rust_get["body_b64"]).decode())
        checker.check("remote.http.get.forwarded", go_get_body, rust_get_body)
        checker.truth(
            "remote.http.get.header_filter",
            "x-test" in go_get_body["headers"]
            and go_get_body["headers"].get("x-multi") == ["a", "b"]
            and "x-test" in rust_get_body["headers"]
            and rust_get_body["headers"].get("x-multi") == ["a", "b"],
            f"go={go_get_body} rust={rust_get_body}",
        )

        # POST with multiple body chunks before FIN.
        go_post = run_stream(go_hub, go_state["conn"], 8, lambda: (
            send_open(go_state["conn"], 8, "POST", "/echo", [[ "Content-Type", "text/plain"], ["X-Test", "post"]]),
            go_state["conn"].send_tunnel(TYPE_HTTP_BODY, 8, body_encode(b"hello ", False)),
            go_state["conn"].send_tunnel(TYPE_HTTP_BODY, 8, body_encode(b"tunnel", False)),
            send_fin(go_state["conn"], 8),
        ))
        rust_post = run_stream(rust_hub, rust_state["conn"], 8, lambda: (
            send_open(rust_state["conn"], 8, "POST", "/echo", [[ "Content-Type", "text/plain"], ["X-Test", "post"]]),
            rust_state["conn"].send_tunnel(TYPE_HTTP_BODY, 8, body_encode(b"hello ", False)),
            rust_state["conn"].send_tunnel(TYPE_HTTP_BODY, 8, body_encode(b"tunnel", False)),
            send_fin(rust_state["conn"], 8),
        ))
        checker.check("remote.http.post.stream", go_post, rust_post)
        checker.check("remote.http.post.echo",
                      json.loads(base64.b64decode(go_post["body_b64"]).decode()),
                      json.loads(base64.b64decode(rust_post["body_b64"]).decode()))

        # Early HTTPBody before HTTPOpen is preserved.
        go_early = run_stream(go_hub, go_state["conn"], 9, lambda: (
            go_state["conn"].send_tunnel(TYPE_HTTP_BODY, 9, body_encode(b"early", True)),
            send_open(go_state["conn"], 9, "POST", "/echo", []),
        ))
        rust_early = run_stream(rust_hub, rust_state["conn"], 9, lambda: (
            rust_state["conn"].send_tunnel(TYPE_HTTP_BODY, 9, body_encode(b"early", True)),
            send_open(rust_state["conn"], 9, "POST", "/echo", []),
        ))
        checker.check("remote.http.body_before_open.stream", go_early, rust_early)
        checker.check("remote.http.body_before_open.echo",
                      json.loads(base64.b64decode(go_early["body_b64"]).decode()),
                      json.loads(base64.b64decode(rust_early["body_b64"]).decode()))

        # Streaming chunked response.
        go_stream = run_stream(go_hub, go_state["conn"], 10, lambda: (
            send_open(go_state["conn"], 10, "GET", "/stream", []),
            send_fin(go_state["conn"], 10),
        ))
        rust_stream = run_stream(rust_hub, rust_state["conn"], 10, lambda: (
            send_open(rust_state["conn"], 10, "GET", "/stream", []),
            send_fin(rust_state["conn"], 10),
        ))
        checker.check("remote.http.chunked.stream", go_stream, rust_stream)

        # Redirect follows to final response.
        go_redir = run_stream(go_hub, go_state["conn"], 11, lambda: (
            send_open(go_state["conn"], 11, "GET", "/redirect", []),
            send_fin(go_state["conn"], 11),
        ))
        rust_redir = run_stream(rust_hub, rust_state["conn"], 11, lambda: (
            send_open(rust_state["conn"], 11, "GET", "/redirect", []),
            send_fin(rust_state["conn"], 11),
        ))
        checker.check("remote.http.redirect.stream", go_redir, rust_redir)

        # 404 response.
        go_404 = run_stream(go_hub, go_state["conn"], 12, lambda: (
            send_open(go_state["conn"], 12, "GET", "/missing", []),
            send_fin(go_state["conn"], 12),
        ))
        rust_404 = run_stream(rust_hub, rust_state["conn"], 12, lambda: (
            send_open(rust_state["conn"], 12, "GET", "/missing", []),
            send_fin(rust_state["conn"], 12),
        ))
        checker.check("remote.http.404.stream", go_404, rust_404)

        # Invalid path and invalid method produce Error+StreamClose.
        go_bad_path = run_stream(go_hub, go_state["conn"], 13, lambda: (
            send_open(go_state["conn"], 13, "GET", "bad", []),
            send_fin(go_state["conn"], 13),
        ))
        rust_bad_path = run_stream(rust_hub, rust_state["conn"], 13, lambda: (
            send_open(rust_state["conn"], 13, "GET", "bad", []),
            send_fin(rust_state["conn"], 13),
        ))
        checker.check("remote.http.bad_path", go_bad_path, rust_bad_path)

        go_bad_method = run_stream(go_hub, go_state["conn"], 14, lambda: (
            send_open(go_state["conn"], 14, "BAD METHOD", "/echo", []),
            send_fin(go_state["conn"], 14),
        ))
        rust_bad_method = run_stream(rust_hub, rust_state["conn"], 14, lambda: (
            send_open(rust_state["conn"], 14, "BAD METHOD", "/echo", []),
            send_fin(rust_state["conn"], 14),
        ))
        checker.check("remote.http.bad_method.codes",
                      [go_bad_method["errors"], go_bad_method["close"]],
                      [rust_bad_method["errors"], rust_bad_method["close"]])

        # Pairing HTTP failures propagate as 502 with the same status/body text.
        for hub in (go_hub, rust_hub):
            with hub.lock:
                hub.pair_status = 500
                hub.pair_response = {"error": "boom"}
        gs, gb, _ = call_server(go, "POST", "/remote/pair/code", {})
        rs, rb, _ = call_server(rust, "POST", "/remote/pair/code", {})
        checker.check("remote.pair.code.error", [gs, gb], [rs, rb])
        gs, gb, _ = call_server(go, "POST", "/remote/pair/revoke", {})
        rs, rb, _ = call_server(rust, "POST", "/remote/pair/revoke", {})
        checker.check("remote.pair.revoke.error", [gs, gb], [rs, rb])
        for hub in (go_hub, rust_hub):
            with hub.lock:
                hub.pair_status = 200
                hub.pair_response = {"code": "pair-abc", "expires_in": 300}

        # Hub Error frame is logged only; connection remains usable.
        go_state["conn"].send_tunnel(TYPE_ERROR, 0, json.dumps({"code": "hub_info", "message": "ignore"}).encode())
        rust_state["conn"].send_tunnel(TYPE_ERROR, 0, json.dumps({"code": "hub_info", "message": "ignore"}).encode())
        time.sleep(0.1)
        gs, gb, _ = call_server(go, "GET", "/remote/status")
        rs, rb, _ = call_server(rust, "GET", "/remote/status")
        checker.check("remote.hub_error.keeps_connected", [gs, strip_volatile(gb)], [rs, strip_volatile(rb)])

        # Closing the hub socket triggers the reconnect loop with the same identity.
        go_hub.close_conn(go_state["conn"])
        rust_hub.close_conn(rust_state["conn"])
        go_conn2 = go_hub.wait_connection(1, timeout=12)
        rust_conn2 = rust_hub.wait_connection(1, timeout=12)
        _, (_, _, go_reg2_raw) = go_conn2.wait_register(timeout=8)
        _, (_, _, rust_reg2_raw) = rust_conn2.wait_register(timeout=8)
        go_conn2.send_tunnel(TYPE_REGISTER_OK, 0, json.dumps({"server_time_unix": 2}).encode())
        rust_conn2.send_tunnel(TYPE_REGISTER_OK, 0, json.dumps({"server_time_unix": 2}).encode())
        go_status2 = wait_connected(go)
        rust_status2 = wait_connected(rust)
        go_reg2 = json.loads(go_reg2_raw.decode())
        rust_reg2 = json.loads(rust_reg2_raw.decode())
        checker.check("remote.reconnect.identity",
                      {"same": go_reg2.get("device_id") == g_reg.get("device_id")},
                      {"same": rust_reg2.get("device_id") == r_reg.get("device_id")})
        checker.check("remote.reconnect.status", strip_volatile(go_status2), strip_volatile(rust_status2))
        go_state["conn"] = go_conn2
        rust_state["conn"] = rust_conn2
        go_again = run_stream(go_hub, go_conn2, 15, lambda: (
            send_open(go_conn2, 15, "GET", "/echo?reconnect=1", []),
            send_fin(go_conn2, 15),
        ))
        rust_again = run_stream(rust_hub, rust_conn2, 15, lambda: (
            send_open(rust_conn2, 15, "GET", "/echo?reconnect=1", []),
            send_fin(rust_conn2, 15),
        ))
        checker.check("remote.reconnect.stream", go_again, rust_again)

        # Disable stops the connector and clears connected.
        gs, gb, _ = call_server(go, "PUT", "/remote", {"enabled": False, "hubUrl": "", "localBase": local.url})
        rs, rb, _ = call_server(rust, "PUT", "/remote", {"enabled": False, "hubUrl": "", "localBase": local.url})
        checker.check("remote.disable.response", [gs, strip_volatile(gb)], [rs, strip_volatile(rb)])
        time.sleep(0.2)
        gs, gb, _ = call_server(go, "GET", "/remote/status")
        rs, rb, _ = call_server(rust, "GET", "/remote/status")
        checker.check("remote.disable.status", [gs, strip_volatile(gb)], [rs, strip_volatile(rb)])
        gs, gb, _ = call_server(go, "POST", "/remote/pair/code", {})
        rs, rb, _ = call_server(rust, "POST", "/remote/pair/code", {})
        checker.check("remote.disable.pair_code", [gs, gb], [rs, rb])

        print("\n== SUMMARY ==")
        print(f"passed={checker.passed} failed={len(checker.failed)}")
        if checker.failed:
            print("failed checks:", ", ".join(checker.failed))
        return 0 if not checker.failed else 1
    finally:
        try:
            go_hub.stop_hub()
            rust_hub.stop_hub()
        except Exception:
            pass
        if go:
            go.stop()
        if rust:
            rust.stop()
        local.stop()
        if not args.keep_tmp:
            import shutil
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
