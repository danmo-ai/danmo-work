#!/usr/bin/env python3
"""Isolated Go/Rust WeCom channel runtime differential."""
import argparse
import base64
import hashlib
import json
import os
import shutil
import socket
import struct
import tempfile
import threading
import time

import rest_differential as rd
import turn_differential as td

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CRLF = chr(13) + chr(10)


class MockWecomWs:
    def __init__(self):
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(5)
        self.port = self.sock.getsockname()[1]
        self.url = f"ws://127.0.0.1:{self.port}"
        self.frames = []
        self.subscribed = threading.Event()
        self.lock = threading.Lock()
        self.conn = None
        self.stop = False
        self.thread = threading.Thread(target=self.accept_loop, daemon=True)
        self.thread.start()

    def accept_loop(self):
        while not self.stop:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                break
            threading.Thread(target=self.handle, args=(conn,), daemon=True).start()

    def handle(self, conn):
        conn.settimeout(30)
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
            self.send_json(conn, {"errcode": 0, "errmsg": "ok"})
            self.conn = conn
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
                if value.get("cmd") == "aibot_subscribe":
                    self.subscribed.set()
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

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
            payload = bytes(
                byte ^ mask[index % 4] for index, byte in enumerate(payload)
            )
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

    def send_callback_payload(self, payload):
        deadline = time.time() + 10
        while self.conn is None and time.time() < deadline:
            time.sleep(0.02)
        if self.conn is None:
            raise RuntimeError("wecom ws connection missing")
        self.send_json(self.conn, payload)

    def send_callback(self, req_id, text, msgid, userid="u1", chatid="chat-1", chattype="single"):
        payload = {
            "cmd": "aibot_msg_callback",
            "headers": {"req_id": req_id},
            "body": {
                "msgid": msgid,
                "aibotid": "bot-1",
                "chatid": chatid,
                "chattype": chattype,
                "from": {"userid": userid},
                "msgtype": "text",
                "text": {"content": text},
            },
        }
        deadline = time.time() + 10
        while self.conn is None and time.time() < deadline:
            time.sleep(0.02)
        if self.conn is None:
            raise RuntimeError("wecom ws connection missing")
        self.send_json(self.conn, payload)

    def snapshot_frames(self):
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


def summarize_frames(frames):
    out = []
    for value in frames:
        cmd = value.get("cmd", "")
        if cmd == "aibot_subscribe":
            body = value.get("body", {})
            out.append({"cmd": cmd, "botId": body.get("bot_id"), "secret": body.get("secret")})
        elif cmd == "aibot_respond_msg":
            stream = value.get("body", {}).get("stream", {})
            out.append({
                "cmd": cmd,
                "content": stream.get("content"),
                "finish": stream.get("finish"),
                "msgtype": value.get("body", {}).get("msgtype"),
            })
    return out


