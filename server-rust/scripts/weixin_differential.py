#!/usr/bin/env python3
"""Isolated Go/Rust Weixin channel runtime differential (seeded account + mock iLink)."""
import argparse
import base64
import http.server
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request

import channel_https_proxy as proxy_mod
import rest_differential as rd
import turn_differential as td


def aes128_ecb_encrypt_hex_key(plaintext, key_hex):
    proc = subprocess.run(
        ["openssl", "enc", "-aes-128-ecb", "-K", key_hex, "-nosalt"],
        input=plaintext,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    return proc.stdout


MEDIA_KEY_HEX = "00112233445566778899aabbccddeeff"
MEDIA_PLAINTEXT = b"PNGDATA-weixin-media"
MEDIA_CIPHERTEXT = aes128_ecb_encrypt_hex_key(MEDIA_PLAINTEXT, MEDIA_KEY_HEX)


class MockWeixin:
    def __init__(self):
        self.lock = threading.Lock()
        self.queue = []
        self.requests = []
        self.sent = []
        self.buf_counter = 0
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _json(self, value):
                body = json.dumps(value).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b""
                try:
                    body = json.loads(raw) if raw else {}
                except Exception:
                    body = {}
                path = self.path.split("?", 1)[0]
                with outer.lock:
                    outer.requests.append((path, body, dict(self.headers)))
                if path.endswith("/ilink/bot/getupdates"):
                    msg = None
                    with outer.lock:
                        if outer.queue:
                            msg = outer.queue.pop(0)
                        if msg is not None:
                            outer.buf_counter += 1
                            buf = f"buf-{outer.buf_counter}"
                        else:
                            buf = ""
                    if msg is None:
                        time.sleep(0.05)
                        self._json({"ret": 0, "errcode": 0, "msgs": [], "get_updates_buf": "", "longpolling_timeout_ms": 100})
                    else:
                        self._json({"ret": 0, "errcode": 0, "msgs": [msg], "get_updates_buf": buf, "longpolling_timeout_ms": 100})
                elif path.endswith("/ilink/bot/sendmessage"):
                    with outer.lock:
                        outer.sent.append(body)
                    self._json({})
                elif path.endswith("/ilink/bot/msg/notifystart") or path.endswith("/ilink/bot/msg/notifystop"):
                    self._json({})
                else:
                    self.send_response(404)
                    self.end_headers()

            def do_GET(self):
                path = self.path.split("?", 1)[0]
                with outer.lock:
                    outer.requests.append((path, {}, dict(self.headers)))
                if path.endswith("/c2c/download"):
                    query = self.path.split("?", 1)[1] if "?" in self.path else ""
                    if "encrypted_query_param=media-param-1" not in query:
                        self.send_response(404)
                        self.end_headers()
                        return
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(len(MEDIA_CIPHERTEXT)))
                    self.end_headers()
                    self.wfile.write(MEDIA_CIPHERTEXT)
                    return
                if path.endswith("/ilink/bot/get_bot_qrcode"):
                    self._json({
                        "qrcode": "qr-login-1",
                        "qrcode_img_content": "data:image/png;base64,AAAA",
                    })
                elif path.endswith("/ilink/bot/get_qrcode_status"):
                    self._json({
                        "status": "confirmed",
                        "bot_token": "login-token",
                        "ilink_bot_id": "login-bot@im.bot",
                        "baseurl": outer.url,
                        "ilink_user_id": "login-user",
                    })
                else:
                    self.send_response(404)
                    self.end_headers()

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def push_text(self, peer, text, context_token, msg_id):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{"type": 1, "text_item": {"text": text}}],
        }
        with self.lock:
            self.queue.append(message)

    def push_image(self, peer, context_token, msg_id, encrypt_param="media-param-1"):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{
                "type": 2,
                "image_item": {
                    "aeskey": MEDIA_KEY_HEX,
                    "media": {"encrypt_query_param": encrypt_param},
                },
            }],
        }
        with self.lock:
            self.queue.append(message)

    def push_file(self, peer, context_token, msg_id, name="report.pdf", encrypt_param="media-param-1"):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{
                "type": 4,
                "file_item": {
                    "file_name": name,
                    "media": {
                        "encrypt_query_param": encrypt_param,
                        "aes_key": MEDIA_KEY_HEX,
                    },
                },
            }],
        }
        with self.lock:
            self.queue.append(message)

    def push_voice_text(self, peer, context_token, msg_id, text):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{"type": 3, "voice_item": {"text": text}}],
        }
        with self.lock:
            self.queue.append(message)

    def push_voice_media(self, peer, context_token, msg_id, encrypt_param="media-param-1"):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{
                "type": 3,
                "voice_item": {
                    "text": "",
                    "media": {
                        "encrypt_query_param": encrypt_param,
                        "aes_key": MEDIA_KEY_HEX,
                    },
                },
            }],
        }
        with self.lock:
            self.queue.append(message)

    def push_video(self, peer, context_token, msg_id, encrypt_param="media-param-1"):
        message = {
            "message_id": msg_id,
            "from_user_id": peer,
            "to_user_id": "",
            "message_type": 1,
            "context_token": context_token,
            "item_list": [{
                "type": 5,
                "video_item": {
                    "media": {
                        "encrypt_query_param": encrypt_param,
                        "aes_key": MEDIA_KEY_HEX,
                    },
                },
            }],
        }
        with self.lock:
            self.queue.append(message)

    def sent_texts(self):
        out = []
        with self.lock:
            records = list(self.sent)
        for record in records:
            msg = record.get("msg", {}) if isinstance(record, dict) else {}
            items = msg.get("item_list", [])
            text = ""
            if items and isinstance(items[0], dict):
                text = items[0].get("text_item", {}).get("text", "")
            out.append({
                "to": msg.get("to_user_id"),
                "contextToken": msg.get("context_token"),
                "messageType": msg.get("message_type"),
                "messageState": msg.get("message_state"),
                "text": text,
            })
        return out

    def wait_text(self, predicate, label, timeout=15.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            texts = self.sent_texts()
            if any(predicate(item) for item in texts):
                return texts
            time.sleep(0.05)
        raise RuntimeError(f"timeout waiting for {label}: {self.sent_texts()}")


def seed_weixin_account(side, server, account_id, project_id, base_url):
    db_path = os.path.join(server.home, "work.db" if side == "go" else "product.db")
    deadline = time.time() + 10
    while time.time() < deadline:
        try:
            conn = sqlite3.connect(db_path, timeout=5)
            conn.execute(
                "INSERT OR REPLACE INTO weixin_accounts(account_id,token,base_url,user_id,project_id,sync_buf,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?)",
                (
                    account_id,
                    "token-1",
                    base_url,
                    "user-1",
                    project_id,
                    "",
                    "2026-01-01T00:00:00Z",
                    "2026-01-01T00:00:00Z",
                ),
            )
            conn.commit()
            conn.close()
            return
        except sqlite3.Error:
            time.sleep(0.1)
    raise RuntimeError(f"{side} failed to seed weixin account")


def wait_until(condition, label, timeout=15.0):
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
    tmp = tempfile.mkdtemp(prefix="weixin-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="weixin-diff-catalog-")
    mock_llm = td.MockLlm()
    go_mock = MockWeixin()
    rust_mock = MockWeixin()

    def forward_to_go_mock(host, method, path, headers, body):
        url = go_mock.url + path
        request = urllib.request.Request(
            url,
            data=body if method not in ("GET", "HEAD") and body else None,
            method=method,
        )
        for key, value in headers.items():
            if key.lower() in ("host", "content-length", "connection", "accept-encoding"):
                continue
            request.add_header(key, value)
        try:
            with urllib.request.urlopen(request, timeout=10) as response:
                return response.status, dict(response.headers), response.read()
        except urllib.error.HTTPError as error:
            return error.code, dict(error.headers), error.read()

    proxy = proxy_mod.HttpsMockProxy(forward_to_go_mock)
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
        go = rd.Server("go", args.go_bin, proxy.go_env(), [go_mock.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "WORK_WEIXIN_API_BASE": rust_mock.url,
            "WORK_WEIXIN_CDN_BASE": rust_mock.url + "/c2c",
        }, [rust_mock.url], os.path.join(tmp, "rust.log"))
        go.base_paths.append(mock_llm.url)
        rust.base_paths.append(mock_llm.url)
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)
        seed_weixin_account("go", go, "bot@im.bot", go_project, go_mock.url)
        seed_weixin_account("rust", rust, "bot@im.bot", rust_project, rust_mock.url)

        configs = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, body = e2e.request(side, "PUT", "/channels/weixin", {
                "enabled": True,
                "defaultAgentId": "team",
                "defaultModelId": "openai/gpt-4o",
                "autoApprove": False,
            })
            if status != 200:
                raise RuntimeError(f"{side} weixin configure failed: {status} {body}")
            configs[side] = body
        e2e.compare("weixin.configure", configs["go"], configs["rust"])
        e2e.compare_call("weixin.status", "GET", "/channels/weixin/status", "/channels/weixin/status")

        def session_list(side):
            return e2e.request(side, "GET", "/sessions")[2]

        # 1. Plain text message.
        mock_llm.queue("go", [{"content": "hello weixin reply"}])
        mock_llm.queue("rust", [{"content": "hello weixin reply"}])
        go_mock.push_text("peer-1", "hello weixin", "ctx-1", "m1")
        rust_mock.push_text("peer-1", "hello weixin", "ctx-1", "m1")
        go_mock.wait_text(lambda f: f["text"] == "hello weixin reply", "go weixin reply")
        rust_mock.wait_text(lambda f: f["text"] == "hello weixin reply", "rust weixin reply")
        wait_until(lambda: any(
            s.get("content") == "hello weixin" and s.get("status") != "active"
            for s in session_list("go")
        ), "go weixin session")
        wait_until(lambda: any(
            s.get("content") == "hello weixin" and s.get("status") != "active"
            for s in session_list("rust")
        ), "rust weixin session")

        # 2. Follow-up turn with write tool (no approval) in the same session.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "call-write-1", "name": "write", "arguments": {"path": "weixin.txt", "content": "hi"}}]},
                {"content": "wrote file"},
            ])
        go_mock.push_text("peer-1", "write something", "ctx-2", "m2")
        rust_mock.push_text("peer-1", "write something", "ctx-2", "m2")
        go_mock.wait_text(lambda f: "wrote file" in f["text"], "go weixin write final")
        rust_mock.wait_text(lambda f: "wrote file" in f["text"], "rust weixin write final")
        wait_until(lambda: any(
            len(e2e.request("go", "GET", f"/sessions/{s['id']}/turns")[2]) >= 2
            for s in session_list("go") if s.get("content") == "hello weixin"
        ), "go weixin second turn")
        wait_until(lambda: any(
            len(e2e.request("rust", "GET", f"/sessions/{s['id']}/turns")[2]) >= 2
            for s in session_list("rust") if s.get("content") == "hello weixin"
        ), "rust weixin second turn")
        time.sleep(0.3)

        # 3. /project list & switch, then a new session in project 2.
        projects = {}
        for side in ("go", "rust"):
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": "WeixinTwo", "directory": "",
            })
            if status != 201:
                raise RuntimeError(f"{side} weixin second project failed: {status} {project}")
            projects[side] = project["id"]
        go_mock.push_text("peer-2", "/project", "ctx-4", "m4")
        rust_mock.push_text("peer-2", "/project", "ctx-4", "m4")
        go_mock.wait_text(lambda f: "选择项目" in f["text"], "go weixin project menu")
        rust_mock.wait_text(lambda f: "选择项目" in f["text"], "rust weixin project menu")
        go_mock.push_text("peer-2", "/project WeixinTwo", "ctx-5", "m5")
        rust_mock.push_text("peer-2", "/project WeixinTwo", "ctx-5", "m5")
        go_mock.wait_text(lambda f: "已切换到项目" in f["text"], "go weixin project switch")
        rust_mock.wait_text(lambda f: "已切换到项目" in f["text"], "rust weixin project switch")
        mock_llm.queue("go", [{"content": "project two reply"}])
        mock_llm.queue("rust", [{"content": "project two reply"}])
        go_mock.push_text("peer-2", "hello two", "ctx-6", "m6")
        rust_mock.push_text("peer-2", "hello two", "ctx-6", "m6")
        go_mock.wait_text(lambda f: f["text"] == "project two reply", "go weixin project two reply")
        rust_mock.wait_text(lambda f: f["text"] == "project two reply", "rust weixin project two reply")
        wait_until(lambda: any(
            s.get("projectId") == projects["go"] and s.get("status") != "active"
            for s in session_list("go")
        ), "go weixin project two session")
        wait_until(lambda: any(
            s.get("projectId") == projects["rust"] and s.get("status") != "active"
            for s in session_list("rust")
        ), "rust weixin project two session")

        # 4. LLM failure path.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"http_error": 500, "error": "boom"}] * 6)
        go_mock.push_text("peer-3", "please fail", "ctx-7", "m7")
        rust_mock.push_text("peer-3", "please fail", "ctx-7", "m7")
        go_mock.wait_text(lambda f: f["contextToken"] == "ctx-7" and f["text"] != "正在处理…", "go weixin failure final")
        rust_mock.wait_text(lambda f: f["contextToken"] == "ctx-7" and f["text"] != "正在处理…", "rust weixin failure final")
        wait_until(lambda: any(
            s.get("content") == "please fail" and s.get("status") == "failed"
            for s in session_list("go")
        ), "go weixin failure session")
        wait_until(lambda: any(
            s.get("content") == "please fail" and s.get("status") == "failed"
            for s in session_list("rust")
        ), "rust weixin failure session")
        time.sleep(0.3)

        # 5. Inbound encrypted image media from Weixin CDN -> saved path + vision attachment.
        mock_llm.queue("go", [{"content": "weixin image reply"}])
        mock_llm.queue("rust", [{"content": "weixin image reply"}])
        go_mock.push_image("peer-media", "ctx-img", 8001)
        rust_mock.push_image("peer-media", "ctx-img", 8001)
        go_mock.wait_text(lambda f: f["contextToken"] == "ctx-img" and f["text"] == "weixin image reply", "go weixin image reply")
        rust_mock.wait_text(lambda f: f["contextToken"] == "ctx-img" and f["text"] == "weixin image reply", "rust weixin image reply")
        wait_until(lambda: any(
            s.get("content", "").startswith("weixin media session") or "8001_image.jpg" in s.get("content", "")
            for s in session_list("go")
        ), "go weixin media session")
        wait_until(lambda: any(
            "8001_image.jpg" in s.get("content", "")
            for s in session_list("rust")
        ), "rust weixin media session")
        for side, server in (("go", go), ("rust", rust)):
            root = os.path.join(server.home, "data", "channels", "weixin")
            found = None
            deadline = time.time() + 10
            while time.time() < deadline:
                for dirpath, _, filenames in os.walk(root):
                    for filename in filenames:
                        if filename == "8001_image.jpg":
                            found = os.path.join(dirpath, filename)
                            break
                    if found:
                        break
                if found:
                    break
                time.sleep(0.1)
            if not found:
                raise RuntimeError(f"{side} weixin media file missing under {root}")
            with open(found, "rb") as handle:
                if handle.read() != MEDIA_PLAINTEXT:
                    raise RuntimeError(f"{side} weixin media plaintext mismatch")
        # 5b. Inbound encrypted file media and voice ASR text.
        mock_llm.queue("go", [{"content": "weixin file reply"}])
        mock_llm.queue("rust", [{"content": "weixin file reply"}])
        go_mock.push_file("peer-media", "ctx-file", 8002)
        rust_mock.push_file("peer-media", "ctx-file", 8002)
        go_mock.wait_text(lambda f: f["contextToken"] == "ctx-file" and f["text"] == "weixin file reply", "go weixin file reply")
        rust_mock.wait_text(lambda f: f["contextToken"] == "ctx-file" and f["text"] == "weixin file reply", "rust weixin file reply")
        for side, server in (("go", go), ("rust", rust)):
            root = os.path.join(server.home, "data", "channels", "weixin")
            found = None
            deadline = time.time() + 10
            while time.time() < deadline:
                for dirpath, _, filenames in os.walk(root):
                    for filename in filenames:
                        if filename == "8002_report.pdf":
                            found = os.path.join(dirpath, filename)
                            break
                    if found:
                        break
                if found:
                    break
                time.sleep(0.1)
            if not found:
                raise RuntimeError(f"{side} weixin file media missing under {root}")
            with open(found, "rb") as handle:
                if handle.read() != MEDIA_PLAINTEXT:
                    raise RuntimeError(f"{side} weixin file plaintext mismatch")
        def media_two_turns(side):
            for session in session_list(side):
                if "8001_image.jpg" in session.get("content", ""):
                    turns = e2e.request(side, "GET", f"/sessions/{session['id']}/turns")[2]
                    return len(turns) >= 2 and all(turn.get("status") != "running" for turn in turns)
            return False
        wait_until(lambda: media_two_turns("go"), "go weixin file session")
        wait_until(lambda: media_two_turns("rust"), "rust weixin file session")
        mock_llm.queue("go", [{"content": "weixin voice reply"}])
        mock_llm.queue("rust", [{"content": "weixin voice reply"}])
        go_mock.push_voice_text("peer-voice", "ctx-voice", 8003, "voice asr question")
        rust_mock.push_voice_text("peer-voice", "ctx-voice", 8003, "voice asr question")
        go_mock.wait_text(lambda f: f["contextToken"] == "ctx-voice" and f["text"] == "weixin voice reply", "go weixin voice reply")
        rust_mock.wait_text(lambda f: f["contextToken"] == "ctx-voice" and f["text"] == "weixin voice reply", "rust weixin voice reply")
        wait_until(lambda: any(
            s.get("content") == "voice asr question" and s.get("status") != "active"
            for s in session_list("go")
        ), "go weixin voice session")
        wait_until(lambda: any(
            s.get("content") == "voice asr question" and s.get("status") != "active"
            for s in session_list("rust")
        ), "rust weixin voice session")
        # 5c. Inbound voice media (no ASR text) and video media save to channel media.
        for label, pusher, peer, ctx, msg_id, suffix, reply in [
            ("voice-media", "push_voice_media", "peer-voice-media", "ctx-voice-media", 8004, "_voice.silk", "weixin voice media reply"),
            ("video", "push_video", "peer-video", "ctx-video", 8005, "_video.mp4", "weixin video reply"),
        ]:
            mock_llm.queue("go", [{"content": reply}])
            mock_llm.queue("rust", [{"content": reply}])
            getattr(go_mock, pusher)(peer, ctx, msg_id)
            getattr(rust_mock, pusher)(peer, ctx, msg_id)
            go_mock.wait_text(lambda f, ctx=ctx, reply=reply: f["contextToken"] == ctx and f["text"] == reply, f"go weixin {label} reply")
            rust_mock.wait_text(lambda f, ctx=ctx, reply=reply: f["contextToken"] == ctx and f["text"] == reply, f"rust weixin {label} reply")
            for side, server in (("go", go), ("rust", rust)):
                found = None
                deadline = time.time() + 10
                while time.time() < deadline:
                    root = os.path.join(server.home, "data", "channels", "weixin")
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
                    raise RuntimeError(f"{side} weixin {label} file missing")
                with open(found, "rb") as handle:
                    if handle.read() != MEDIA_PLAINTEXT:
                        raise RuntimeError(f"{side} weixin {label} plaintext mismatch")
        time.sleep(0.3)

        go_sessions = session_list("go")
        rust_sessions = session_list("rust")
        e2e.compare("weixin.sessions", go_sessions, rust_sessions)
        go_data = {}
        rust_data = {}
        for label, side, store in [("go", "go", go_data), ("rust", "rust", rust_data)]:
            for session in session_list(side):
                sid = session["id"]
                store[("turns", sid)] = e2e.request(side, "GET", f"/sessions/{sid}/turns")[2]
                store[("events", sid)] = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")[2]
        for idx, (g_sess, r_sess) in enumerate(zip(go_sessions, rust_sessions)):
            for key in ("turns", "events"):
                e2e.compare(
                    f"weixin.{key}.{idx}",
                    go_data[(key, g_sess["id"])],
                    rust_data[(key, r_sess["id"])],
                )
        def sent_normalized(side, mock):
            items = mock.sent_texts()
            for item in items:
                if isinstance(item.get("text"), str):
                    item["text"] = item["text"].replace("E2E-" + side, "E2E")
            return items
        e2e.compare("weixin.sent", sent_normalized("go", go_mock), sent_normalized("rust", rust_mock))
        go_bindings = e2e.request("go", "GET", "/channels/weixin/bindings")[2] or []
        rust_bindings = e2e.request("rust", "GET", "/channels/weixin/bindings")[2] or []
        e2e.compare(
            "weixin.bindings",
            sorted(go_bindings, key=lambda item: item.get("peerUserId", "")),
            sorted(rust_bindings, key=lambda item: item.get("peerUserId", "")),
        )
        # 5. QR login start/wait, account project update and logout.
        login_starts = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, body = e2e.request(side, "POST", "/channels/weixin/login/start", {
                "projectId": project,
            })
            if status != 200:
                raise RuntimeError(f"{side} weixin login start failed: {status} {body}")
            login_starts[side] = body
        e2e.compare(
            "weixin.login.start",
            {k: v for k, v in login_starts["go"].items() if k != "sessionKey"},
            {k: v for k, v in login_starts["rust"].items() if k != "sessionKey"},
        )
        waits = {}
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "POST", "/channels/weixin/login/wait", {
                "sessionKey": login_starts[side].get("sessionKey", ""),
                "timeoutMs": 5000,
            })
            if status != 200:
                raise RuntimeError(f"{side} weixin login wait failed: {status} {body}")
            waits[side] = body
        e2e.compare("weixin.login.wait", waits["go"], waits["rust"])
        e2e.compare_call("weixin.status.after_login", "GET", "/channels/weixin/status", "/channels/weixin/status")
        updated = {}
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "PUT", "/channels/weixin/accounts/login-bot_im.bot", {
                "projectId": "",
            })
            if status != 200:
                raise RuntimeError(f"{side} weixin account update failed: {status} {body}")
            updated[side] = body
        e2e.compare("weixin.account.update", updated["go"], updated["rust"])
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "POST", "/channels/weixin/logout", {
                "accountId": "login-bot_im.bot",
            })
            if status != 200:
                raise RuntimeError(f"{side} weixin logout failed: {status} {body}")
        e2e.compare_call("weixin.status.after_logout", "GET", "/channels/weixin/status", "/channels/weixin/status")
        e2e.compare_call("weixin.status.after", "GET", "/channels/weixin/status", "/channels/weixin/status")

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
        try:
            go_mock.server.shutdown()
            rust_mock.server.shutdown()
        except Exception:
            pass
        mock_llm.stop()
        proxy.stop()
        shutil.rmtree(proxy.tempdir, ignore_errors=True)
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
