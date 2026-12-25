#!/usr/bin/env python3
"""Minimal Danmo Work API used by the iOS client contract test."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sys

PROJECTS = [{"id": "p1", "name": "Demo", "directory": "/tmp/demo", "createdAt": "", "updatedAt": ""}]
SESSIONS = [{
    "id": "s1",
    "title": "修登录",
    "projectId": "p1",
    "content": "修登录",
    "status": "idle",
    "createdAt": "",
    "updatedAt": "",
}]
TURNS = []
TIMELINE = {
    "items": [
        {
            "id": "j_1",
            "cursor": "1",
            "sessionId": "s1",
            "runId": "r1",
            "turnId": "t1",
            "type": "user",
            "occurredAt": 1,
            "payload": {"content": "看看登录失败"},
        },
        {
            "id": "j_2",
            "cursor": "2",
            "sessionId": "s1",
            "runId": "r1",
            "turnId": "t1",
            "type": "assistant",
            "occurredAt": 2,
            "blocks": [{"key": "text", "type": "text", "text": "我先看日志。"}],
        },
    ],
    "page": {"hasOlder": False, "hasNewer": False},
    "syncCursor": "2",
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write("pc " + (fmt % args) + "\n")

    def _json(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/api/v1/projects":
            return self._json(200, PROJECTS)
        if path == "/api/v1/projects/p1/sessions":
            return self._json(200, SESSIONS)
        if path == "/api/v1/sessions/s1/turns":
            return self._json(200, TURNS)
        if path == "/api/v2/sessions/s1/timeline":
            return self._json(200, TIMELINE)
        self._json(404, {"error": "not found"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length) or b"{}")
        path = self.path.split("?", 1)[0]
        if path == "/api/v1/sessions":
            session = {
                "id": "s2",
                "title": body.get("title") or "新会话",
                "projectId": body.get("projectId") or "p1",
                "content": body.get("content") or "",
                "status": "idle",
                "createdAt": "",
                "updatedAt": "",
            }
            SESSIONS.insert(0, session)
            return self._json(200, session)
        if path == "/api/v1/sessions/s1/turns":
            TURNS.append({"id": "t2", "sessionId": "s1", "status": "running", "goal": body.get("userInput")})
            TIMELINE["items"].append({
                "id": "j_3",
                "cursor": "3",
                "sessionId": "s1",
                "runId": "r2",
                "turnId": "t2",
                "type": "user",
                "occurredAt": 3,
                "payload": {"content": body.get("userInput")},
            })
            return self._json(200, {"turnId": "t2"})
        if path == "/api/v1/approvals/ap1/decide":
            return self._json(200, {"status": "ok"})
        if path == "/api/v1/asks/ask1/resolve":
            return self._json(200, {"status": "ok"})
        self._json(404, {"error": "not found"})


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 7801
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