def wait_until(condition, timeout=15.0, label="condition"):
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
    tmp = tempfile.mkdtemp(prefix="wecom-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="wecom-diff-catalog-")
    mock_llm = td.MockLlm()
    go_ws = MockWecomWs()
    rust_ws = MockWecomWs()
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
        go = rd.Server("go", args.go_bin, {}, [go_ws.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, [rust_ws.url], os.path.join(tmp, "rust.log"))
        go.base_paths.append(mock_llm.url)
        rust.base_paths.append(mock_llm.url)
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)

        configs = {}
        for side, project, ws in [("go", go_project, go_ws), ("rust", rust_project, rust_ws)]:
            status, _, body = e2e.request(side, "PUT", "/channels/wecom", {
                "enabled": True,
                "defaultAgentId": "team",
                "defaultModelId": "openai/gpt-4o",
                "autoApprove": False,
                "botId": "bot-1",
                "secret": "secret-1",
                "wsUrl": ws.url,
                "projectId": project,
            })
            if status != 200:
                raise RuntimeError(f"{side} wecom configure failed: {status} {body}")
            configs[side] = body

        for label, ws in [("go", go_ws), ("rust", rust_ws)]:
            if not ws.subscribed.wait(8):
                raise RuntimeError(f"{label} wecom subscribe missing")
        e2e.compare("wecom.configure", configs["go"], configs["rust"])
        e2e.compare_call("wecom.status", "GET", "/channels/wecom/status", "/channels/wecom/status")

        def send_message(side, ws, project, req_id, text, msgid, responses, timeout=15.0):
            mock_llm.queue(side, responses)
            before = len(ws.snapshot_frames())
            ws.send_callback(req_id, text, msgid)
            def finished():
                frames = summarize_frames(ws.snapshot_frames()[before:])
                return any(
                    frame.get("cmd") == "aibot_respond_msg"
                    and frame.get("finish") is True
                    for frame in frames
                )
            wait_until(finished, timeout, f"{side} final frame {req_id}")
            return before

        # Turn 1: plain text message -> agent reply.
        send_message("go", go_ws, go_project, "req-1", "@bot hello", "m1",
                     [{"content": "hello from agent"}])
        send_message("rust", rust_ws, rust_project, "req-1", "@bot hello", "m1",
                     [{"content": "hello from agent"}])

        def session_list(side):
            return e2e.request(side, "GET", "/sessions")[2]
        wait_until(lambda: len(session_list("go")) >= 1 and len(session_list("rust")) >= 1,
                   10, "channel sessions")
        wait_until(lambda: all(
            session.get("status") != "active"
            for session in session_list("go")
        ) and all(session.get("status") != "active" for session in session_list("rust")),
                   10, "channel sessions complete")

        # Voice message uses ASR content; group message binds by chat_id.
        # Voice callback has no text field, so send directly and wait for final frame.
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [{"content": "voice reply"}])
            before = len(ws.snapshot_frames())
            ws.send_callback_payload({
                "cmd": "aibot_msg_callback",
                "headers": {"req_id": "req-v"},
                "body": {
                    "msgid": "m-voice", "aibotid": "bot-1", "chatid": "chat-1",
                    "chattype": "single", "from": {"userid": "u1"},
                    "msgtype": "voice", "voice": {"content": "voice question"},
                },
            })
            frame_has = lambda start=before: any(
                f.get("finish") is True and "voice reply" in (f.get("content") or "")
                for f in summarize_frames(ws.snapshot_frames()[start:])
            )
            wait_until(frame_has, 15, f"{side} voice reply")
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [{"content": "group reply"}])
            before = len(ws.snapshot_frames())
            ws.send_callback_payload({
                "cmd": "aibot_msg_callback",
                "headers": {"req_id": "req-g"},
                "body": {
                    "msgid": "m-group", "aibotid": "bot-1", "chatid": "group-chat-9",
                    "chattype": "group", "from": {"userid": "u-g"},
                    "msgtype": "text", "text": {"content": "@bot group hello"},
                },
            })
            def group_done(start=before, ws=ws):
                return any(
                    f.get("finish") is True and "group reply" in (f.get("content") or "")
                    for f in summarize_frames(ws.snapshot_frames()[start:])
                )
            wait_until(group_done, 15, f"{side} group reply")
        def voice_group_ready(side):
            sessions = session_list(side)
            if len(sessions) < 2 or any(s.get("status") == "active" for s in sessions):
                return False
            total_turns = 0
            for session in sessions:
                total_turns += len(e2e.request(side, "GET", f"/sessions/{session['id']}/turns")[2])
            return total_turns >= 3
        wait_until(lambda: voice_group_ready("go") and voice_group_ready("rust"),
                   10, "voice group turns complete")

        # Turn 2: exec_shell requires approval -> menu -> reply 1 once -> final.
        before_go = len(go_ws.snapshot_frames())
        before_rust = len(rust_ws.snapshot_frames())
        mock_llm.queue("go", [
            {"tool_calls": [{"id": "call-exec-1", "name": "exec_shell", "arguments": {"command": "echo approved"}}]},
            {"content": "ran command"},
        ])
        mock_llm.queue("rust", [
            {"tool_calls": [{"id": "call-exec-1", "name": "exec_shell", "arguments": {"command": "echo approved"}}]},
            {"content": "ran command"},
        ])
        go_ws.send_callback("req-2", "run command", "m2")
        rust_ws.send_callback("req-2", "run command", "m2")

        def permission_menu(ws, start):
            frames = summarize_frames(ws.snapshot_frames()[start:])
            return any(
                frame.get("cmd") == "aibot_respond_msg"
                and "需要授权工具执行" in (frame.get("content") or "")
                for frame in frames
            )
        wait_until(lambda: permission_menu(go_ws, before_go) and permission_menu(rust_ws, before_rust),
                   15, "permission menu frames")
        go_ws.send_callback("req-3", "1", "m3")
        rust_ws.send_callback("req-3", "1", "m3")
        wait_until(lambda: any(
            frame.get("finish") is True and "ran command" in (frame.get("content") or "")
            for frame in summarize_frames(go_ws.snapshot_frames())
        ), 15, "go approval final")
        wait_until(lambda: any(
            frame.get("finish") is True and "ran command" in (frame.get("content") or "")
            for frame in summarize_frames(rust_ws.snapshot_frames())
        ), 15, "rust approval final")

        def approval_turns_done(side):
            target = next((s for s in session_list(side) if s.get("content") == "hello"), None)
            if not target:
                return False
            turns = e2e.request(side, "GET", f"/sessions/{target['id']}/turns")[2]
            return len(turns) >= 3 and all(turn.get("status") != "running" for turn in turns)
        wait_until(lambda: approval_turns_done("go") and approval_turns_done("rust"),
                   15, "approval second turn")
        time.sleep(0.3)

        def frame_has(ws, start, predicate, label, timeout=15.0):
            def check():
                frames = summarize_frames(ws.snapshot_frames()[start:])
                return any(predicate(frame) for frame in frames)
            wait_until(check, timeout, label)

        # Project command flow: /project list -> switch -> new session in project 2.
        projects = {}
        for side in ("go", "rust"):
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": "WeComTwo", "directory": "",
            })
            if status != 201:
                raise RuntimeError(f"{side} second project failed: {status} {project}")
            projects[side] = project["id"]
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            before = len(ws.snapshot_frames())
            ws.send_callback("req-4", "/project", "m4", userid="u2")
            frame_has(ws, before, lambda f: f.get("finish") is True and "选择项目" in (f.get("content") or ""), f"{side} project menu")
            before = len(ws.snapshot_frames())
            ws.send_callback("req-5", "/project WeComTwo", "m5", userid="u2")
            frame_has(ws, before, lambda f: f.get("finish") is True and "已切换到项目" in (f.get("content") or ""), f"{side} project switch")
        for side, ws, project in [("go", go_ws, projects["go"]), ("rust", rust_ws, projects["rust"])]:
            before = len(ws.snapshot_frames())
            mock_llm.queue(side, [{"content": "project two reply"}])
            ws.send_callback("req-6", "hello two", "m6", userid="u2")
            frame_has(ws, before, lambda f: f.get("finish") is True and "project two reply" in (f.get("content") or ""), f"{side} project two final")
        wait_until(lambda: any(
            session.get("projectId") == projects["go"] for session in session_list("go")
        ) and any(
            session.get("projectId") == projects["rust"] for session in session_list("rust")
        ), 15, "project two sessions")

        # Ask user flow: ask_user tool -> menu -> reply index -> final.
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "call-ask-1", "name": "ask_user", "arguments": {
                    "question": "Pick one", "options": ["A", "B"],
                }}]},
                {"content": "picked B"},
            ])
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            before = len(ws.snapshot_frames())
            ws.send_callback("req-7", "ask me", "m7")
            frame_has(ws, before, lambda f: "Pick one" in (f.get("content") or "") and f.get("finish") is False, f"{side} ask menu")
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            before = len(ws.snapshot_frames())
            ws.send_callback("req-8", "2", "m8")
            frame_has(ws, before, lambda f: f.get("finish") is True and "picked B" in (f.get("content") or ""), f"{side} ask final")
        wait_until(lambda: len(session_list("go")) >= 2 and len(session_list("rust")) >= 2, 15, "ask session")
        time.sleep(0.3)

        # LLM failure path: turn.failed handling and final failure message.
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [{"http_error": 500, "error": "boom"}] * 6)
            before = len(ws.snapshot_frames())
            ws.send_callback("req-9", "please fail", "m9", userid="u3")
            frame_has(ws, before, lambda f: f.get("finish") is True, f"{side} failure final", timeout=20.0)
        wait_until(lambda: any(
            session.get("content") == "please fail" and session.get("status") == "failed"
            for session in session_list("go")
        ) and any(
            session.get("content") == "please fail" and session.get("status") == "failed"
            for session in session_list("rust")
        ), 20, "failure sessions")
        time.sleep(0.3)

        # Pending queue while a channel turn is running.
        frame_starts = {}
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "call-sleep-1", "name": "sleep", "arguments": {"seconds": 2}}]},
                {"content": "slow done"},
                {"content": "queued done"},
            ])
            frame_starts[side] = len(ws.snapshot_frames())
            ws.send_callback("req-10", "slow work", "m10", userid="u4")
        wait_until(lambda: any(
            session.get("content") == "slow work" for session in session_list("go")
        ) and any(
            session.get("content") == "slow work" for session in session_list("rust")
        ), 10, "slow sessions")
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            frame_has(
                ws,
                frame_starts[side],
                lambda f: "sleep" in (f.get("content") or ""),
                f"{side} sleep progress",
            )
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            ws.send_callback("req-11", "queued follow up", "m11", userid="u4")
        for side, ws in [("go", go_ws), ("rust", rust_ws)]:
            frame_has(
                ws,
                frame_starts[side],
                lambda f: f.get("finish") is True and "已加入队列" in (f.get("content") or ""),
                f"{side} queued ack",
            )
        def pending_turns_done(side):
            sessions = session_list(side)
            target = next((s for s in sessions if s.get("content") == "slow work"), None)
            if not target:
                return False
            turns = e2e.request(side, "GET", f"/sessions/{target['id']}/turns")[2]
            return len(turns) >= 2 and all(turn.get("status") != "running" for turn in turns)
        wait_until(lambda: pending_turns_done("go") and pending_turns_done("rust"),
                   20, "queued follow-up turns")
        time.sleep(0.3)

        go_sessions = session_list("go")
        rust_sessions = session_list("rust")
        e2e.compare("wecom.sessions", go_sessions, rust_sessions)
        go_data = {}
        rust_data = {}
        for label, side, store in [("go", "go", go_data), ("rust", "rust", rust_data)]:
            for session in session_list(side):
                sid = session["id"]
                store[("turns", sid)] = e2e.request(side, "GET", f"/sessions/{sid}/turns")[2]
                store[("events", sid)] = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")[2]
        # Normalize session IDs inside dict keys via list comparison instead.
        for idx, (g_sess, r_sess) in enumerate(zip(go_sessions, rust_sessions)):
            for key in ("turns", "events"):
                e2e.compare(
                    f"wecom.{key}.{idx}",
                    go_data[(key, g_sess["id"])],
                    rust_data[(key, r_sess["id"])],
                )
        def normalized_frames(ws, side):
            frames = summarize_frames(ws.frames)
            for frame in frames:
                if isinstance(frame.get("content"), str):
                    frame["content"] = frame["content"].replace(f"E2E-{side}", "E2E")
            return frames
        e2e.compare("wecom.frames", normalized_frames(go_ws, "go"), normalized_frames(rust_ws, "rust"))
        e2e.compare_call("wecom.status.after", "GET", "/channels/wecom/status", "/channels/wecom/status")

        print("\n== SUMMARY ==")
        print(f"passed={e2e.passed} failed={len(e2e.failures)}")
        if e2e.failures:
            print("failures:", ", ".join(e2e.failures))
            raise SystemExit(1)
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        go_ws.stop_server()
        rust_ws.stop_server()
        mock_llm.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
