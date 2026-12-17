#!/usr/bin/env python3
"""Go/Rust web_fetch, http_request and web_search runtime differential."""
import argparse
import http.server
import json
import os
import shutil
import socket
import sys
import tempfile
import threading
import time
import urllib.parse

import rest_differential as rd
import turn_differential as td

CRLF = chr(13) + chr(10)


class MockWeb:
    def __init__(self):
        self.requests = []
        self.lock = threading.Lock()

    def handle(self, method, target, headers, body):
        parsed = urllib.parse.urlsplit(target)
        path = parsed.path
        query = parsed.query
        with self.lock:
            self.requests.append({
                "method": method,
                "target": target,
                "path": path,
                "query": query,
                "headers": {
                    key: headers.get(key, "")
                    for key in ("user-agent", "x-test", "content-type", "accept")
                },
                "body": body.decode("utf-8", "replace"),
            })
        if path == "/ddg":
            html = """<!doctype html><html><body>
<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fone">First result</a><a class="result__snippet">First snippet text</a></div>
<div class="result"><a class="result__a" href="https://direct.example/two">Second <b>result</b></a><div class="result__snippet">Second <b>snippet</b></div></div>
</body></html>"""
            return 200, {"Content-Type": "text/html; charset=utf-8"}, html.encode()
        if path == "/searx" or path.startswith("/searx/"):
            return 200, {"Content-Type": "application/json"}, json.dumps({
                "results": [
                    {"title": "SearX First", "url": "https://searx.example/a", "content": "Snippet A"},
                    {"title": "SearX Second", "url": "https://searx.example/b", "content": "Snippet B"},
                ]
            }).encode()
        if path == "/html":
            html = """<!doctype html>
<html><head><title>Sample Article</title></head>
<body>
<nav>Navigation menu</nav>
<article>
<h1>Main Heading</h1>
<p>First paragraph with <strong>bold</strong> text and <a href="/x">a link</a>.</p>
<p>Second paragraph with more details for extraction.</p>
</article>
<footer>Footer text</footer>
</body></html>"""
            return 200, {"Content-Type": "text/html; charset=utf-8"}, html.encode()
        if path == "/body":
            html = """<!doctype html><html><head><title>Body Article</title></head>
<body><p>Body first paragraph.</p><p>Body second paragraph with details.</p></body></html>"""
            return 200, {"Content-Type": "text/html; charset=utf-8"}, html.encode()
        if path == "/spa":
            html = """<!doctype html><html><head><title>SPA Shell</title>
<script src="/a.js"></script><script src="/b.js"></script><script src="/c.js"></script>
</head><body><div id="root"></div></body></html>"""
            return 200, {"Content-Type": "text/html; charset=utf-8"}, html.encode()
        if path == "/text":
            return 200, {"Content-Type": "text/plain; charset=utf-8"}, ("line one\n" + "line two " * 20).encode()
        if path == "/image":
            return 200, {"Content-Type": "image/png"}, b"\x89PNG\r\n\x1a\n" + b"0" * 40
        if path == "/redirect":
            return 302, {"Location": "http://example.com:8080/echo?redirected=1"}, b""
        if path == "/redirect-loop":
            return 302, {"Location": "http://example.com:8080/redirect-loop"}, b""
        if path == "/missing":
            return 404, {"Content-Type": "text/plain"}, b"not found body"
        if path == "/echo" or path == "/api":
            payload = {
                "method": method,
                "path": parsed.path + (("?" + query) if query else ""),
                "headers": {
                    key: headers.get(key, "")
                    for key in ("user-agent", "x-test", "content-type", "accept")
                },
                "body": body.decode("utf-8", "replace"),
            }
            return 200, {"Content-Type": "application/json"}, json.dumps(
                payload, sort_keys=True, separators=(",", ":")
            ).encode()
        return 404, {"Content-Type": "text/plain"}, b"unknown"

    def __call__(self, host, method, path, headers, body):
        return self.handle(method, path, headers, body)


