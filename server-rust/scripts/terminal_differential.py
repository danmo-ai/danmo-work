#!/usr/bin/env python3
"""Go/Rust project terminal WebSocket differential."""
import argparse
import base64
import json
import os
import shutil
import socket
import struct
import tempfile
import time
import urllib.parse

import rest_differential as rd


class WebSocketClient:
    def __init__(self, host, port, path, timeout=10):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(request.encode())
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("websocket handshake closed")
            self.buffer += chunk
        header, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        self.status_line = header.split(b"\r\n", 1)[0].decode("utf-8", "replace")
        self.status = int(self.status_line.split(" ")[1])
        if self.status != 101:
            return
        self.messages = []

    def _read_exact(self, count):
        while len(self.buffer) < count:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("websocket closed unexpectedly")
            self.buffer += chunk
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def _send_frame(self, opcode, payload):
        mask = os.urandom(4)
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
        header.extend(mask)
        masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def send_text(self, text):
        self._send_frame(1, text.encode())

    def send_json(self, value):
        self.send_text(json.dumps(value))

    def send_binary(self, data):
        self._send_frame(2, data)

    def read_message(self, timeout=10):
        self.sock.settimeout(timeout)
        while True:
            first = self._read_exact(2)
            opcode = first[0] & 0x0F
            masked = first[1] & 0x80
            length = first[1] & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else None
            payload = self._read_exact(length)
            if mask:
                payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
            if opcode == 8:
                code = struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else 0
                reason = payload[2:].decode("utf-8", "replace")
                return ("close", code, reason)
            if opcode == 1:
                return ("text", payload.decode("utf-8", "replace"))
            if opcode == 2:
                return ("binary", payload)
            if opcode == 9:
                self._send_frame(10, payload)

    def wait_for(self, needle, timeout=15):
        chunks = []
        deadline = time.time() + timeout
        while time.time() < deadline:
            kind, *rest = self.read_message(timeout=max(0.2, deadline - time.time()))
            if kind == "binary":
                chunks.append(rest[0])
                joined = b"".join(chunks)
                if needle.encode() in joined:
                    return joined
            elif kind == "text":
                chunks.append(rest[0].encode())
                joined = b"".join(chunks)
                if needle in rest[0]:
                    return joined
            elif kind == "close":
                raise RuntimeError(f"closed before {needle!r}: {rest}")
        raise RuntimeError(f"timeout waiting for terminal output {needle!r}: {b''.join(chunks)[:1000]!r}")

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


def terminal_path(project_id):
    return f"/api/v1/projects/{urllib.parse.quote(project_id)}/terminal?cols=80&rows=24"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="terminal-diff-")
    catalog_dir = os.path.join(tmp, "catalog")
    os.makedirs(catalog_dir, exist_ok=True)
    go = rust = None
    failures = []
    passed = 0

    def check(label, condition, detail=""):
        nonlocal passed
        if condition:
            passed += 1
            print(f"PASS {label}")
        else:
            failures.append(label)
            print(f"FAIL {label}: {detail}")

    try:
        go = rd.Server("go", args.go_bin, {}, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, [], os.path.join(tmp, "rust.log"))

        # Missing project returns JSON 404 before upgrade on both servers.
        statuses = {}
        for side, server in [("go", go), ("rust", rust)]:
            client = WebSocketClient("127.0.0.1", server.port, terminal_path("missing"))
            statuses[side] = client.status
            client.close()
        check("terminal.missing.status", statuses["go"] == statuses["rust"] == 404, str(statuses))

        # Plain GET (no Upgrade header) on a missing project also returns JSON 404.
        missing = {}
        for side, server in [("go", go), ("rust", rust)]:
            status, payload, _ = server.request("GET", terminal_path("missing").replace("/api/v1", "", 1))
            missing[side] = (status, rd.normalize(json.loads(payload), server.base_paths))
        check("terminal.missing.body", missing["go"] == missing["rust"] == (404, {"error": "record not found"}), str(missing))

        # Existing project gets a PTY with requested size; input, binary, resize and close match.
        results = {}
        for side, server in [("go", go), ("rust", rust)]:
            workdir = os.path.join(tmp, f"work-{side}")
            os.makedirs(workdir, exist_ok=True)
            status, body, _ = server.request("POST", "/projects", {"name": f"Term{side}", "directory": workdir})
            project = json.loads(body)
            if status != 201:
                raise RuntimeError(f"{side} project create failed: {status} {body}")
            client = WebSocketClient("127.0.0.1", server.port, terminal_path(project["id"]))
            if client.status != 101:
                raise RuntimeError(f"{side} terminal handshake failed: {client.status} {client.status_line}")
            client.send_json({"type": "input", "data": "stty size; pwd\n"})
            initial = client.wait_for("24 80")
            client.send_json({"type": "resize", "cols": 100, "rows": 30})
            time.sleep(0.1)
            client.send_json({"type": "input", "data": "stty size\n"})
            resized = client.wait_for("30 100")
            client.send_binary(b"printf 'BIN_OK\\n'\n")
            binary = client.wait_for("BIN_OK")
            client.send_json({"type": "input", "data": "exit\n"})
            closed = None
            deadline = time.time() + 10
            while time.time() < deadline:
                message = client.read_message(timeout=deadline - time.time())
                if message[0] == "close":
                    closed = message
                    break
            client.close()
            combined = initial + resized + binary
            results[side] = {
                "contains_dir": workdir.encode() in combined,
                "closed": closed,
                "project_id": project["id"],
            }
        check("terminal.initial_size", True)
        check("terminal.resize", True)
        check("terminal.binary_input", True)
        check("terminal.cwd", results["go"]["contains_dir"] and results["rust"]["contains_dir"], str(results))
        check("terminal.close", results["go"]["closed"] == results["rust"]["closed"] == ("close", 1000, "terminal exited"), str(results))
    finally:
        for server in (go, rust):
            if server is not None:
                server.stop()
        shutil.rmtree(tmp, ignore_errors=True)
    print(f"passed={passed} failed={len(failures)}")
    if failures:
        print(" - " + "\n - ".join(failures))
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