class HttpProxy:
    def __init__(self, handler):
        self.handler = handler
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(64)
        self.port = self.sock.getsockname()[1]
        self.url = f"http://127.0.0.1:{self.port}"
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
        conn.settimeout(15)
        try:
            data = b""
            while b"\r\n\r\n" not in data:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                data += chunk
            head, rest = data.split(b"\r\n\r\n", 1)
            lines = head.decode("utf-8", "replace").split(CRLF)
            first = lines[0].split()
            if len(first) < 2:
                return
            method, target = first[0], first[1]
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    key, value = line.split(":", 1)
                    headers[key.strip().lower()] = value.strip()
            if method == "CONNECT":
                conn.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                return
            length = int(headers.get("content-length", "0") or 0)
            body = rest
            while len(body) < length:
                chunk = conn.recv(length - len(body))
                if not chunk:
                    break
                body += chunk
            body = body[:length]
            parsed = urllib.parse.urlsplit(target)
            if not parsed.scheme:
                host = headers.get("host", "")
                path = target
            else:
                host = parsed.netloc
                path = target
            status, out_headers, out_body = self.handler(host, method, path, headers, body)
            reasons = {
                200: "OK", 201: "Created", 302: "Found", 400: "Bad Request",
                404: "Not Found", 429: "Too Many Requests", 500: "Internal Server Error",
                503: "Service Unavailable",
            }
            out_headers = dict(out_headers)
            out_headers.setdefault("Content-Length", str(len(out_body)))
            out_headers["Connection"] = "close"
            response_lines = [f"HTTP/1.1 {status} {reasons.get(status, 'OK')}"]
            for key, value in out_headers.items():
                response_lines.append(f"{key}: {value}")
            conn.sendall((CRLF.join(response_lines) + CRLF + CRLF).encode() + out_body)
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def stop_proxy(self):
        self.stop = True
        try:
            self.sock.close()
        except Exception:
            pass


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, label, go_value, rust_value):
        if go_value == rust_value:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}")
            print("  go  :", json.dumps(go_value, ensure_ascii=False, sort_keys=True)[:6000])
            print("  rust:", json.dumps(rust_value, ensure_ascii=False, sort_keys=True)[:6000])
            print("  diff:", describe_diff(go_value, rust_value))

    def truth(self, label, condition, detail=""):
        if condition:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failed.append(label)
            print(f"FAIL {label}: {detail}")


def describe_diff(go_value, rust_value, path="$"):
    if type(go_value) is not type(rust_value):
        return f"{path}: type go={type(go_value).__name__} rust={type(rust_value).__name__}"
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
            for index, (left, right) in enumerate(zip(go_value, rust_value)):
                if left != right:
                    return describe_diff(left, right, f"{path}[{index}]") + f" (len go={len(go_value)} rust={len(rust_value)})"
            return f"{path}: len go={len(go_value)} rust={len(rust_value)} go_tail={json.dumps(go_value[len(rust_value):], ensure_ascii=False)[:1200]} rust_tail={json.dumps(rust_value[len(go_value):], ensure_ascii=False)[:1200]}"
        for index, (left, right) in enumerate(zip(go_value, rust_value)):
            if left != right:
                return describe_diff(left, right, f"{path}[{index}]")
    elif go_value != rust_value:
        return f"{path}: go={json.dumps(go_value, ensure_ascii=False)[:700]} rust={json.dumps(rust_value, ensure_ascii=False)[:700]}"
    return "equal"


def normalize_tool_events(server, session_id):
    status, payload, _ = server.request("GET", f"/sessions/{session_id}/events/poll?since=0")
    if status != 200:
        raise RuntimeError(f"events poll failed: {status}")
    events = json.loads(payload.decode("utf-8"))
    normalized = rd.normalize(events, server.base_paths)
    out = []
    for item in normalized:
        if not isinstance(item, dict):
            continue
        if isinstance(item.get("sessionId"), str):
            item["sessionId"] = "<sid>"
        if isinstance(item.get("turnId"), str):
            item["turnId"] = "<turn>"
        if isinstance(item.get("createdAt"), str):
            item["createdAt"] = "<time>"
        event_type = item.get("type") or ""
        if "tool" not in str(event_type):
            continue
        out.append(item)
    return out


def completed_outputs(events):
    outputs = {}
    for event in events:
        payload = event.get("payload") if isinstance(event, dict) else None
        if not isinstance(payload, dict):
            continue
        call_id = payload.get("callId")
        if not call_id:
            continue
        if payload.get("status") == "completed" or "output" in payload or "error" in payload:
            outputs[call_id] = {
                "name": payload.get("name"),
                "output": payload.get("output"),
                "status": payload.get("status"),
                "error": payload.get("error"),
            }
    return outputs


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="web-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="web-diff-catalog-")
    mock = td.MockLlm()
    mock_web = MockWeb()
    proxy = HttpProxy(mock_web)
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
                },
            }, handle)
        common_env = {"WORK_AUTO_APPROVE": "true"}
        rust_env = dict(common_env)
        rust_env.update({
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        })
        go = rd.Server("go", args.go_bin, common_env, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, rust_env, [], os.path.join(tmp, "rust.log"))
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)
        checker = Checker()

        search_config = {
            "provider": "duckduckgo",
            "baseUrl": "http://example.com:8080/ddg",
            "proxy": proxy.url,
            "userAgent": "ParityUA/1.0",
            "timeoutMs": 15000,
            "maxResults": 5,
            "htmlFallback": True,
        }
        gs, gn, _ = e2e.request("go", "PUT", "/search/config", search_config)
        rs, rn, _ = e2e.request("rust", "PUT", "/search/config", search_config)
        checker.check("web.search_config", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        agent_body = {
            "id": "web-agent", "name": "Web Agent", "description": "Web tools parity",
            "persona": "web", "mode": "primary", "systemPrompt": "Use web tools.",
            "steps": 40, "skillIds": [],
            "tools": [
                {"toolId": "web_fetch", "riskLevel": "low"},
                {"toolId": "http_request", "riskLevel": "medium"},
                {"toolId": "web_search", "riskLevel": "low"},
            ],
            "mcpServers": [], "knowledgeIds": [], "canDelegate": False,
        }
        gs, gn, _ = e2e.request("go", "POST", "/agents", agent_body)
        rs, rn, _ = e2e.request("rust", "POST", "/agents", agent_body)
        checker.check("web.agent.create", {"status": gs, "body": gn}, {"status": rs, "body": rn})
        gs, gn, _ = e2e.request("go", "GET", "/agents/web-agent")
        rs, rn, _ = e2e.request("rust", "GET", "/agents/web-agent")
        checker.check("web.agent.get", {"status": gs, "body": gn}, {"status": rs, "body": rn})

        calls = [
            ("search-1", "web_search", {"query": "rust parity", "max_results": 3}),
            ("search-2", "web_search", {"q": "alias query", "max_results": 2}),
            ("fetch-1", "web_fetch", {"url": "http://example.com:8080/html"}),
            ("fetch-2", "web_fetch", {"url": "http://example.com:8080/echo?x=1&y=two"}),
            ("fetch-3", "web_fetch", {"url": "http://example.com:8080/redirect"}),
            ("fetch-4", "web_fetch", {"url": "http://example.com:8080/text", "max_chars": 20}),
            ("fetch-5", "web_fetch", {"url": "http://example.com:8080/spa"}),
            ("fetch-6", "web_fetch", {"url": "http://example.com:8080/image"}),
            ("fetch-7", "web_fetch", {"url": "http://example.com:8080/html", "render": "always"}),
            ("fetch-8", "web_fetch", {"url": "ftp://example.com/file"}),
            ("fetch-9", "web_fetch", {"url": "http://127.0.0.1:1234/private"}),
            ("fetch-10", "web_fetch", {"url": "http://example.com:8080/body"}),
            ("http-1", "http_request", {
                "method": "GET", "url": "http://example.com:8080/echo?api=1",
                "headers": {"X-Test": "yes", "Content-Type": "application/json"},
                "max_chars": 500,
            }),
            ("http-2", "http_request", {
                "method": "POST", "url": "http://example.com:8080/echo",
                "headers": {"X-Test": "post", "Content-Type": "text/plain"},
                "body": "hello body",
            }),
            ("http-3", "http_request", {
                "method": "DELETE", "url": "http://example.com:8080/echo?del=1",
            }),
            ("http-4", "http_request", {
                "method": "GET", "url": "http://example.com:8080/echo", "body": "not allowed",
            }),
            ("http-5", "http_request", {
                "method": "TRACE", "url": "http://example.com:8080/echo",
            }),
            ("http-6", "http_request", {
                "method": "GET", "url": "http://example.com:8080/echo",
                "headers": {"X-Test": 1},
            }),
            ("http-7", "http_request", {
                "method": "GET", "url": "http://example.com:8080/image",
            }),
            ("http-8", "http_request", {
                "method": "GET", "url": "http://example.com:8080/missing",
            }),
            ("http-9", "http_request", {
                "method": "GET", "url": "http://example.com:8080/redirect",
            }),
            ("http-10", "http_request", {
                "method": "GET", "url": "http://example.com:8080/redirect-loop",
            }),
        ]
        responses = []
        for call_id, name, arguments in calls:
            responses.append({"tool_calls": [{"id": call_id, "name": name, "arguments": arguments}]})
        responses.append({"content": "web tools done"})

        for side, project in (("go", go_project), ("rust", rust_project)):
            mock.queue(side, responses)
            status, _, raw = e2e.request(side, "POST", "/sessions", {
                "content": "run web tools",
                "agentId": "web-agent",
                "projectId": project,
                "modelId": "openai/gpt-4o",
                "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session create failed: {status} {raw}")
            session_id = raw["id"]
            e2e.wait_turn_done(side, session_id, 1, timeout=120.0)
            if side == "go":
                go_sid = session_id
            else:
                rust_sid = session_id

        go_events = normalize_tool_events(go, go_sid)
        rust_events = normalize_tool_events(rust, rust_sid)
        checker.check("web.tool_events", go_events, rust_events)
        checker.check(
            "web.tool_event_call_ids",
            sorted({e["payload"].get("callId") for e in go_events if isinstance(e.get("payload"), dict)}),
            sorted({e["payload"].get("callId") for e in rust_events if isinstance(e.get("payload"), dict)}),
        )
        go_outputs = completed_outputs(go_events)
        rust_outputs = completed_outputs(rust_events)
        for call_id, name, _ in calls:
            checker.check(f"web.{call_id}.{name}", go_outputs.get(call_id), rust_outputs.get(call_id))
        # Ensure the proxy actually served requests and saw searches.
        with mock_web.lock:
            paths = [item["path"] for item in mock_web.requests]
        checker.truth("web.requests.search", "/ddg" in paths, f"paths={sorted(set(paths))}")
        checker.truth("web.requests.redirect", "/echo" in paths, f"paths={sorted(set(paths))}")

        # Second turn: SearXNG JSON provider with configured base URL.
        search_config.update({
            "provider": "searxng",
            "baseUrl": "http://example.com:8080/searx",
            "maxResults": 3,
        })
        gs, gn, _ = e2e.request("go", "PUT", "/search/config", search_config)
        rs, rn, _ = e2e.request("rust", "PUT", "/search/config", search_config)
        checker.check("web.searx_config", {"status": gs, "body": gn}, {"status": rs, "body": rn})
        searx_responses = [
            {"tool_calls": [{"id": "searx-1", "name": "web_search", "arguments": {"query": "searx query", "max_results": 2}}]},
            {"content": "searx done"},
        ]
        for side, project in (("go", go_project), ("rust", rust_project)):
            mock.queue(side, searx_responses)
            status, _, raw = e2e.request(side, "POST", "/sessions", {
                "content": "search with searx",
                "agentId": "web-agent",
                "projectId": project,
                "modelId": "openai/gpt-4o",
                "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} searx session failed: {status} {raw}")
            sid = raw["id"]
            e2e.wait_turn_done(side, sid, 1, timeout=60.0)
            if side == "go":
                go_searx_sid = sid
            else:
                rust_searx_sid = sid
        go_searx_events = normalize_tool_events(go, go_searx_sid)
        rust_searx_events = normalize_tool_events(rust, rust_searx_sid)
        checker.check("web.searx_events", go_searx_events, rust_searx_events)
        go_searx_out = completed_outputs(go_searx_events).get("searx-1")
        rust_searx_out = completed_outputs(rust_searx_events).get("searx-1")
        checker.check("web.searx_result", go_searx_out, rust_searx_out)

        print("\n== SUMMARY ==")
        print(f"passed={checker.passed} failed={len(checker.failed)}")
        if checker.failed:
            print("failed checks:", ", ".join(checker.failed))
        return 0 if not checker.failed else 1
    finally:
        proxy.stop_proxy()
        if go:
            go.stop()
        if rust:
            rust.stop()
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
