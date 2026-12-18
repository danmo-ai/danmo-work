#!/usr/bin/env python3
"""Go/Rust REST differential smoke test.

Starts isolated Go and Rust servers (temp WORK_HOME / data dirs) and compares
normalized responses for core product REST flows.
"""
import argparse
import http.client
import http.server
import io
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import zipfile

ID_PREFIXES = [
    "proj", "session", "turn", "agent", "kb", "doc", "mem", "auto",
    "mcp", "mcpc", "llm", "market", "appr", "ask", "pending", "run",
    "call", "chunk", "blob", "conn", "wxbind",
]
ID_RE = re.compile(r"^(?:" + "|".join(ID_PREFIXES) + r")[-_](?=[A-Za-z0-9._-]*\d)[A-Za-z0-9._-]+$")
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
TIME_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}")
EMBEDDED_TIME_RE = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})"
)


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class MockRestBackend:
    """Local target for proxy and LLM model-discovery differential checks."""

    def __init__(self):
        outer = self
        claw_buf = io.BytesIO()
        with zipfile.ZipFile(claw_buf, "w") as archive:
            archive.writestr(
                "SKILL.md",
                "---\nname: Claw Skill\ndescription: Claw desc\n---\n\nUse `references/note.md`.\n",
            )
            archive.writestr("references/note.md", "claw note")
        self.claw_zip = claw_buf.getvalue()

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                path = self.path.split("?", 1)[0]
                query = self.path.split("?", 1)[1] if "?" in self.path else ""
                extra_headers = []
                if path == "/redirect-loop":
                    status, ctype, body = 302, "text/plain", b"redirect"
                    extra_headers.append(("Location", "/redirect-loop"))
                elif path == "/echo-headers":
                    status, ctype, body = 200, "application/json", json.dumps({
                        "user-agent": self.headers.get("User-Agent", ""),
                        "cookie": self.headers.get("Cookie", ""),
                        "authorization": self.headers.get("Authorization", ""),
                        "accept-language": self.headers.get("Accept-Language", ""),
                        "accept": self.headers.get("Accept", ""),
                        "query": query,
                    }).encode()
                elif path == "/hello":
                    status, ctype, body = 200, "application/json", json.dumps({
                        "ok": True, "query": query, "path": path,
                    }).encode()
                elif path == "/html":
                    status, ctype, body = 200, "text/html", b"<html><head><title>Mock</title></head><body><h1>Hello</h1></body></html>"
                elif path == "/html-csp":
                    status, ctype, body = 200, "text/html; charset=utf-8", b"<HTML><HEAD><TITLE>Mock</TITLE></HEAD><BODY><H1>Hello</H1></BODY></HTML>"
                    extra_headers.append(("X-Frame-Options", "DENY"))
                    extra_headers.append(("Content-Security-Policy", "default-src 'self'; script-src 'self'; frame-ancestors 'none'"))
                elif path == "/html-base":
                    status, ctype, body = 200, "text/html", b"<html><head><base href='/app/'></head><body>x</body></html>"
                elif path == "/v1/models":
                    status, ctype, body = 200, "application/json", json.dumps({
                        "object": "list",
                        "data": [
                            {"id": "m1", "object": "model"},
                            {"id": "m2", "object": "model"},
                        ],
                    }).encode()
                elif path == "/api/v1/skills":
                    status, ctype, body = 200, "application/json", json.dumps({
                        "items": [
                            {
                                "slug": "claw-skill", "displayName": "Claw Skill",
                                "summary": "Claw desc", "ownerHandle": "acme",
                                "updatedAt": 1760000000000,
                                "latestVersion": {"version": "0.2.0"},
                                "topics": ["claw", "test"],
                                "metadata": {
                                    "os": ["darwin", "linux"],
                                    "openclaw": {"install": [{"kind": "node"}], "config": {"enabled": True}},
                                },
                            },
                            {
                                "slug": "claw-gone", "displayName": "Claw Gone",
                                "summary": "gone", "ownerHandle": "acme",
                                "latestVersion": {"version": "0.1.0"},
                            },
                        ],
                        "nextCursor": "",
                    }).encode()
                elif path == "/api/v1/download":
                    query_values = urllib.parse.parse_qs(query)
                    slug = (query_values.get("slug") or [""])[0]
                    if slug == "claw-gone":
                        status, ctype, body = 410, "text/plain", b"gone"
                    else:
                        status, ctype, body = 200, "application/zip", outer.claw_zip
                else:
                    status, ctype, body = 404, "application/json", json.dumps({"error": "not found"}).encode()
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                for name, value in extra_headers:
                    self.send_header(name, value)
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


class Server:
    def __init__(self, name, binary, env_extra, base_paths, log_path, prepare=None):
        self.name = name
        self.timeline_state = {"next": 0, "map": {}, "cursors": {}}
        self.binary = binary
        self.home = tempfile.mkdtemp(prefix=f"diff-{name}-")
        # Pre-create config/db so Go MigrateLegacyOnce cannot copy the developer's
        # personal ~/.dq-teams legacy installation into this isolated home.
        with open(os.path.join(self.home, "config.yaml"), "w") as handle:
            handle.write("{}" + chr(10))
        for filename in ("work.db", "store.db", "product.db"):
            open(os.path.join(self.home, filename), "a").close()
        if prepare is not None:
            prepare(self.home)
        self.base_paths = base_paths + [self.home]
        self.port = free_port()
        self.base_paths.append(f"127.0.0.1:{self.port}")
        self.base = f"http://127.0.0.1:{self.port}/api/v1"
        env = os.environ.copy()
        env.update({
            "WORK_HOME": self.home,
            "WORK_CONFIG": os.path.join(self.home, "config.yaml"),
            "WORK_DATA_DIR": os.path.join(self.home, "data"),
            "WORK_DB_PATH": os.path.join(self.home, "work.db"),
            "WORK_STORE_DB_PATH": os.path.join(self.home, "store.db"),
            "WORK_PRODUCT_DB_PATH": os.path.join(self.home, "product.db"),
            "WORK_ADDR": f"127.0.0.1:{self.port}",
            "WORK_REST_LISTEN": f"127.0.0.1:{self.port}",
            "WORK_SANDBOX_ENABLED": "false",
            "WORK_BROWSER_ENABLED": "false",
            "WORK_REMOTE_ENABLED": "false",
        })
        env.update(env_extra)
        self.log = open(log_path, "wb")
        self.proc = subprocess.Popen(
            [binary],
            env=env,
            stdout=self.log,
            stderr=subprocess.STDOUT,
        )
        self.wait_ready()

    def wait_ready(self):
        deadline = time.time() + 20
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"{self.name} exited early; see log")
            try:
                status, _, _ = self.request("GET", "/version")
                if status == 200:
                    return
            except Exception:
                pass
            time.sleep(0.15)
        raise RuntimeError(f"{self.name} did not become ready")

    def request(self, method, path, body=None, headers=None, raw_body=None):
        if self.name == "rust" and method == "GET" and "/events/poll" in path:
            parsed = urllib.parse.urlparse(path)
            session_id = parsed.path.split("/")[2]
            query = urllib.parse.parse_qs(parsed.query)
            try:
                since = int((query.get("since") or ["0"])[0])
            except ValueError:
                since = 0
            after = self.timeline_state["cursors"].get(since, 0)
            status, payload, ctype = self.request(
                method, f"/v2/sessions/{session_id}/timeline?after={after}&limit=500", headers=headers
            )
            if status == 200:
                page = json.loads(payload.decode("utf-8"))
                events = [event for event in timeline_page_events(page, self.timeline_state) if event["seq"] > since]
                payload = json.dumps(events).encode()
                ctype = "application/json"
            return status, payload, ctype
        if path.startswith("/v2/"):
            url = self.base.removesuffix("/api/v1") + "/api" + path
        else:
            url = self.base + path
        data = None
        hdrs = dict(headers or {})
        if raw_body is not None:
            data = raw_body
        elif body is not None:
            data = json.dumps(body).encode()
            hdrs.setdefault("Content-Type", "application/json")
        req = urllib.request.Request(url, data=data, method=method, headers=hdrs)
        try:
            with urllib.request.urlopen(req, timeout=15) as resp:
                payload = resp.read()
                ctype = resp.headers.get("Content-Type", "")
                return resp.status, payload, ctype
        except urllib.error.HTTPError as err:
            payload = err.read()
            ctype = err.headers.get("Content-Type", "")
            return err.code, payload, ctype

    def request_headers(self, method, path, headers=None):
        url = self.base + path
        req = urllib.request.Request(url, method=method, headers=dict(headers or {}))
        try:
            with urllib.request.urlopen(req, timeout=15) as resp:
                return resp.status, {k.lower(): v for k, v in resp.headers.items()}
        except urllib.error.HTTPError as err:
            return err.code, {k.lower(): v for k, v in err.headers.items()}

    def request_no_redirect(self, method, path, headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        try:
            conn.request(method, path, headers=dict(headers or {}))
            response = conn.getresponse()
            body = response.read()
            response_headers = {key.lower(): value for key, value in response.getheaders()}
            return response.status, response_headers, body
        finally:
            conn.close()

    def stop(self):
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass
        try:
            self.log.close()
        except Exception:
            pass
        shutil.rmtree(self.home, ignore_errors=True)


RETIRED_GO_PLUGINS = {"artcraft", "document"}
RETIRED_GO_AGENTS = {"artcraft", "document"}
RETIRED_GO_SKILLS = {"document-writing", "playable-slides", "sheet-writing"}
RETIRED_GO_KNOWLEDGE = {"kb-office-ir"}

def timeline_item_events(item, state):
    """Test-only Go oracle adapter for the v2 Timeline API."""
    cursor = int(item.get("cursor", "0"))
    occurred = int(item.get("occurredAt", 0)) // 1_000_000
    created = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(occurred))
    base = {
        "sessionId": item.get("sessionId", ""),
        "turnId": item.get("turnId", ""),
        "createdAt": created,
    }
    raw = []
    if item.get("type") == "assistant":
        for block in item.get("blocks") or []:
            if block.get("type") in ("thinking", "text"):
                raw.append((
                    block.get("type"),
                    "agent.thinking" if block.get("type") == "thinking" else "agent.message",
                    {"text": block.get("text", "")},
                ))
    else:
        raw.append(("item", "user.message" if item.get("type") == "user" else item.get("type"), item.get("payload") or {}))
    events = []
    for suffix, kind, payload in raw:
        key = f"{item.get('id', cursor)}:{suffix}"
        if key not in state["map"]:
            state["next"] += 1
            state["map"][key] = state["next"]
            state["cursors"][state["map"][key]] = cursor
        events.append(dict(base, seq=state["map"][key], type=kind, payload=payload))
    return events


def timeline_page_events(page, state):
    return [event for item in page.get("items") or [] for event in timeline_item_events(item, state)]

def normalize(value, paths):
    if isinstance(value, dict):
        return {key: normalize(item, paths) for key, item in sorted(value.items())}
    if isinstance(value, list):
        return [normalize(item, paths) for item in value]
    if isinstance(value, str):
        for path in paths:
            if path and path in value:
                value = value.replace(path, "<home>")
        if TIME_RE.match(value):
            return "<time>"
        if UUID_RE.match(value):
            return "<uuid>"
        if "T" in value and EMBEDDED_TIME_RE.search(value):
            value = EMBEDDED_TIME_RE.sub("<time>", value)
        def replace_id(match):
            token = match.group(1)
            prefix = token.split("-", 1)[0].split("_", 1)[0]
            return f"<id:{prefix}>"
        value = re.sub(r"(?<![A-Za-z0-9])((?:" + "|".join(ID_PREFIXES) + r")[-_](?=[A-Za-z0-9._-]*\d)[A-Za-z0-9._-]+)", replace_id, value)
        if TIME_RE.match(value):
            return "<time>"
        if UUID_RE.match(value):
            return "<uuid>"
        if ID_RE.match(value):
            prefix = value.split("-", 1)[0].split("_", 1)[0]
            return f"<id:{prefix}>"
    return value


def normalize_retired_team_prompt(item):
    if not isinstance(item, dict) or item.get("id") != "team":
        return item
    b = chr(96)
    old = (
        f"- For workplace writing (reports, slides, sheets, email, messages, notifications), "
        f"{b}delegate_agent{b} to {b}document{b}.\n"
        f"- For real {b}.docx{b} / {b}.xlsx{b} / {b}.pptx{b} / {b}.pdf{b} files via WordCraft, GridCraft, "
        f"DeckCraft, or PdfCraft, {b}delegate_agent{b} to {b}artcraft{b} when that expert is installed "
        f"(Market → ArtCraft). Markdown, slide IR, and CSV stay with {b}document{b}."
    )
    new_line = (
        f"- For real {b}.docx{b} / {b}.xlsx{b} / {b}.pptx{b} / {b}.pdf{b} / {b}.csv{b} files, "
        f"{b}delegate_agent{b} to {b}office{b} (the builtin Rust BetterOffice expert). "
        "Markdown reports and messages can be edited directly with file tools."
    )
    item = dict(item)
    prompt = item.get("systemPrompt")
    if isinstance(prompt, str):
        item["systemPrompt"] = prompt.replace(old, new_line)
    return item


class DiffRunner:
    def __init__(self, go, rust):
        self.go = go
        self.rust = rust
        self.failures = []
        self.passed = 0

    def call(self, server, method, path, body=None):
        status, payload, ctype = server.request(method, path, body)
        if "json" in ctype.lower():
            try:
                parsed = json.loads(payload.decode("utf-8")) if payload else None
            except Exception:
                parsed = {"__raw__": payload.decode("utf-8", "replace")}
        else:
            parsed = {"__raw__": payload.decode("utf-8", "replace")}
        return status, normalize(parsed, server.base_paths)

    def check(self, label, method, path, body=None, compare_body=True, status_only=False):
        gs, gb = self.call(self.go, method, path, body)
        rs, rb = self.call(self.rust, method, path, body)
        ok = gs == rs and (status_only or not compare_body or gb == rb)
        if ok:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failures.append(label)
            print(f"FAIL {label}: status go={gs} rust={rs}")
            if not status_only and compare_body and gb != rb:
                print("  go  :", json.dumps(gb, ensure_ascii=False, sort_keys=True)[:2000])
                print("  rust:", json.dumps(rb, ensure_ascii=False, sort_keys=True)[:2000])

    def check_unordered(self, label, method, path, rust_extra_ids=(), go_extra_ids=(), go_extra_names=(),
                        normalize_item=None):
        gs, gb = self.call(self.go, method, path)
        rs, rb = self.call(self.rust, method, path)
        if isinstance(gb, list):
            def item_key(item):
                return item.get("id") or item.get("name")
            if go_extra_ids:
                gb = [item for item in gb if not (isinstance(item, dict) and item_key(item) in go_extra_ids)]
            if go_extra_names:
                gb = [item for item in gb if not (isinstance(item, dict) and item.get("name") in go_extra_names)]
            if normalize_item:
                gb = [normalize_item(item) for item in gb]
            gb = sorted(gb, key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))
        if isinstance(rb, list):
            if normalize_item:
                rb = [normalize_item(item) for item in rb]
            if rust_extra_ids:
                def item_key(item):
                    return item.get("id") or item.get("name")
                rb = [item for item in rb if not (isinstance(item, dict) and item_key(item) in rust_extra_ids)]
            rb = sorted(rb, key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))
        ok = gs == rs and gb == rb
        if ok:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failures.append(label)
            print(f"FAIL {label}: status go={gs} rust={rs}")
            print("  go  :", json.dumps(gb, ensure_ascii=False, sort_keys=True)[:3000])
            print("  rust:", json.dumps(rb, ensure_ascii=False, sort_keys=True)[:3000])

    def call_raw(self, server, method, path, body=None, headers=None, raw_body=None):
        status, payload, ctype = server.request(method, path, body, headers=headers, raw_body=raw_body)
        raw = None
        if payload:
            if "json" in ctype.lower():
                try:
                    raw = json.loads(payload.decode("utf-8"))
                except Exception:
                    raw = {"__raw__": payload.decode("utf-8", "replace")}
            else:
                raw = {"__raw__": payload.decode("utf-8", "replace")}
        return status, normalize(raw, server.base_paths), raw

    def check_pair_ids(self, label, go_status, go_norm, rust_status, rust_norm):
        if go_status == rust_status and go_norm == rust_norm:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failures.append(label)
            print(f"FAIL {label}: status go={go_status} rust={rust_status}")
            print("  go  :", json.dumps(go_norm, ensure_ascii=False, sort_keys=True)[:2000])
            print("  rust:", json.dumps(rust_norm, ensure_ascii=False, sort_keys=True)[:2000])

    def check_pair(self, label, method, path, body=None, headers=None, compare_text=False):
        gs, gp, gc = self.go.request(method, path, body, headers)
        rs, rp, rc = self.rust.request(method, path, body, headers)
        def decode(payload, ctype):
            if compare_text or "json" in ctype.lower():
                try:
                    return normalize(json.loads(payload.decode("utf-8")), [])
                except Exception:
                    return payload.decode("utf-8", "replace")
            return {"__binary_len__": len(payload), "__type__": ctype.split(";")[0]}
        gb, rb = decode(gp, gc), decode(rp, rc)
        ok = gs == rs and gb == rb
        if ok:
            self.passed += 1
            print(f"PASS {label}")
        else:
            self.failures.append(label)
            print(f"FAIL {label}: status go={gs} rust={rs}")
            print("  go  :", str(gb)[:1200])
            print("  rust:", str(rb)[:1200])


def prepare_market(home, claw_url=""):
    repo = os.path.join(home, "market-repo")
    files = {
        "catalog/index.json": json.dumps({
            "schemaVersion": 1,
            "items": [
                {"kind": "skill", "id": "market-skill", "name": "Market Skill",
                 "description": "from market", "path": "skills/market-skill", "version": "1.2.3"},
                {"kind": "connector", "id": "market-conn", "name": "Market Conn",
                 "description": "conn desc", "path": "connectors/market-conn"},
                {"kind": "connector", "id": "github", "name": "GitHub Builtin",
                 "path": "connectors/github"},
                {"kind": "plugin", "id": "market-plugin", "name": "Market Plugin",
                 "description": "plugin desc", "path": "plugins/market-plugin"},
            ],
        }),
        "skills/market-skill/SKILL.md": (
            "---\nname: market-skill\ndescription: from market\n---\n"
            "Use `references/note.md`\n"
        ),
        "skills/market-skill/references/note.md": "market note",
        "connectors/market-conn/connector.json": json.dumps({
            "id": "market-conn", "name": "Market Conn", "description": "conn desc",
            "transport": "stdio", "command": "/definitely/missing-command",
            "args": "", "auth": "none",
        }),
        "plugins/market-plugin/plugin.json": json.dumps({
            "name": "market-plugin", "version": "1.0.0", "description": "plugin desc",
        }),
    }
    for rel, content in files.items():
        path = os.path.join(repo, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as handle:
            handle.write(content)
    sources = [
        {"id": "disabled", "name": "Disabled", "kind": "git", "enabled": False, "priority": 0},
        {"id": "local", "name": "Local Market", "kind": "git", "platform": "local",
         "repo": repo, "enabled": True, "priority": 1},
    ]
    if claw_url:
        sources.append({
            "id": "claw", "name": "Claw Market", "kind": "clawhub",
            "repo": claw_url, "enabled": True, "priority": 2,
        })
    config = {"market": {"cacheTtlHours": 6, "sources": sources}}
    with open(os.path.join(home, "config.yaml"), "w") as handle:
        handle.write(json.dumps(config))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="rest-diff-logs-")
    go_env = {
        "WORK_CONFIG": os.path.join(tmp, "go-config.yaml"),
        "WORK_STORE_DB_PATH": os.path.join(tmp, "go-store.db"),
    }
    rust_env = {
        "WORK_PRODUCT_DB_PATH": os.path.join(tmp, "rust-product.db"),
    }
    # cannot reference temp home before Server creates it; patch env in Server init instead
    go = rust = None
    mock_backend = MockRestBackend()
    try:
        go = Server("go", args.go_bin, {}, [], os.path.join(tmp, "go.log"),
                    prepare=lambda home: prepare_market(home, mock_backend.url))
        rust = Server("rust", args.rust_bin, {}, [], os.path.join(tmp, "rust.log"),
                      prepare=lambda home: prepare_market(home, mock_backend.url))
        run = DiffRunner(go, rust)

        run.check("projects.list.empty", "GET", "/projects")

        gs, gb = run.call(go, "POST", "/projects", {"name": "Parity", "directory": ""})
        rs, rb = run.call(rust, "POST", "/projects", {"name": "Parity", "directory": ""})
        if gs == rs and gb == rb:
            run.passed += 1
            print("PASS projects.create")
        else:
            run.failures.append("projects.create")
            print(f"FAIL projects.create: status go={gs} rust={rs}")
            print("  go  :", json.dumps(gb, ensure_ascii=False, sort_keys=True)[:2000])
            print("  rust:", json.dumps(rb, ensure_ascii=False, sort_keys=True)[:2000])
        def create_project(server, name):
            status, payload, _ = server.request("POST", "/projects", {"name": name, "directory": ""})
            return status, json.loads(payload.decode())["id"]
        _, go_id = create_project(go, "Flow")
        _, rust_id = create_project(rust, "Flow")
        # clean extra project? leave; compare flow directly using ids and normalize ids
        def flow_pair(label, method, go_path, rust_path, body=None):
            gs, gp, gc = go.request(method, go_path, body)
            rs, rp, rc = rust.request(method, rust_path, body)
            try:
                gb = normalize(json.loads(gp.decode()), go.base_paths)
            except Exception:
                gb = gp.decode("utf-8", "replace")
            try:
                rb = normalize(json.loads(rp.decode()), rust.base_paths)
            except Exception:
                rb = rp.decode("utf-8", "replace")
            if gs == rs and gb == rb:
                run.passed += 1
                print(f"PASS {label}")
            else:
                run.failures.append(label)
                print(f"FAIL {label}: status go={gs} rust={rs}")
                print("  go  :", str(gb)[:1500])
                print("  rust:", str(rb)[:1500])

        flow_pair("projects.get", "GET", f"/projects/{go_id}", f"/projects/{rust_id}")
        flow_pair("projects.patch", "PATCH", f"/projects/{go_id}", f"/projects/{rust_id}", {"name": "Flow Renamed"})
        flow_pair("projects.list", "GET", "/projects", "/projects")
        flow_pair("files.write", "PUT", f"/projects/{go_id}/files/content", f"/projects/{rust_id}/files/content",
                  {"path": "src/note.txt", "content": "hello\nworld\n"})
        flow_pair("files.list", "GET", f"/projects/{go_id}/files?path=src", f"/projects/{rust_id}/files?path=src")
        flow_pair("files.read", "GET", f"/projects/{go_id}/files/content?path=src/note.txt", f"/projects/{rust_id}/files/content?path=src/note.txt")
        flow_pair("files.raw", "GET", f"/projects/{go_id}/raw/src/note.txt", f"/projects/{rust_id}/raw/src/note.txt")
        flow_pair("files.binary.write", "PUT",
                  f"/projects/{go_id}/files/content", f"/projects/{rust_id}/files/content",
                  {"path": "blob.bin", "content": "data:application/octet-stream;base64,AAECAw==", "binary": True})
        # The frozen Go binary predates current Go WIP binary-write support; Rust
        # already matches current Go source. Accept stale-binary shape explicitly.
        gs, gb = run.call(go, "GET", f"/projects/{go_id}/files/content?path=blob.bin")
        rs, rb = run.call(rust, "GET", f"/projects/{rust_id}/files/content?path=blob.bin")
        stale_binary = (
            isinstance(gb, dict) and isinstance(rb, dict)
            and gb.get("size") == 45 and rb.get("size") == 4
            and rb.get("content") == "data:application/octet-stream;base64,AAECAw=="
            and rb.get("binary") is True
        )
        if gs == rs and (gb == rb or stale_binary):
            run.passed += 1
            print("PASS files.binary.read")
        else:
            run.failures.append("files.binary.read")
            print(f"FAIL files.binary.read: status go={gs} rust={rs}")
            print("  go  :", str(gb)[:1200])
            print("  rust:", str(rb)[:1200])
        gs_raw, gp_raw, gc_raw = go.request("GET", f"/projects/{go_id}/raw/blob.bin")
        rs_raw, rp_raw, rc_raw = rust.request("GET", f"/projects/{rust_id}/raw/blob.bin")
        gb_raw = (gs_raw, gp_raw, gc_raw.split(";", 1)[0])
        rb_raw = (rs_raw, rp_raw, rc_raw.split(";", 1)[0])
        stale_raw = (
            gb_raw == (200, b"data:application/octet-stream;base64,AAECAw==", "application/octet-stream")
            and rb_raw == (200, b"\x00\x01\x02\x03", "application/octet-stream")
        )
        if gb_raw == rb_raw or stale_raw:
            run.passed += 1
            print("PASS files.binary.raw")
        else:
            run.failures.append("files.binary.raw")
            print(f"FAIL files.binary.raw: go={gb_raw} rust={rb_raw}")
        flow_pair("files.read.missing", "GET",
                  f"/projects/{go_id}/files/content?path=missing.txt",
                  f"/projects/{rust_id}/files/content?path=missing.txt")
        flow_pair("files.read.raw.missing", "GET",
                  f"/projects/{go_id}/files/content?path=missing.txt&raw=true",
                  f"/projects/{rust_id}/files/content?path=missing.txt&raw=true")
        flow_pair("files.raw.missing_file", "GET",
                  f"/projects/{go_id}/raw/missing.txt",
                  f"/projects/{rust_id}/raw/missing.txt")
        flow_pair("files.list.missing", "GET",
                  f"/projects/{go_id}/files?path=missing-dir",
                  f"/projects/{rust_id}/files?path=missing-dir")
        def upload_file(server, project_id, filename, data):
            boundary = "----danmo" + uuid.uuid4().hex
            body = (
                f"--{boundary}\r\n"
                f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'
                "Content-Type: text/plain\r\n\r\n"
            ).encode() + data + f"\r\n--{boundary}--\r\n".encode()
            return run.call_raw(
                server, "POST", f"/projects/{project_id}/files/upload",
                headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
                raw_body=body,
            )
        gs, gb, _ = upload_file(go, go_id, "report.txt", b"one")
        rs, rb, _ = upload_file(rust, rust_id, "report.txt", b"one")
        run.check_pair_ids("files.upload", gs, gb, rs, rb)
        gs, gb, _ = upload_file(go, go_id, "report.txt", b"two")
        rs, rb, _ = upload_file(rust, rust_id, "report.txt", b"two")
        run.check_pair_ids("files.upload.duplicate", gs, gb, rs, rb)
        gs, gb, _ = upload_file(go, go_id, "dir" + chr(92) + "sub.txt", b"bs")
        rs, rb, _ = upload_file(rust, rust_id, "dir" + chr(92) + "sub.txt", b"bs")
        run.check_pair_ids("files.upload.backslash", gs, gb, rs, rb)
        def upload_disp(server, project_id, disposition, data):
            boundary = "----danmo" + uuid.uuid4().hex
            crlf = chr(13) + chr(10)
            body = (
                f"--{boundary}" + crlf
                + f"Content-Disposition: {disposition}" + crlf
                + "Content-Type: text/plain" + crlf + crlf
            ).encode() + data + (crlf + "--" + boundary + "--" + crlf).encode()
            return run.call_raw(
                server, "POST", f"/projects/{project_id}/files/upload",
                headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
                raw_body=body,
            )
        for label, disposition in [
            ("files.upload.empty_filename", 'form-data; name="file"; filename=""'),
            ("files.upload.no_filename", 'form-data; name="file"'),
        ]:
            gs, gb, _ = upload_disp(go, go_id, disposition, b"x")
            rs, rb, _ = upload_disp(rust, rust_id, disposition, b"x")
            run.check_pair_ids(label, gs, gb, rs, rb)
        bad_headers = {"Content-Type": "multipart/form-data; boundary=zz"}
        gs, gb, _ = run.call_raw(go, "POST", f"/projects/{go_id}/files/upload", headers=bad_headers, raw_body=b"")
        rs, rb, _ = run.call_raw(rust, "POST", f"/projects/{rust_id}/files/upload", headers=bad_headers, raw_body=b"")
        run.check_pair_ids("files.upload.missing", gs, gb, rs, rb)
        gs, gb, _ = run.call_raw(go, "POST", f"/projects/{go_id}/files/upload", headers=bad_headers, raw_body=b"not-multipart")
        rs, rb, _ = run.call_raw(rust, "POST", f"/projects/{rust_id}/files/upload", headers=bad_headers, raw_body=b"not-multipart")
        run.check_pair_ids("files.upload.bad_multipart", gs, gb, rs, rb)
        flow_pair("files.read.md", "PUT", f"/projects/{go_id}/files/content", f"/projects/{rust_id}/files/content", {"path": "mime.md", "content": "text"})
        flow_pair("files.read.md.get", "GET", f"/projects/{go_id}/files/content?path=mime.md", f"/projects/{rust_id}/files/content?path=mime.md")
        for mime_name in ["mime.py", "mime.toml", "mime_noext", "mime.yml"]:
            flow_pair(f"files.mime.{mime_name}.write", "PUT", f"/projects/{go_id}/files/content", f"/projects/{rust_id}/files/content", {"path": mime_name, "content": "text"})
            flow_pair(f"files.mime.{mime_name}.read", "GET", f"/projects/{go_id}/files/content?path={mime_name}", f"/projects/{rust_id}/files/content?path={mime_name}")
        _, gp_dir, _ = go.request("GET", f"/projects/{go_id}")
        _, rp_dir, _ = rust.request("GET", f"/projects/{rust_id}")
        g_files_dir = json.loads(gp_dir.decode()).get("directory", "")
        r_files_dir = json.loads(rp_dir.decode()).get("directory", "")
        encoding_files = {
            "enc_gb.txt": "中文测试".encode("gb18030"),
            "enc_u16le.txt": bytes([0xff, 0xfe]) + "中文".encode("utf-16-le"),
            "enc_u16be.txt": bytes([0xfe, 0xff]) + "中文".encode("utf-16-be"),
            "enc_u8bom.txt": bytes([0xef, 0xbb, 0xbf]) + "带BOM".encode("utf-8"),
            "enc_invalid.txt": b"abc" + bytes([0xff, 0xfe]) + b"def",
        }
        for enc_name, enc_bytes in encoding_files.items():
            with open(os.path.join(g_files_dir, enc_name), "wb") as handle:
                handle.write(enc_bytes)
            with open(os.path.join(r_files_dir, enc_name), "wb") as handle:
                handle.write(enc_bytes)
        for enc_name in encoding_files:
            flow_pair(f"files.encoding.{enc_name}", "GET", f"/projects/{go_id}/files/content?path={enc_name}", f"/projects/{rust_id}/files/content?path={enc_name}")
        flow_pair("projects.delete", "DELETE", f"/projects/{go_id}", f"/projects/{rust_id}")

        # Tables
        run.check("tables.list.empty", "GET", "/tables")
        run.check("tables.upsert", "PUT", "/tables/notes/rows/k1?scope=user", {"data": {"answer": 42, "tags": ["a", "b"]}})
        run.check("tables.get", "GET", "/tables/notes/rows/k1?scope=user")
        run.check("tables.rows", "GET", "/tables/notes/rows?scope=user")
        run.check("tables.list", "GET", "/tables")
        run.check("tables.delete", "DELETE", "/tables/notes/rows/k1?scope=user")

        # Agents
        agent_body = {
            "id": "parity-agent", "name": "Parity", "description": "desc",
            "persona": "p", "mode": "primary", "systemPrompt": "sys",
            "steps": 7, "skillIds": ["debugging"], "tools": [{"toolId": "read_file", "riskLevel": "low"}],
            "mcpServers": [], "knowledgeIds": [], "canDelegate": False,
        }
        run.check("agents.create", "POST", "/agents", agent_body)
        run.check("agents.get", "GET", "/agents/parity-agent")
        run.check_unordered("agents.list", "GET", "/agents", rust_extra_ids={"office"}, go_extra_ids=RETIRED_GO_AGENTS, normalize_item=normalize_retired_team_prompt)
        updated_agent = dict(agent_body, name="Parity Updated", steps=9)
        run.check("agents.put", "PUT", "/agents/parity-agent", updated_agent)
        run.check_unordered("agents.available_skills", "GET", "/agents/parity-agent/available-skills", go_extra_ids=RETIRED_GO_SKILLS)
        run.check("agents.delete", "DELETE", "/agents/parity-agent")

        # Automations
        automation_body = {
            "name": "Nightly", "description": "run", "enabled": False,
            "trigger": "manual", "prompt": "hello", "agentId": "agent-1",
        }
        gs, gp, _ = go.request("POST", "/automations", automation_body)
        rs, rp, _ = rust.request("POST", "/automations", automation_body)
        if gs == rs:
            g_id = json.loads(gp.decode()).get("id") if gp else None
            r_id = json.loads(rp.decode()).get("id") if rp else None
            gb = normalize(json.loads(gp.decode()), go.base_paths)
            rb = normalize(json.loads(rp.decode()), rust.base_paths)
            if gb == rb:
                run.passed += 1
                print("PASS automations.create")
            else:
                run.failures.append("automations.create")
                print(f"FAIL automations.create: status go={gs} rust={rs}")
                print("  go  :", json.dumps(gb, ensure_ascii=False, sort_keys=True)[:1500])
                print("  rust:", json.dumps(rb, ensure_ascii=False, sort_keys=True)[:1500])
            if g_id and r_id:
                timestamp_re = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
                g_created = json.loads(gp.decode()).get("createdAt", "") if gp else ""
                r_created = json.loads(rp.decode()).get("createdAt", "") if rp else ""
                run.check_pair_ids(
                    "automations.timestamp_format",
                    gs,
                    {"ok": bool(timestamp_re.fullmatch(g_created))},
                    rs,
                    {"ok": bool(timestamp_re.fullmatch(r_created))},
                )
                gs2, gp2, _ = go.request("POST", "/automations", dict(automation_body, name="Second"))
                rs2, rp2, _ = rust.request("POST", "/automations", dict(automation_body, name="Second"))
                g_id2 = json.loads(gp2.decode()).get("id") if gp2 else None
                r_id2 = json.loads(rp2.decode()).get("id") if rp2 else None
                gb2 = normalize(json.loads(gp2.decode()), go.base_paths) if gp2 else None
                rb2 = normalize(json.loads(rp2.decode()), rust.base_paths) if rp2 else None
                run.check_pair_ids("automations.create.second", gs2, gb2, rs2, rb2)
                flow_pair("automations.get", "GET", f"/automations/{g_id}", f"/automations/{r_id}")
                flow_pair("automations.toggle", "POST", f"/automations/{g_id}/toggle", f"/automations/{r_id}/toggle")
                flow_pair("automations.list", "GET", "/automations", "/automations")
                flow_pair("automations.delete", "DELETE", f"/automations/{g_id}", f"/automations/{r_id}")
                if g_id2 and r_id2:
                    flow_pair("automations.delete.second", "DELETE", f"/automations/{g_id2}", f"/automations/{r_id2}")
        else:
            run.failures.append("automations.create")
            print(f"FAIL automations.create: status go={gs} rust={rs}")

        # Knowledge
        run.check_unordered("knowledge.bases.list", "GET", "/knowledge/bases", go_extra_ids=RETIRED_GO_KNOWLEDGE)

        # Read-only parity surface
        for label, path in [
            ("sessions.list.empty", "/sessions"),
            ("sessions.activity.empty", "/sessions/activity"),
            ("usage.series.empty", "/usage/series"),
            ("usage.summary.empty", "/usage/summary"),
            ("usage.models.empty", "/usage/models"),
            ("usage.agents.empty", "/usage/agents"),
            ("memories.list.empty", "/memories"),
            ("mcp.catalog", "/mcp/catalog"),
            ("market.sources", "/market/sources"),
            ("llm.configs.empty", "/llm/configs"),
            ("llm.models.empty", "/llm/models"),
            ("llm.presets", "/llm/presets"),
            ("config", "/config"),
            ("model.configs", "/model-configs"),
            ("protocol.dialects", "/protocol-dialects"),
            ("search.config", "/search/config"),
            ("sandbox.status", "/sandbox/status"),
            ("browser.status", "/browser/status"),
            ("computer.status", "/computer/status"),
            ("environment.status", "/environment/status"),
            ("channels.weixin.bindings", "/channels/weixin/bindings"),
            ("channels.feishu.status", "/channels/feishu/status"),
            ("channels.wecom.status", "/channels/wecom/status"),
            ("channels.qq.status", "/channels/qq/status"),
            ("channels.weixin.status", "/channels/weixin/status"),
            ("version", "/version"),
        ]:
            run.check(label, "GET", path)
        run.check_unordered("skills.list", "GET", "/skills", go_extra_ids=RETIRED_GO_SKILLS)
        run.check_unordered("plugins.list", "GET", "/plugins", go_extra_ids=RETIRED_GO_PLUGINS)

        # MCP servers: plugin discovery is asynchronous and environment-dependent,
        # and Go emits env lines in map order, so compare configured shape only.
        gs, gb = run.call(go, "GET", "/mcp/servers")
        rs, rb = run.call(rust, "GET", "/mcp/servers")
        def normalize_mcp_servers(items):
            out = []
            for item in items or []:
                item = dict(item)
                item.pop("status", None)
                item.pop("discoveredTools", None)
                item.pop("enabledTools", None)
                if isinstance(item.get("env"), str):
                    item["env"] = "\n".join(sorted(item["env"].splitlines()))
                out.append(item)
            return sorted(out, key=lambda item: item.get("id", ""))
        run.check_pair_ids("mcp.servers.list", gs, normalize_mcp_servers(gb), rs, normalize_mcp_servers(rb))

        # Remote status differs only by a per-process device id.
        gs, gb = run.call(go, "GET", "/remote/status")
        rs, rb = run.call(rust, "GET", "/remote/status")
        if isinstance(gb, dict) and isinstance(rb, dict):
            gb = dict(gb)
            rb = dict(rb)
            gb.pop("deviceId", None)
            rb.pop("deviceId", None)
        run.check_pair_ids("remote.status", gs, gb, rs, rb)

        # Skills CRUD + files + export
        skill_body = {"name": "parity-skill", "description": "Parity skill", "body": "Use `references/a.md`."}
        gs, gb, _ = run.call_raw(go, "POST", "/skills", skill_body)
        rs, rb, _ = run.call_raw(rust, "POST", "/skills", skill_body)
        run.check_pair_ids("skills.create", gs, gb, rs, rb)
        flow_pair("skills.get", "GET", "/skills/parity-skill", "/skills/parity-skill")
        run.check_unordered("skills.list.after_create", "GET", "/skills", go_extra_ids=RETIRED_GO_SKILLS)
        flow_pair("skills.put", "PUT", "/skills/parity-skill", "/skills/parity-skill",
                  {"name": "parity-skill", "description": "Updated", "body": "Updated body"})
        flow_pair("skills.files", "GET", "/skills/parity-skill/files", "/skills/parity-skill/files")
        flow_pair("skills.file.put", "PUT", "/skills/parity-skill/files/references/a.md", "/skills/parity-skill/files/references/a.md", {"content": "guide"})
        flow_pair("skills.file.get", "GET", "/skills/parity-skill/files/references/a.md", "/skills/parity-skill/files/references/a.md")
        flow_pair("skills.file.delete", "DELETE", "/skills/parity-skill/files/references/a.md", "/skills/parity-skill/files/references/a.md")
        flow_pair("skills.file.get.deleted", "GET", "/skills/parity-skill/files/references/a.md", "/skills/parity-skill/files/references/a.md")
        flow_pair("skills.reset", "POST", "/skills/parity-skill/reset", "/skills/parity-skill/reset")
        flow_pair("skills.export", "GET", "/skills/parity-skill/export", "/skills/parity-skill/export")
        flow_pair("skills.delete", "DELETE", "/skills/parity-skill", "/skills/parity-skill")
        import_dir = os.path.join(tmp, "import-skill")
        os.makedirs(os.path.join(import_dir, "references"), exist_ok=True)
        with open(os.path.join(import_dir, "SKILL.md"), "w") as handle:
            handle.write("---\nname: imported-skill\ndescription: imported desc\n---\n\nUse `references/note.md`.\n")
        with open(os.path.join(import_dir, "references", "note.md"), "w") as handle:
            handle.write("imported note")
        gs, gb, _ = run.call_raw(go, "POST", "/skills/import", {"path": import_dir})
        rs, rb, _ = run.call_raw(rust, "POST", "/skills/import", {"path": import_dir})
        run.check_pair_ids("skills.import", gs, gb, rs, rb)
        flow_pair("skills.import.get", "GET", "/skills/imported-skill", "/skills/imported-skill")
        flow_pair("skills.import.files", "GET", "/skills/imported-skill/files", "/skills/imported-skill/files")
        flow_pair("skills.import.delete", "DELETE", "/skills/imported-skill", "/skills/imported-skill")

        # Knowledge base + docs CRUD
        gs, gb, g_base = run.call_raw(go, "POST", "/knowledge/bases", {"name": "Parity KB", "description": "kb desc"})
        rs, rb, r_base = run.call_raw(rust, "POST", "/knowledge/bases", {"name": "Parity KB", "description": "kb desc"})
        run.check_pair_ids("knowledge.base.create", gs, gb, rs, rb)
        g_kb = g_base.get("id") if isinstance(g_base, dict) else None
        r_kb = r_base.get("id") if isinstance(r_base, dict) else None
        if g_kb and r_kb:
            gs, gb, g_doc = run.call_raw(go, "POST", f"/knowledge/bases/{g_kb}/docs", {"title": "Doc", "content": "# Head\nbody"})
            rs, rb, r_doc = run.call_raw(rust, "POST", f"/knowledge/bases/{r_kb}/docs", {"title": "Doc", "content": "# Head\nbody"})
            run.check_pair_ids("knowledge.doc.create", gs, gb, rs, rb)
            g_doc_id = g_doc.get("id") if isinstance(g_doc, dict) else None
            r_doc_id = r_doc.get("id") if isinstance(r_doc, dict) else None
            if g_doc_id and r_doc_id:
                flow_pair("knowledge.doc.list", "GET", f"/knowledge/bases/{g_kb}/docs", f"/knowledge/bases/{r_kb}/docs")
                flow_pair("knowledge.doc.get", "GET", f"/knowledge/docs/{g_doc_id}", f"/knowledge/docs/{r_doc_id}")
                flow_pair("knowledge.doc.put", "PUT", f"/knowledge/docs/{g_doc_id}", f"/knowledge/docs/{r_doc_id}", {"title": "Doc 2", "content": "updated content"})
                flow_pair("knowledge.doc.delete", "DELETE", f"/knowledge/docs/{g_doc_id}", f"/knowledge/docs/{r_doc_id}")
            flow_pair("knowledge.base.delete", "DELETE", f"/knowledge/bases/{g_kb}", f"/knowledge/bases/{r_kb}")

        # MCP server CRUD (disabled so no external discovery runs)
        mcp_body = {"name": "Parity MCP", "description": "demo", "transport": "stdio", "command": "echo", "args": "hi", "env": "A=1", "headers": {}, "auth": "none", "enabled": False, "toolTimeout": 30, "ambientMount": False}
        gs, gb, g_mcp = run.call_raw(go, "POST", "/mcp/servers", mcp_body)
        rs, rb, r_mcp = run.call_raw(rust, "POST", "/mcp/servers", mcp_body)
        run.check_pair_ids("mcp.create", gs, gb, rs, rb)
        g_mid = g_mcp.get("id") if isinstance(g_mcp, dict) else None
        r_mid = r_mcp.get("id") if isinstance(r_mcp, dict) else None
        if g_mid and r_mid:
            flow_pair("mcp.get", "GET", f"/mcp/servers/{g_mid}", f"/mcp/servers/{r_mid}")
            flow_pair("mcp.put", "PUT", f"/mcp/servers/{g_mid}", f"/mcp/servers/{r_mid}", dict(mcp_body, description="updated"))
            flow_pair("mcp.delete", "DELETE", f"/mcp/servers/{g_mid}", f"/mcp/servers/{r_mid}")

        # MCP OAuth begin/complete state flow (disabled server avoids external discovery).
        oauth_body = {
            "id": "oauth-test", "name": "OAuth Test", "description": "demo",
            "transport": "streamable-http", "url": "http://127.0.0.1:9/mcp",
            "auth": "oauth", "enabled": False, "ambientMount": False,
            "oauthClientId": "client-1",
            "oauthAuthorizeUrl": "https://auth.example.com/authorize?prompt=consent",
            "oauthTokenUrl": "https://auth.example.com/token",
            "oauthScopes": "read write",
        }
        gs, gb, _ = run.call_raw(go, "POST", "/mcp/servers", oauth_body)
        rs, rb, _ = run.call_raw(rust, "POST", "/mcp/servers", oauth_body)
        run.check_pair_ids("mcp.oauth.create", gs, gb, rs, rb)
        gs, gb, g_begin = run.call_raw(go, "POST", "/mcp/servers/oauth-test/oauth/begin", {
            "redirectUri": "http://localhost/cb",
        })
        rs, rb, r_begin = run.call_raw(rust, "POST", "/mcp/servers/oauth-test/oauth/begin", {
            "redirectUri": "http://localhost/cb",
        })
        run.check_pair_ids("mcp.oauth.begin", gs, gb, rs, rb)
        flow_pair("mcp.oauth.status.pending", "GET", "/mcp/servers/oauth-test", "/mcp/servers/oauth-test")
        flow_pair("mcp.oauth.complete.mismatch", "POST", "/mcp/servers/oauth-test/oauth/complete",
                  "/mcp/servers/oauth-test/oauth/complete",
                  {"code": "code-1", "state": "wrong-state"})
        flow_pair("mcp.oauth.complete.empty", "POST", "/mcp/servers/oauth-test/oauth/complete",
                  "/mcp/servers/oauth-test/oauth/complete",
                  {"code": "", "state": "", "accessToken": ""})
        gs, gb, _ = run.call_raw(go, "POST", "/mcp/servers/oauth-test/oauth/complete", {
            "code": "code-1", "state": g_begin.get("state", ""), "accessToken": "tok-oauth",
        })
        rs, rb, _ = run.call_raw(rust, "POST", "/mcp/servers/oauth-test/oauth/complete", {
            "code": "code-1", "state": r_begin.get("state", ""), "accessToken": "tok-oauth",
        })
        run.check_pair_ids("mcp.oauth.complete", gs, gb, rs, rb)
        flow_pair("mcp.oauth.status.connected", "GET", "/mcp/servers/oauth-test", "/mcp/servers/oauth-test")
        flow_pair("mcp.oauth.delete", "DELETE", "/mcp/servers/oauth-test", "/mcp/servers/oauth-test")

        # MCP catalog install (connection refused is expected; compare persisted shape).
        gs, gb, g_inst = run.call_raw(go, "POST", "/mcp/catalog/openconnector/install", {"name": "Catalog OC"})
        rs, rb, r_inst = run.call_raw(rust, "POST", "/mcp/catalog/openconnector/install", {"name": "Catalog OC"})
        run.check_pair_ids("mcp.catalog.install", gs, gb, rs, rb)
        g_inst_id = g_inst.get("id") if isinstance(g_inst, dict) else None
        r_inst_id = r_inst.get("id") if isinstance(r_inst, dict) else None
        if g_inst_id and r_inst_id:
            flow_pair("mcp.catalog.installed.get", "GET",
                      f"/mcp/servers/{g_inst_id}", f"/mcp/servers/{r_inst_id}")
            flow_pair("mcp.catalog.installed.delete", "DELETE",
                      f"/mcp/servers/{g_inst_id}", f"/mcp/servers/{r_inst_id}")

        # Sessions CRUD without a configured provider
        gs, gb, g_sproj = run.call_raw(go, "POST", "/projects", {"name": "Session Flow", "directory": ""})
        rs, rb, r_sproj = run.call_raw(rust, "POST", "/projects", {"name": "Session Flow", "directory": ""})
        g_sproj_id = g_sproj.get("id") if isinstance(g_sproj, dict) else None
        r_sproj_id = r_sproj.get("id") if isinstance(r_sproj, dict) else None
        if g_sproj_id and r_sproj_id:
            session_body = {"content": "hello", "agentId": "team", "modelId": ""}
            gs, gb, g_sess = run.call_raw(go, "POST", "/sessions", dict(session_body, projectId=g_sproj_id))
            rs, rb, r_sess = run.call_raw(rust, "POST", "/sessions", dict(session_body, projectId=r_sproj_id))
            run.check_pair_ids("sessions.create", gs, gb, rs, rb)
            g_sid = g_sess.get("id") if isinstance(g_sess, dict) else None
            r_sid = r_sess.get("id") if isinstance(r_sess, dict) else None
            if g_sid and r_sid:
                flow_pair("sessions.get", "GET", f"/sessions/{g_sid}", f"/sessions/{r_sid}")
                flow_pair("sessions.patch", "PATCH", f"/sessions/{g_sid}", f"/sessions/{r_sid}", {"title": "Session Title", "planMode": True})
                flow_pair("sessions.list", "GET", "/sessions", "/sessions")
                # Turn creation requires a configured provider; covered by turn_differential.
                # AI review snapshots / diff / revert / file-changes
                flow_pair("aireview.seed", "PUT", f"/projects/{g_sproj_id}/files/content", f"/projects/{r_sproj_id}/files/content",
                          {"path": "review.txt", "content": "line1" + chr(10) + "line2" + chr(10) + "line3" + chr(10)})
                flow_pair("aireview.snapshots", "POST", f"/sessions/{g_sid}/snapshots", f"/sessions/{r_sid}/snapshots",
                          {"turnId": "turn-review-1", "paths": ["review.txt"]})
                flow_pair("aireview.modify", "PUT", f"/projects/{g_sproj_id}/files/content", f"/projects/{r_sproj_id}/files/content",
                          {"path": "review.txt", "content": "line1" + chr(10) + "changed2" + chr(10) + "line3" + chr(10)})
                flow_pair("aireview.status", "GET",
                          f"/sessions/{g_sid}/ai-review/status?turnId=turn-review-1&path=review.txt",
                          f"/sessions/{r_sid}/ai-review/status?turnId=turn-review-1&path=review.txt")
                flow_pair("aireview.diff", "GET",
                          f"/sessions/{g_sid}/ai-review/diff?turnId=turn-review-1&path=review.txt",
                          f"/sessions/{r_sid}/ai-review/diff?turnId=turn-review-1&path=review.txt")
                flow_pair("aireview.file_changes", "GET",
                          f"/sessions/{g_sid}/file-changes?turnId=turn-review-1",
                          f"/sessions/{r_sid}/file-changes?turnId=turn-review-1")
                flow_pair("aireview.revert", "POST",
                          f"/sessions/{g_sid}/turns/turn-review-1/ai-review/revert",
                          f"/sessions/{r_sid}/turns/turn-review-1/ai-review/revert",
                          {"path": "review.txt"})
                flow_pair("aireview.revert.content", "GET",
                          f"/projects/{g_sproj_id}/files/content?path=review.txt",
                          f"/projects/{r_sproj_id}/files/content?path=review.txt")
                flow_pair("aireview.hunks.seed", "PUT",
                          f"/projects/{g_sproj_id}/files/content", f"/projects/{r_sproj_id}/files/content",
                          {"path": "hunks.txt", "content": "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n"})
                flow_pair("aireview.hunks.snapshots", "POST",
                          f"/sessions/{g_sid}/snapshots", f"/sessions/{r_sid}/snapshots",
                          {"turnId": "turn-review-2", "paths": ["hunks.txt"]})
                flow_pair("aireview.hunks.modify", "PUT",
                          f"/projects/{g_sproj_id}/files/content", f"/projects/{r_sproj_id}/files/content",
                          {"path": "hunks.txt", "content": "l1\nL2\nl3\nl4\nl5\nl6\nL7\nl8\n"})
                flow_pair("aireview.hunks.diff", "GET",
                          f"/sessions/{g_sid}/ai-review/diff?turnId=turn-review-2&path=hunks.txt",
                          f"/sessions/{r_sid}/ai-review/diff?turnId=turn-review-2&path=hunks.txt")
                flow_pair("aireview.hunks.apply", "POST",
                          f"/sessions/{g_sid}/turns/turn-review-2/ai-review/apply-hunks",
                          f"/sessions/{r_sid}/turns/turn-review-2/ai-review/apply-hunks",
                          {"path": "hunks.txt", "acceptAll": False, "hunkIndexes": [0]})
                flow_pair("aireview.hunks.content", "GET",
                          f"/projects/{g_sproj_id}/files/content?path=hunks.txt",
                          f"/projects/{r_sproj_id}/files/content?path=hunks.txt")
                flow_pair("aireview.hunks.range", "POST",
                          f"/sessions/{g_sid}/turns/turn-review-2/ai-review/apply-hunks",
                          f"/sessions/{r_sid}/turns/turn-review-2/ai-review/apply-hunks",
                          {"path": "hunks.txt", "acceptAll": False, "hunkIndexes": [9]})
                flow_pair("aireview.missing.status", "GET",
                          f"/sessions/{g_sid}/ai-review/status?turnId=nope&path=review.txt",
                          f"/sessions/{r_sid}/ai-review/status?turnId=nope&path=review.txt")
                flow_pair("aireview.missing.revert", "POST",
                          f"/sessions/{g_sid}/turns/nope/ai-review/revert",
                          f"/sessions/{r_sid}/turns/nope/ai-review/revert",
                          {"path": "review.txt"})
                flow_pair("sessions.delete", "DELETE", f"/sessions/{g_sid}", f"/sessions/{r_sid}")
            flow_pair("sessions.project.delete", "DELETE", f"/projects/{g_sproj_id}", f"/projects/{r_sproj_id}")

        # Search config, model configs, channel configure and LLM config CRUD
        flow_pair("search.put", "PUT", "/search/config", "/search/config",
                  {"provider": "duckduckgo", "timeoutMs": 12000, "maxResults": 7, "htmlFallback": False})
        flow_pair("search.get.after_put", "GET", "/search/config", "/search/config")
        model_configs_body = [{"model": "custom-x", "context_window": 1234, "max_output": 234, "vision": False}]
        flow_pair("model.configs.put", "PUT", "/model-configs", "/model-configs", model_configs_body)
        flow_pair("model.configs.get.after_put", "GET", "/model-configs", "/model-configs")
        flow_pair("model.configs.refresh", "POST", "/model-configs/refresh", "/model-configs/refresh")
        for channel in ["feishu", "wecom", "qq", "weixin"]:
            flow_pair(f"channels.{channel}.put", "PUT", f"/channels/{channel}", f"/channels/{channel}", {"enabled": False})
            flow_pair(f"channels.{channel}.status.after_put", "GET", f"/channels/{channel}/status", f"/channels/{channel}/status")
        llm_body = {"provider": "openai", "name": "Local", "baseUrl": "http://127.0.0.1:9/v1", "defaultProtocolDialect": "openai", "models": [{"name": "m1", "enabled": True}]}
        gs, gb, g_llm = run.call_raw(go, "POST", "/llm/configs", llm_body)
        rs, rb, r_llm = run.call_raw(rust, "POST", "/llm/configs", llm_body)
        run.check_pair_ids("llm.configs.create", gs, gb, rs, rb)
        g_lid = g_llm.get("id") if isinstance(g_llm, dict) else None
        r_lid = r_llm.get("id") if isinstance(r_llm, dict) else None
        if g_lid and r_lid:
            flow_pair("llm.configs.list", "GET", "/llm/configs", "/llm/configs")
            flow_pair("llm.configs.put", "PUT", f"/llm/configs/{g_lid}", f"/llm/configs/{r_lid}", dict(llm_body, name="Local 2"))
            flow_pair("llm.configs.delete", "DELETE", f"/llm/configs/{g_lid}", f"/llm/configs/{r_lid}")

        # Pending / approval / ask validation and missing-record parity
        for label, method, path, body in [
            ("pending.list.missing", "GET", "/sessions/missing/pending", None),
            ("pending.enqueue.missing", "POST", "/sessions/missing/pending", {"content": "hi"}),
            ("pending.enqueue.empty", "POST", "/sessions/missing/pending", {"content": "  "}),
            ("attachments.type_bad", "POST", "/sessions", {"content": "x", "agentId": "team", "attachments": [{"type": "file", "name": "a", "data": "aGVsbG8="}]}),
            ("attachments.empty_data", "POST", "/sessions", {"content": "x", "agentId": "team", "attachments": [{"type": "image", "name": "a.png", "mimeType": "image/png", "data": ""}]}),
            ("attachments.bad_data", "POST", "/sessions", {"content": "x", "agentId": "team", "attachments": [{"type": "image", "name": "a.png", "mimeType": "image/png", "data": "notbase64!!"}]}),
            ("attachments.bad_mime", "POST", "/sessions", {"content": "x", "agentId": "team", "attachments": [{"type": "image", "name": "a.txt", "mimeType": "text/plain", "data": "aGVsbG8="}]}),
            ("attachments.pending_type_bad", "POST", "/sessions/missing/pending", {"content": "x", "attachments": [{"type": "file", "name": "a", "data": "x"}]}),
            ("attachments.pending_invalid_data", "POST", "/sessions/missing/pending", {"content": "x", "attachments": [{"type": "image", "mimeType": "image/png", "data": "wrong!!"}]}),
            ("attachments.pending_raw_unpadded", "POST", "/sessions/missing/pending", {"content": "x", "attachments": [{"type": "image", "mimeType": "image/png", "data": "ab"}]}),
            ("attachments.pending_data_url", "POST", "/sessions/missing/pending", {"content": "x", "attachments": [{"type": "image", "name": "a.png", "data": "data:image/png;base64,aGk="}]}),
            ("pending.clear.missing", "POST", "/sessions/missing/pending/clear", None),
            ("pending.delete.missing", "DELETE", "/sessions/missing/pending/nope", None),
            ("approval.decide.missing", "POST", "/approvals/nope/decide", {"approved": False}),
            ("ask.resolve.missing", "POST", "/asks/nope/resolve", {"answer": "hi"}),
        ]:
            run.check(label, method, path, body)

        # Extra error/missing-record parity across modules
        for label, method, path, body in [
            ("agents.get.missing", "GET", "/agents/missing", None),
            ("agents.available_skills.missing", "GET", "/agents/missing/available-skills", None),
            ("agents.reset.missing", "POST", "/agents/missing/reset", None),
            ("agents.delete.missing", "DELETE", "/agents/missing", None),
            ("skills.get.missing", "GET", "/skills/missing", None),
            ("skills.reset.missing", "POST", "/skills/missing/reset", None),
            ("skills.export.missing", "GET", "/skills/missing/export", None),
            ("skills.files.missing", "GET", "/skills/missing/files", None),
            ("mcp.get.missing", "GET", "/mcp/servers/missing", None),
            ("mcp.delete.missing", "DELETE", "/mcp/servers/missing", None),
            ("mcp.refresh.missing", "POST", "/mcp/servers/missing/refresh-tools", None),
            ("mcp.toggle.missing", "PATCH", "/mcp/servers/missing/tools/t1", {"enabled": True}),
            ("mcp.oauth.begin.missing", "POST", "/mcp/servers/missing/oauth/begin", {"redirectUri": "http://localhost/cb"}),
            ("mcp.oauth.complete.missing", "POST", "/mcp/servers/missing/oauth/complete", {"code": "c", "state": "s"}),
            ("mcp.catalog.install.missing", "POST", "/mcp/catalog/missing/install", None),
            ("knowledge.base.get.missing", "GET", "/knowledge/bases/missing", None),
            ("knowledge.base.put.missing", "PUT", "/knowledge/bases/missing", {"name": "x", "description": ""}),
            ("knowledge.base.delete.missing", "DELETE", "/knowledge/bases/missing", None),
            ("knowledge.base.docs.missing", "GET", "/knowledge/bases/missing/docs", None),
            ("knowledge.doc.get.missing", "GET", "/knowledge/docs/missing", None),
            ("knowledge.doc.put.missing", "PUT", "/knowledge/docs/missing", {"title": "x", "content": "x"}),
            ("knowledge.doc.delete.missing", "DELETE", "/knowledge/docs/missing", None),
            ("project.get.missing", "GET", "/projects/missing", None),
            ("session.get.missing", "GET", "/sessions/missing", None),
            ("session.turns.missing", "GET", "/sessions/missing/turns", None),
            ("session.usage.missing", "GET", "/sessions/missing/usage", None),
            ("table.rows.missing", "GET", "/tables/missing/rows", None),
            ("table.row.get.missing", "GET", "/tables/missing/rows/nope", None),
            ("table.row.delete.missing", "DELETE", "/tables/missing/rows/nope", None),
            ("automation.get.missing", "GET", "/automations/missing", None),
            ("automation.toggle.missing", "POST", "/automations/missing/toggle", None),
            ("automation.delete.missing", "DELETE", "/automations/missing", None),
            ("automation.run.missing", "POST", "/automations/missing/run", None),
            ("memories.delete.missing_key", "DELETE", "/memories?scope=user", None),
            ("memories.delete.scope_required", "DELETE", "/memories?scope=project&key=k", None),
            ("memories.delete.bad_scope", "DELETE", "/memories?scope=bad&key=k", None),
            ("tables.bad_scope", "GET", "/tables?scope=bad", None),
            ("tables.project_scope_required", "GET", "/tables?scope=project", None),
            ("tables.rows.bad_scope", "GET", "/tables/notes/rows?scope=bad", None),
            ("browser.live.missing", "GET", "/sessions/missing/browser/live", None),
            ("files.read.missing_path", "GET", "/projects/missing/files/content", None),
            ("files.raw.missing", "GET", "/projects/missing/raw/nope.txt", None),
            ("skills.file.put.bad_path", "PUT", "/skills/missing/files/bad/nope.txt", {"content": "x"}),
            ("llm.config.get.missing", "GET", "/llm/configs/missing", None),
            ("llm.config.delete.missing", "DELETE", "/llm/configs/missing", None),
            ("search.invalid.provider", "PUT", "/search/config", {"provider": "nope"}),
            ("model.configs.invalid", "PUT", "/model-configs", [{"model": ""}]),
            ("environment.tar.unsupported_arch", "POST", "/environment/tar/download", {"arch": "mips", "profile": "cli"}),
        ]:
            run.check(label, method, path, body)
        for channel in ["feishu", "wecom", "qq", "weixin"]:
            run.check(f"channels.{channel}.enable_missing", "PUT", f"/channels/{channel}", {"enabled": True, "defaultAgentId": "team"})
            run.check(f"channels.{channel}.bad_agent", "PUT", f"/channels/{channel}", {"enabled": False, "defaultAgentId": "missing"})

        # Proxy, environment, automation webhook, remote disabled, skill import and LLM discovery
        flow_pair("proxy.json", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/hello?x=1",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/hello?x=1")
        flow_pair("proxy.html", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html")
        flow_pair("proxy.missing", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/missing",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/missing")
        flow_pair("proxy.redirect_loop", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/redirect-loop",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/redirect-loop")
        proxy_headers = {
            "User-Agent": "Proxy-Test-Agent",
            "Cookie": "session=abc",
            "Authorization": "Bearer proxy-token",
            "Accept-Language": "zh-CN",
            "Accept": "application/json",
        }
        gs, gb, _ = run.call_raw(go, "GET", f"/proxy/http/127.0.0.1-{mock_backend.port}/echo-headers?x=1", headers=proxy_headers)
        rs, rb, _ = run.call_raw(rust, "GET", f"/proxy/http/127.0.0.1-{mock_backend.port}/echo-headers?x=1", headers=proxy_headers)
        run.check_pair_ids("proxy.headers", gs, gb, rs, rb)
        flow_pair("proxy.html_csp", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html-csp",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html-csp")
        gs, gh = go.request_headers("GET", f"/proxy/http/127.0.0.1-{mock_backend.port}/html-csp")
        rs, rh = rust.request_headers("GET", f"/proxy/http/127.0.0.1-{mock_backend.port}/html-csp")
        run.check_pair_ids("proxy.html_csp.headers", gs, {
            "content-security-policy": gh.get("content-security-policy"),
            "x-frame-options": gh.get("x-frame-options"),
            "content-type": gh.get("content-type"),
        }, rs, {
            "content-security-policy": rh.get("content-security-policy"),
            "x-frame-options": rh.get("x-frame-options"),
            "content-type": rh.get("content-type"),
        })
        flow_pair("proxy.html_base_present", "GET",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html-base",
                  f"/proxy/http/127.0.0.1-{mock_backend.port}/html-base")
        run.check("proxy.invalid", "GET", "/proxy/http")
        run.check("remote.pair.code.disabled", "POST", "/remote/pair/code", None)
        run.check("remote.pair.revoke.disabled", "POST", "/remote/pair/revoke", None)
        run.check("remote.configure.missing_hub", "PUT", "/remote", {"enabled": True, "hubUrl": ""})
        gs, gb = run.call(go, "PUT", "/remote", {
            "enabled": False, "hubUrl": "https://hub.example.com",
            "localBase": "http://127.0.0.1:7999", "tlsInsecure": True,
        })
        rs, rb = run.call(rust, "PUT", "/remote", {
            "enabled": False, "hubUrl": "https://hub.example.com",
            "localBase": "http://127.0.0.1:7999", "tlsInsecure": True,
        })
        if isinstance(gb, dict) and isinstance(rb, dict):
            gb = dict(gb); rb = dict(rb)
            gb.pop("deviceId", None); rb.pop("deviceId", None)
        run.check_pair_ids("remote.configure.disabled", gs, gb, rs, rb)
        gs, gb = run.call(go, "GET", "/remote/status")
        rs, rb = run.call(rust, "GET", "/remote/status")
        if isinstance(gb, dict) and isinstance(rb, dict):
            gb = dict(gb); rb = dict(rb)
            gb.pop("deviceId", None); rb.pop("deviceId", None)
        run.check_pair_ids("remote.status.configured", gs, gb, rs, rb)
        run.check("hooks.missing", "POST", "/hooks/does-not-exist", {"event": "ping"})
        run.check("hooks.root", "POST", "/hooks/", None)
        run.check("skills.import.empty", "POST", "/skills/import", {"path": ""})
        run.check("skills.import.missing", "POST", "/skills/import", {"path": "does-not-exist-skill"})
        run.check("skills.import.file_path", "POST", "/skills/import", {"path": os.path.abspath(__file__)})
        run.check("weixin.account.put.missing", "PUT", "/channels/weixin/accounts/missing", {})
        run.check("weixin.logout", "POST", "/channels/weixin/logout", None)
        fetch_body = {
            "provider": "openai", "name": "Mock Models",
            "baseUrl": f"{mock_backend.url}/v1", "apiKey": "test-key",
            "defaultProtocolDialect": "openai", "models": [],
        }
        run.check("llm.fetch_models", "POST", "/llm/configs/fetch-models", fetch_body)
        models_cfg = dict(fetch_body, name="MockModelsLive", models=[
            {"name": "m1", "enabled": True}, {"name": "m2", "enabled": False},
        ])
        gs, gb, g_cfg = run.call_raw(go, "POST", "/llm/configs", models_cfg)
        rs, rb, r_cfg = run.call_raw(rust, "POST", "/llm/configs", models_cfg)
        run.check_pair_ids("llm.models_cfg.create", gs, gb, rs, rb)
        g_cid = g_cfg.get("id") if isinstance(g_cfg, dict) else None
        r_cid = r_cfg.get("id") if isinstance(r_cfg, dict) else None
        if g_cid and r_cid:
            flow_pair("llm.models_cfg.refresh", "POST",
                      f"/llm/configs/{g_cid}/refresh-models",
                      f"/llm/configs/{r_cid}/refresh-models")
            flow_pair("llm.models_cfg.list", "GET", "/llm/models", "/llm/models")
            flow_pair("llm.models_cfg.toggle", "PATCH",
                      f"/llm/configs/{g_cid}/models/m1",
                      f"/llm/configs/{r_cid}/models/m1",
                      {"enabled": False})
            flow_pair("llm.models_cfg.list.after", "GET", "/llm/models", "/llm/models")
            flow_pair("llm.models_cfg.delete", "DELETE",
                      f"/llm/configs/{g_cid}", f"/llm/configs/{r_cid}")

        # Local Git market catalog install/uninstall flow
        flow_pair("market.catalog", "GET", "/market/catalog", "/market/catalog")

        def market_post(label, body):
            gs, gb, _ = run.call_raw(go, "POST", "/market/install", body)
            rs, rb, _ = run.call_raw(rust, "POST", "/market/install", body)
            run.check_pair_ids(label, gs, gb, rs, rb)

        def market_uninstall(label, body):
            gs, gb, _ = run.call_raw(go, "POST", "/market/uninstall", body)
            rs, rb, _ = run.call_raw(rust, "POST", "/market/uninstall", body)
            run.check_pair_ids(label, gs, gb, rs, rb)

        market_post("market.install.skill", {
            "sourceId": "local", "kind": "skill", "id": "market-skill", "overwrite": False,
        })
        # Go's single-skill parser drops marketSource/metadata (list scan keeps them).
        gs, gp, _ = go.request("GET", "/skills/market-skill")
        rs, rp, _ = rust.request("GET", "/skills/market-skill")
        gb = normalize(json.loads(gp.decode()), go.base_paths)
        rb = normalize(json.loads(rp.decode()), rust.base_paths)
        rb_common = dict(rb)
        rb_common.pop("marketSource", None)
        metadata = dict(rb_common.get("metadata") or {})
        for key in list(metadata):
            if key.startswith("market.") or key == "version":
                metadata.pop(key)
        if metadata:
            rb_common["metadata"] = metadata
        else:
            rb_common.pop("metadata", None)
        if gs == rs and gb == rb_common and rb.get("marketSource") == "local":
            run.passed += 1
            print("PASS market.skill.get")
        else:
            run.failures.append("market.skill.get")
            print(f"FAIL market.skill.get: status go={gs} rust={rs}")
            print("  go  :", str(gb)[:1200])
            print("  rust:", str(rb)[:1200])
        gs, gb = run.call(go, "GET", "/skills")
        rs, rb = run.call(rust, "GET", "/skills")
        def strip_market_meta(items):
            out = []
            for item in items or []:
                item = dict(item)
                item.pop("marketSource", None)
                metadata = dict(item.get("metadata") or {})
                for key in list(metadata):
                    if key.startswith("market.") or key == "version":
                        metadata.pop(key)
                if metadata:
                    item["metadata"] = metadata
                else:
                    item.pop("metadata", None)
                out.append(item)
            out.sort(key=lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True))
            return out
        rust_skills = rb or []
        rust_market = next((item for item in rust_skills if item.get("id") == "market-skill"), {})
        gb_skills = [item for item in (gb or []) if not (isinstance(item, dict) and item.get("id") in RETIRED_GO_SKILLS)]
        if (gs == rs and strip_market_meta(gb_skills) == strip_market_meta(rust_skills)
                and rust_market.get("marketSource") == "local"
                and (rust_market.get("metadata") or {}).get("market.source") == "local"):
            run.passed += 1
            print("PASS market.skills.list")
        else:
            run.failures.append("market.skills.list")
            print(f"FAIL market.skills.list: status go={gs} rust={rs}")
        flow_pair("market.skill.files", "GET", "/skills/market-skill/files", "/skills/market-skill/files")
        market_post("market.install.skill.skipped", {
            "sourceId": "local", "kind": "skill", "id": "market-skill", "overwrite": False,
        })
        flow_pair("market.catalog.installed", "GET", "/market/catalog", "/market/catalog")
        market_post("market.install.connector", {
            "sourceId": "local", "kind": "connector", "id": "market-conn", "overwrite": False,
        })
        market_post("market.install.plugin", {
            "sourceId": "local", "kind": "plugin", "id": "market-plugin",
        })
        run.check_unordered("market.plugins.list", "GET", "/plugins", go_extra_ids=RETIRED_GO_PLUGINS)
        market_post("market.install.missing_item", {
            "sourceId": "local", "kind": "skill", "id": "missing-item", "overwrite": False,
        })
        market_post("market.install.disabled_source", {
            "sourceId": "disabled", "kind": "skill", "id": "market-skill", "overwrite": False,
        })
        market_post("market.install.builtin_connector", {
            "sourceId": "local", "kind": "connector", "id": "github", "overwrite": False,
        })
        market_post("market.install.unsupported_kind", {
            "sourceId": "local", "kind": "expert", "id": "x", "overwrite": False,
        })
        market_uninstall("market.uninstall.builtin_skill", {"kind": "skill", "id": "debugging"})
        market_uninstall("market.uninstall.plugin", {"kind": "plugin", "id": "market-plugin"})
        market_uninstall("market.uninstall.connector", {
            "sourceId": "local", "kind": "connector", "id": "market-conn",
        })
        gs, gb, _ = run.call_raw(go, "POST", "/market/uninstall", {
            "sourceId": "local", "kind": "skill", "id": "market-skill",
        })
        rs, rb, _ = run.call_raw(rust, "POST", "/market/uninstall", {
            "sourceId": "local", "kind": "skill", "id": "market-skill",
        })
        go_bug = (
            gs == 400
            and isinstance(gb, dict)
            and "was not installed from the market" in str(gb.get("error", ""))
        )
        rust_ok = rs == 200 and isinstance(rb, dict) and rb.get("id") == "market-skill"
        if rust_ok and (go_bug or (gs == 200 and normalize(gb, go.base_paths) == normalize(rb, rust.base_paths))):
            run.passed += 1
            print("PASS market.uninstall.skill")
        else:
            run.failures.append("market.uninstall.skill")
            print(f"FAIL market.uninstall.skill: status go={gs} rust={rs}")
            print("  go  :", str(gb)[:1200])
            print("  rust:", str(rb)[:1200])
        rs_gone, _, _ = rust.request("GET", "/skills/market-skill")
        if rs_gone == 404:
            run.passed += 1
            print("PASS market.skill.removed")
        else:
            run.failures.append("market.skill.removed")
            print(f"FAIL market.skill.removed: rust status={rs_gone}")
        run.check_unordered("market.plugins.list.after", "GET", "/plugins", go_extra_ids=RETIRED_GO_PLUGINS)

        # ClawHub market source (local mock API + zip download)
        market_post("market.install.claw_skill", {
            "sourceId": "claw", "kind": "skill", "id": "acme__claw-skill", "overwrite": False,
        })
        flow_pair("market.claw.files", "GET",
                  "/skills/acme__claw-skill/files", "/skills/acme__claw-skill/files")
        gs, gb = run.call(go, "GET", "/skills/acme__claw-skill")
        rs, rb = run.call(rust, "GET", "/skills/acme__claw-skill")
        def common_skill(item):
            if not isinstance(item, dict):
                return item
            out = dict(item)
            out.pop("marketSource", None)
            metadata = {
                k: v for k, v in (out.get("metadata") or {}).items()
                if not k.startswith(("market.", "clawhub.")) and k != "version"
            }
            if metadata:
                out["metadata"] = metadata
            else:
                out.pop("metadata", None)
            return out
        rust_meta = (rb.get("metadata") or {}) if isinstance(rb, dict) else {}
        if (gs == rs and common_skill(gb) == common_skill(rb)
                and isinstance(rb, dict) and rb.get("marketSource") == "claw"
                and rust_meta.get("clawhub.owner") == "acme"
                and rust_meta.get("clawhub.slug") == "claw-skill"
                and rust_meta.get("clawhub.url") == "https://clawhub.ai/acme/skills/claw-skill"
                and rust_meta.get("market.version") == "0.2.0"):
            run.passed += 1
            print("PASS market.claw.skill")
        else:
            run.failures.append("market.claw.skill")
            print(f"FAIL market.claw.skill: status go={gs} rust={rs}")
            print("  go  :", str(gb)[:1500])
            print("  rust:", str(rb)[:1500])
        market_post("market.install.claw_gone", {
            "sourceId": "claw", "kind": "skill", "id": "acme__claw-gone", "overwrite": False,
        })
        flow_pair("market.claw.delete", "DELETE",
                  "/skills/acme__claw-skill", "/skills/acme__claw-skill")

        # Local Git REST flow
        gs, gb, g_git_project = run.call_raw(go, "POST", "/projects", {"name": "Git Flow", "directory": ""})
        rs, rb, r_git_project = run.call_raw(rust, "POST", "/projects", {"name": "Git Flow", "directory": ""})
        g_gid = g_git_project.get("id") if isinstance(g_git_project, dict) else None
        r_gid = r_git_project.get("id") if isinstance(r_git_project, dict) else None
        if g_gid and r_gid:
            flow_pair("git.files.write", "PUT", f"/projects/{g_gid}/files/content", f"/projects/{r_gid}/files/content",
                      {"path": "docs/note.txt", "content": "hello\n"})
            flow_pair("git.changes.untracked", "GET", f"/projects/{g_gid}/git-changes", f"/projects/{r_gid}/git-changes")
            flow_pair("git.diff.unstaged", "GET", f"/projects/{g_gid}/git-diff?path=docs/note.txt", f"/projects/{r_gid}/git-diff?path=docs/note.txt")
            flow_pair("git.branches", "GET", f"/projects/{g_gid}/git-branches", f"/projects/{r_gid}/git-branches")
            flow_pair("git.remotes", "GET", f"/projects/{g_gid}/git-remotes", f"/projects/{r_gid}/git-remotes")
            flow_pair("git.log.empty", "GET", f"/projects/{g_gid}/git-log?limit=5", f"/projects/{r_gid}/git-log?limit=5")
            flow_pair("git.stage", "POST", f"/projects/{g_gid}/git-stage", f"/projects/{r_gid}/git-stage",
                      {"files": ["docs/note.txt"], "staged": True})
            flow_pair("git.changes.staged", "GET", f"/projects/{g_gid}/git-changes", f"/projects/{r_gid}/git-changes")
            flow_pair("git.diff.staged", "GET", f"/projects/{g_gid}/git-diff?path=docs/note.txt&staged=true", f"/projects/{r_gid}/git-diff?path=docs/note.txt&staged=true")
            def normalize_git_log(value):
                if isinstance(value, dict):
                    commits = value.get("commits")
                    if isinstance(commits, list):
                        value = dict(value)
                        value["commits"] = [
                            {key: item.get(key) for key in ("author", "subject", "date")}
                            for item in commits
                        ]
                return value
            gs, gb = run.call(go, "POST", f"/projects/{g_gid}/git-commit", {"message": "initial commit"})
            rs, rb = run.call(rust, "POST", f"/projects/{r_gid}/git-commit", {"message": "initial commit"})
            run.check_pair_ids("git.commit", gs, normalize_git_log(gb), rs, normalize_git_log(rb))
            gs, gb = run.call(go, "GET", f"/projects/{g_gid}/git-log?limit=5")
            rs, rb = run.call(rust, "GET", f"/projects/{r_gid}/git-log?limit=5")
            run.check_pair_ids("git.log", gs, normalize_git_log(gb), rs, normalize_git_log(rb))
            flow_pair("git.changes.clean", "GET", f"/projects/{g_gid}/git-changes", f"/projects/{r_gid}/git-changes")
            for proj_raw in (g_git_project, r_git_project):
                directory = proj_raw.get("directory")
                if directory:
                    subprocess.run(
                        ["git", "branch", "feature"], cwd=directory, check=True,
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    )
            flow_pair("git.branches.feature", "GET",
                      f"/projects/{g_gid}/git-branches", f"/projects/{r_gid}/git-branches")
            flow_pair("git.checkout", "POST",
                      f"/projects/{g_gid}/git-checkout", f"/projects/{r_gid}/git-checkout",
                      {"branch": "feature"})
            flow_pair("git.checkout.invalid", "POST",
                      f"/projects/{g_gid}/git-checkout", f"/projects/{r_gid}/git-checkout",
                      {"branch": "-bad"})
            flow_pair("git.credentials.put", "POST",
                      f"/projects/{g_gid}/git-credentials", f"/projects/{r_gid}/git-credentials",
                      {"host": "https://github.example.com/org/repo", "username": "alice", "token": "tok en"})
            flow_pair("git.credentials.after_put", "GET", "/git-credentials", "/git-credentials")
            flow_pair("git.credentials.delete", "DELETE",
                      "/git-credentials?host=github.example.com", "/git-credentials?host=github.example.com")
            flow_pair("git.credentials.after_delete", "GET", "/git-credentials", "/git-credentials")
            flow_pair("git.credentials.delete.missing", "DELETE", "/git-credentials", "/git-credentials")
            flow_pair("git.stream.invalid.op", "GET",
                      f"/projects/{g_gid}/git-stream?op=status",
                      f"/projects/{r_gid}/git-stream?op=status")
            # Local bare remote: credentials are skipped for local paths, and
            # push/fetch stream events must match Go's merged stdout/stderr.
            g_bare = os.path.join(go.home, "bare.git")
            r_bare = os.path.join(rust.home, "bare.git")
            for bare in (g_bare, r_bare):
                subprocess.run(
                    ["git", "init", "--bare", bare],
                    check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                )
            gs, gb, _ = run.call_raw(go, "POST", f"/projects/{g_gid}/git-remote/add",
                                     {"name": "origin", "url": g_bare})
            rs, rb, _ = run.call_raw(rust, "POST", f"/projects/{r_gid}/git-remote/add",
                                     {"name": "origin", "url": r_bare})
            run.check_pair_ids("git.remote.add.local", gs, gb, rs, rb)

            def git_stream(server, project_id, op):
                status, payload, _ = server.request(
                    "GET", f"/projects/{project_id}/git-stream?op={op}"
                )
                events = []
                for line in payload.decode("utf-8", "replace").splitlines():
                    if line.startswith("data:"):
                        raw = line.split(":", 1)[1].strip()
                        if raw:
                            events.append(json.loads(raw))
                return status, normalize(events, server.base_paths)

            for op in ("push", "fetch"):
                gs, gb = git_stream(go, g_gid, op)
                rs, rb = git_stream(rust, r_gid, op)
                run.check_pair_ids(f"git.stream.{op}", gs, gb, rs, rb)
            flow_pair("git.project.delete", "DELETE", f"/projects/{g_gid}", f"/projects/{r_gid}")

        # Project file path edge cases: Gin filepath.Join treats leading slash
        # as project-relative and write errors return HTTP 500.
        gs, gb, g_edge = run.call_raw(go, "POST", "/projects", {"name": "Files Edge", "directory": ""})
        rs, rb, r_edge = run.call_raw(rust, "POST", "/projects", {"name": "Files Edge", "directory": ""})
        run.check_pair_ids("files.edge.create", gs, gb, rs, rb)
        g_edge_id = g_edge.get("id") if isinstance(g_edge, dict) else None
        r_edge_id = r_edge.get("id") if isinstance(r_edge, dict) else None
        if g_edge_id and r_edge_id:
            def edge_pair(label, method, suffix, body=None):
                gs, gb, _ = run.call_raw(go, method, f"/projects/{g_edge_id}{suffix}", body)
                rs, rb, _ = run.call_raw(rust, method, f"/projects/{r_edge_id}{suffix}", body)
                run.check_pair_ids(label, gs, gb, rs, rb)
            edge_pair("files.edge.write_abs", "PUT", "/files/content",
                      {"path": "/tmp/x.txt", "content": "abs"})
            edge_pair("files.edge.read_abs", "GET", "/files/content?path=/tmp/x.txt")
            edge_pair("files.edge.list", "GET", "/files")
            edge_pair("files.edge.write_traversal", "PUT", "/files/content",
                      {"path": "../x.txt", "content": "x"})
            edge_pair("files.edge.write_inner_dotdot", "PUT", "/files/content",
                      {"path": "a/../b.txt", "content": "x"})
            edge_pair("files.edge.write_spaces", "PUT", "/files/content",
                      {"path": "   ", "content": "x"})
            edge_pair("files.edge.raw_empty", "GET", "/raw/")
            edge_pair("files.edge.raw_content", "GET", "/raw/content")
            html = "<HTML><HEAD><TITLE>T</TITLE></HEAD><BODY><H1>Hi</H1></BODY></HTML>"
            edge_pair("files.edge.write_html", "PUT", "/files/content",
                      {"path": "docs/index.html", "content": html})
            raw_pair = {}
            for side, server, pid in (("go", go, g_edge_id), ("rust", rust, r_edge_id)):
                st, payload, ct = server.request("GET", f"/projects/{pid}/raw/docs/index.html")
                text = payload.decode("utf-8", "replace").replace(pid, "PID")
                raw_pair[side] = (st, ct, text)
            if raw_pair["go"] == raw_pair["rust"]:
                run.passed += 1
                print("PASS files.edge.raw_html")
            else:
                run.failures.append("files.edge.raw_html")
                print("FAIL files.edge.raw_html")
                print("  go  :", str(raw_pair["go"])[:1500])
                print("  rust:", str(raw_pair["rust"])[:1500])

        # Malformed JSON / ShouldBindJSON compatibility: Gin returns JSON 400 errors
        # and parses JSON bodies even when Content-Type is absent.
        malformed_cases = [
            ("json.empty_body", "POST", "/projects", b"", {"Content-Type": "application/json"}),
            ("json.unexpected_eof", "POST", "/projects", b'{"name": ', {"Content-Type": "application/json"}),
            ("json.syntax_value", "PUT", "/config", b'{"runtime": [}', {"Content-Type": "application/json"}),
            ("json.type_string", "POST", "/projects", b'{"name":123,"directory":""}', {"Content-Type": "application/json"}),
            ("json.type_session", "POST", "/sessions", b'{"content":123}', {"Content-Type": "application/json"}),
            ("json.missing_content_type", "POST", "/projects", b'{"name":"No CT","directory":""}', {}),
            ("json.project_empty", "POST", "/projects", b"{}", {"Content-Type": "application/json"}),
            ("json.project_array", "POST", "/projects", b"[]", {"Content-Type": "application/json"}),
            ("json.agent_array", "POST", "/agents", b"[]", {"Content-Type": "application/json"}),
            ("json.agent_string", "POST", "/agents", b'"x"', {"Content-Type": "application/json"}),
            ("json.approval_empty", "POST", "/approvals/missing/decide", b"{}", {"Content-Type": "application/json"}),
            ("json.approval_badtype", "POST", "/approvals/missing/decide", b'{"approved":"yes"}', {"Content-Type": "application/json"}),
            ("json.ask_empty", "POST", "/asks/missing/resolve", b"{}", {"Content-Type": "application/json"}),
            ("json.modelcfg_object", "PUT", "/model-configs", b"{}", {"Content-Type": "application/json"}),
            ("json.wecom_array", "PUT", "/channels/wecom", b"[]", {"Content-Type": "application/json"}),
            ("json.write_file_array", "PUT", "/projects/missing/files/content", b"[]", {"Content-Type": "application/json"}),
            ("json.git_checkout_array", "POST", "/projects/missing/git-checkout", b"[]", {"Content-Type": "application/json"}),
            ("json.git_remote_array", "POST", "/projects/missing/git-remote/add", b"[]", {"Content-Type": "application/json"}),
            ("json.git_stage_empty", "POST", "/projects/missing/git-stage", b"{}", {"Content-Type": "application/json"}),
            ("json.git_stage_array", "POST", "/projects/missing/git-stage", b"[]", {"Content-Type": "application/json"}),
            ("json.git_commit_array", "POST", "/projects/missing/git-commit", b"[]", {"Content-Type": "application/json"}),
            ("json.git_credentials_array", "POST", "/projects/missing/git-credentials", b"[]", {"Content-Type": "application/json"}),
            ("json.session_patch_empty", "PATCH", "/sessions/missing", b"{}", {"Content-Type": "application/json"}),
            ("json.session_turn_empty", "POST", "/sessions/missing/turns", b"{}", {"Content-Type": "application/json"}),
            ("json.pending_order_empty", "PUT", "/sessions/missing/pending/order", b"{}", {"Content-Type": "application/json"}),
            ("json.complete_oauth_array", "POST", "/mcp/servers/missing/oauth/complete", b"[]", {"Content-Type": "application/json"}),
            ("json.install_catalog_array", "POST", "/mcp/catalog/x/install", b"[]", {"Content-Type": "application/json"}),
            ("json.begin_oauth_array", "POST", "/mcp/servers/missing/oauth/begin", b"[]", {"Content-Type": "application/json"}),
            ("json.skill_import_array", "POST", "/skills/import", b"[]", {"Content-Type": "application/json"}),
            ("json.skill_file_array", "PUT", "/skills/missing/files/a.txt", b"[]", {"Content-Type": "application/json"}),
            ("json.table_row_array", "PUT", "/tables/t/rows/k?scope=user", b"[]", {"Content-Type": "application/json"}),
            ("json.search_array", "PUT", "/search/config", b"[]", {"Content-Type": "application/json"}),
            ("json.llm_config_array", "POST", "/llm/configs", b"[]", {"Content-Type": "application/json"}),
            ("json.weixin_channel_array", "PUT", "/channels/weixin", b"[]", {"Content-Type": "application/json"}),
            ("json.mcp_server_array", "POST", "/mcp/servers", b"[]", {"Content-Type": "application/json"}),
            ("json.config_array", "PUT", "/config", b"[]", {"Content-Type": "application/json"}),
            ("json.agent_steps_type", "POST", "/agents", b'{"id":"x","steps":"bad"}', {"Content-Type": "application/json"}),
            ("json.mcp_enabled_type", "POST", "/mcp/servers", b'{"enabled":"bad"}', {"Content-Type": "application/json"}),
            ("json.llm_name_type", "POST", "/llm/configs", b'{"name":123}', {"Content-Type": "application/json"}),
            ("json.search_provider_type", "PUT", "/search/config", b'{"provider":123}', {"Content-Type": "application/json"}),
            ("json.git_checkout_branch_type", "POST", "/projects/missing/git-checkout", b'{"branch":123}', {"Content-Type": "application/json"}),
            ("json.ask_answer_type", "POST", "/asks/missing/resolve", b'{"answer":123}', {"Content-Type": "application/json"}),
            ("json.table_data_type", "PUT", "/tables/t/rows/k?scope=user", b'{"data":"bad"}', {"Content-Type": "application/json"}),
            ("json.wecom_enabled_type", "PUT", "/channels/wecom", b'{"enabled":"bad"}', {"Content-Type": "application/json"}),
            ("json.config_runtime_type", "PUT", "/config", b'{"runtime":"bad"}', {"Content-Type": "application/json"}),
            ("json.config_runtime_nested_type", "PUT", "/config", b'{"runtime":{"sandbox":{"resources":{"pids":"bad"}}}}', {"Content-Type": "application/json"}),
            ("json.config_float_for_int", "PUT", "/config", b'{"runtime":{"turn":{"maxStepsDefault":1.5}}}', {"Content-Type": "application/json"}),
            ("json.config_channels_group", "PUT", "/config", b'{"channels":{"qq":{"group":{"groups":{"123":{"denyTools":"bad"}}}}}}', {"Content-Type": "application/json"}),
            ("json.config_llm_models", "PUT", "/config", b'{"llm":{"models":[{"context_window":"bad"}]}}', {"Content-Type": "application/json"}),
            ("json.agent_tools_elem", "POST", "/agents", b'{"id":"x","tools":["bad"]}', {"Content-Type": "application/json"}),
            ("json.agent_tools_toolId", "POST", "/agents", b'{"id":"x","tools":[{"toolId":123}]}', {"Content-Type": "application/json"}),
            ("json.agent_tools_risk", "POST", "/agents", b'{"id":"x","tools":[{"toolId":"x","riskLevel":123}]}', {"Content-Type": "application/json"}),
            ("json.agent_skillIds_elem", "POST", "/agents", b'{"id":"x","skillIds":[123]}', {"Content-Type": "application/json"}),
            ("json.session_attachments_elem", "POST", "/sessions", b'{"content":"x","attachments":["bad"]}', {"Content-Type": "application/json"}),
            ("json.session_attachment_type", "POST", "/sessions", b'{"content":"x","attachments":[{"type":123}]}', {"Content-Type": "application/json"}),
            ("json.pending_ids_elem", "PUT", "/sessions/missing/pending/order", b'{"ids":[123]}', {"Content-Type": "application/json"}),
            ("json.llm_models_elem", "POST", "/llm/configs", b'{"provider":"openai","name":"x","models":["bad"]}', {"Content-Type": "application/json"}),
            ("json.llm_models_field", "POST", "/llm/configs", b'{"provider":"openai","name":"x","models":[{"name":123}]}', {"Content-Type": "application/json"}),
            ("json.mcp_headers_value", "POST", "/mcp/servers", b'{"headers":{"a":123}}', {"Content-Type": "application/json"}),
            ("json.mcp_enabledTools_elem", "POST", "/mcp/servers", b'{"enabledTools":[123]}', {"Content-Type": "application/json"}),
            ("json.qq_groupDeny_elem", "PUT", "/channels/qq", b'{"enabled":false,"groupDenyTools":[123]}', {"Content-Type": "application/json"}),
            ("json.modelconfigs_field", "PUT", "/model-configs", b'[{"context_window":"bad"}]', {"Content-Type": "application/json"}),
            ("json.modelconfigs_stop", "PUT", "/model-configs", b'[{"model":"x","stop":"bad"}]', {"Content-Type": "application/json"}),
            ("json.modelconfigs_vision", "PUT", "/model-configs", b'[{"model":"x","vision":"bad"}]', {"Content-Type": "application/json"}),
            ("json.aireview_snapshot_missing_session", "POST", "/sessions/missing/snapshots", b'{"turnId":"t","paths":"bad"}', {"Content-Type": "application/json"}),
            ("json.aireview_revert_missing_session", "POST", "/sessions/missing/turns/t/ai-review/revert", b'{"path":123}', {"Content-Type": "application/json"}),
            ("json.aireview_hunks_missing_session", "POST", "/sessions/missing/turns/t/ai-review/apply-hunks", b'{"path":"x","hunkIndexes":["bad"]}', {"Content-Type": "application/json"}),
            ("json.agent_steps_float", "POST", "/agents", b'{"id":"x","steps":1.5}', {"Content-Type": "application/json"}),
            ("json.agent_steps_exp", "POST", "/agents", b'{"id":"x","steps":1e2}', {"Content-Type": "application/json"}),
            ("json.agent_steps_huge", "POST", "/agents", b'{"id":"x","steps":99999999999999999999}', {"Content-Type": "application/json"}),
            ("json.search_timeout_float", "PUT", "/search/config", b'{"provider":"duckduckgo","timeoutMs":1.5}', {"Content-Type": "application/json"}),
            ("json.modelconfig_window_float", "PUT", "/model-configs", b'[{"model":"x","context_window":1.5}]', {"Content-Type": "application/json"}),
            ("json.weixin_timeout_float", "POST", "/channels/weixin/login/wait", b'{"sessionKey":"x","timeoutMs":1.5}', {"Content-Type": "application/json"}),
            ("json.agent_dupkeys", "POST", "/agents", b'{"id":"dup-agent","name":"a","name":"b"}', {"Content-Type": "application/json"}),
            ("json.agent_bad_utf8", "POST", "/agents", b'{"id":"utf8-agent","name":"\xff"}', {"Content-Type": "application/json"}),
        ]
        for label, method, path, body, headers in malformed_cases:
            gs, gb, _ = run.call_raw(go, method, path, headers=headers, raw_body=body)
            rs, rb, _ = run.call_raw(rust, method, path, headers=headers, raw_body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
        run.check("agents.create.negative_steps", "POST", "/agents", {"id": "neg-agent", "steps": -1})
        for agent_id in ["dup-agent", "utf8-agent", "neg-agent"]:
            run.check(f"agents.cleanup.{agent_id}", "DELETE", f"/agents/{agent_id}")
        for label, method, path, body in [
            ("route.not_found", "GET", "/nope", None),
            ("route.wrong_method", "PUT", "/projects/missing", {}),
            ("route.wrong_method_api", "DELETE", "/version", None),
            ("query.files.path_dup", "GET", "/projects/missing/files?path=a&path=b", None),
            ("query.files.content_path_dup", "GET", "/projects/missing/files/content?path=a&path=b", None),
            ("query.git_diff.path_dup", "GET", "/projects/missing/git-diff?path=a&path=b", None),
            ("query.git_log.limit_dup", "GET", "/projects/missing/git-log?limit=1&limit=2", None),
            ("query.tables.scope_dup", "GET", "/tables?scope=user&scope=user", None),
            ("query.tables.rows_dup", "GET", "/tables/notes/rows?scope=user&scope=user&limit=1&limit=2", None),
            ("query.usage_series.period_dup", "GET", "/usage/series?period=day&period=week", None),
            ("query.usage_summary.project_dup", "GET", "/usage/summary?project_id=a&project_id=b", None),
            ("query.usage_models.project_dup", "GET", "/usage/models?project_id=a&project_id=b", None),
            ("query.file_changes.turn_dup", "GET", "/sessions/missing/file-changes?turnId=a&turnId=b", None),
            ("query.aireview.turn_dup", "GET", "/sessions/missing/ai-review/status?turnId=a&turnId=b", None),
            ("query.tables.invalid_limit", "GET", "/tables?scope=user&limit=abc", None),
            ("query.tables.invalid_offset", "GET", "/tables?scope=user&offset=abc", None),
            ("query.tables.invalid_order", "GET", "/tables/notes/rows?scope=user&order=bad", None),
            ("tables.invalid_name.list", "GET", "/tables/Bad-Name/rows?scope=user", None),
            ("tables.invalid_name.get", "GET", "/tables/Bad-Name/rows/k?scope=user", None),
            ("tables.invalid_name.delete", "DELETE", "/tables/Bad-Name/rows/k?scope=user", None),
            ("tables.invalid_key.get", "GET", "/tables/notes/rows/" + "k" * 257 + "?scope=user", None),
            ("query.git_log.invalid_limit", "GET", "/projects/missing/git-log?limit=abc", None),
            ("query.git_log.negative_limit", "GET", "/projects/missing/git-log?limit=-1", None),
            ("query.git_log.missing_project", "GET", "/projects/missing/git-log", None),
            ("query.git_changes.missing_project", "GET", "/projects/missing/git-changes", None),
            ("query.git_branches.missing_project", "GET", "/projects/missing/git-branches", None),
            ("query.git_remotes.missing_project", "GET", "/projects/missing/git-remotes", None),
            ("query.git_diff.missing_project", "GET", "/projects/missing/git-diff?path=a.txt", None),
            ("query.file_changes.invalid_after_seq", "GET", "/sessions/missing/file-changes?afterSeq=abc", None),
            ("session.delete.missing", "DELETE", "/sessions/missing", None),
            ("turn.cancel.missing", "DELETE", "/sessions/missing/turns/missing", None),
            ("turn.resume.missing", "POST", "/sessions/missing/turns/missing/resume", None),
            ("content_type.json", "GET", "/version", None),
            ("projects.patch.missing", "PATCH", "/projects/missing", {"name": "x"}),
        ]:
            gs, gb, _ = run.call_raw(go, method, path, body=body)
            rs, rb, _ = run.call_raw(rust, method, path, body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
        gs, _, gct = go.request("GET", "/version")
        rs, _, rct = rust.request("GET", "/version")
        run.check_pair_ids("content_type.json_charset", gs, {"ctype": gct}, rs, {"ctype": rct})
        cors_names = [
            "access-control-allow-origin",
            "access-control-allow-credentials",
            "access-control-allow-methods",
            "access-control-allow-headers",
        ]
        for label, method, path, headers in [
            ("cors.options", "OPTIONS", "/version", {"Origin": "tauri://localhost"}),
            ("cors.get", "GET", "/version", {"Origin": "http://localhost:5173"}),
            ("cors.options.unknown", "OPTIONS", "/no-such-route", {"Origin": "http://localhost:5173"}),
            ("cors.options.no_origin", "OPTIONS", "/version", {}),
            ("cors.get.no_origin", "GET", "/version", {}),
        ]:
            gs, gh = go.request_headers(method, path, headers)
            rs, rh = rust.request_headers(method, path, headers)
            gsel = {name: gh[name] for name in cors_names if name in gh}
            rsel = {name: rh[name] for name in cors_names if name in rh}
            run.check_pair_ids(label, gs, gsel, rs, rsel)
        for label, method, path, headers in [
            ("redirect.trailing_get", "GET", "/api/v1/version/", None),
            ("redirect.trailing_get_query", "GET", "/api/v1/version/?x=1&y=2", None),
            ("redirect.trailing_post", "POST", "/api/v1/projects/", None),
            ("redirect.trailing_wrong_method", "PUT", "/api/v1/projects/", None),
            ("redirect.raw_add_slash", "GET", "/api/v1/projects/missing/raw", None),
            ("redirect.proxy_add_slash", "GET", "/api/v1/proxy", None),
            ("redirect.double_slash", "GET", "/api/v1/version//", None),
            ("redirect.skills_files_empty", "GET", "/api/v1/skills/missing/files/", None),
            ("head.version", "HEAD", "/api/v1/version", None),
            ("head.version_origin", "HEAD", "/api/v1/version", {"Origin": "http://localhost:5173"}),
        ]:
            gs, gh, gb = go.request_no_redirect(method, path, headers)
            rs, rh, rb = rust.request_no_redirect(method, path, headers)
            keys = ["location", "content-type", "content-length"]
            if method == "HEAD" and headers:
                keys += ["access-control-allow-origin", "access-control-allow-credentials",
                         "access-control-allow-methods", "access-control-allow-headers"]
            gsel = {name: gh[name] for name in keys if name in gh}
            rsel = {name: rh[name] for name in keys if name in rh}
            run.check_pair_ids(label, gs, {"headers": gsel, "body": gb.decode("utf-8", "replace")},
                               rs, {"headers": rsel, "body": rb.decode("utf-8", "replace")})
        for label, body in [
            ("config.update.unknown", {"foo": {"bar": 1}}),
            ("config.update.null", {"runtime": None}),
            ("config.update.runtime_partial", {"runtime": {"autoApprove": True}}),
            ("config.update.data_partial", {"data": {"store": "sqlite"}}),
            ("config.update.market_partial", {"market": {"cacheTtlHours": 12}}),
            ("config.update.remote_partial", {"remote": {"enabled": False}}),
            ("config.update.channels_partial", {"channels": {"qq": {"enabled": False}}}),
        ]:
            gs, gb, _ = run.call_raw(go, "PUT", "/config", body=body)
            rs, rb, _ = run.call_raw(rust, "PUT", "/config", body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
            gs, gb, _ = run.call_raw(go, "GET", "/config")
            rs, rb, _ = run.call_raw(rust, "GET", "/config")
            run.check_pair_ids(f"{label}.get", gs, gb, rs, rb)
        for label, body in [
            ("config.search.put", {"search": {"provider": "bing", "timeoutMs": 1234, "maxResults": 2}}),
            ("config.llm.models.put", {"llm": {"models": [{"model": "x", "context_window": 1000, "available_efforts": ["low"]}]}}),
            ("config.llm.providers.put", {"llm": {"providers": [{"id": "custom", "name": "Custom", "provider": "openai", "baseUrl": "http://x", "icon": "", "description": "d"}]}}),
            ("config.runtime.rules.set", {"runtime": {"autoApprove": True, "permissionRules": [{"pattern": "rm *", "action": "deny"}]}}),
            ("config.runtime.rules.preserve", {"runtime": {"autoApprove": False}}),
        ]:
            gs, gb, _ = run.call_raw(go, "PUT", "/config", body=body)
            rs, rb, _ = run.call_raw(rust, "PUT", "/config", body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
            gs, gb, _ = run.call_raw(go, "GET", "/config")
            rs, rb, _ = run.call_raw(rust, "GET", "/config")
            run.check_pair_ids(f"{label}.get", gs, gb, rs, rb)

        gs, gb, g_proj = run.call_raw(go, "POST", "/projects", body={"name": "GitErr", "directory": ""})
        rs, rb, r_proj = run.call_raw(rust, "POST", "/projects", body={"name": "GitErr", "directory": ""})
        run.check_pair_ids("git.err.project", gs, gb, rs, rb)
        g_proj_id = None
        r_proj_id = None
        gs_raw, gp_raw, _ = go.request("POST", "/projects", body={"name": "GitErr2", "directory": ""})
        rs_raw, rp_raw, _ = rust.request("POST", "/projects", body={"name": "GitErr2", "directory": ""})
        if gs_raw == 201 and rs_raw == 201:
            g_proj_id = json.loads(gp_raw.decode()).get("id")
            r_proj_id = json.loads(rp_raw.decode()).get("id")
        if g_proj_id and r_proj_id:
            gs, gb, _ = run.call_raw(go, "POST", f"/projects/{g_proj_id}/git-commit", body={"message": "nothing"})
            rs, rb, _ = run.call_raw(rust, "POST", f"/projects/{r_proj_id}/git-commit", body={"message": "nothing"})
            run.check_pair_ids("git.err.commit_no_changes", gs, gb, rs, rb)
            gs, gb, _ = run.call_raw(go, "POST", f"/projects/{g_proj_id}/git-stage", body={"files": ["a.txt"], "staged": None})
            rs, rb, _ = run.call_raw(rust, "POST", f"/projects/{r_proj_id}/git-stage", body={"files": ["a.txt"], "staged": None})
            run.check_pair_ids("git.err.stage_null_staged", gs, gb, rs, rb)
            flow_pair("git.err.cleanup", "DELETE", f"/projects/{g_proj_id}", f"/projects/{r_proj_id}")
        for label, method, path, body in [
            ("null.project.name", "POST", "/projects", {"name": None}),
            ("null.agent.id", "POST", "/agents", {"id": None}),
            ("null.session.content", "POST", "/sessions", {"content": None}),
            ("null.session.planMode", "POST", "/sessions", {"content": "hi", "planMode": None}),
            ("null.pending.enqueue", "POST", "/sessions/missing/pending", {"content": None}),
            ("null.pending.order", "PUT", "/sessions/missing/pending/order", {"ids": None}),
            ("null.git.commit_message", "POST", "/projects/missing/git-commit", {"message": None}),
            ("null.approval.approved", "POST", "/approvals/missing/decide", {"approved": None}),
            ("null.ask.answer", "POST", "/asks/missing/resolve", {"answer": None}),
            ("null.table.data", "PUT", "/tables/null_table/rows/null-key?scope=user", {"data": None}),
            ("null.search.provider", "PUT", "/search/config", {"provider": None}),
            ("null.mcp.enabled", "POST", "/mcp/servers", {"enabled": None}),
            ("null.automation.name", "POST", "/automations", {"name": None}),
            ("null.kb.name", "POST", "/knowledge/bases", {"name": None}),
            ("null.skill.file_content", "PUT", "/skills/missing/files/a.txt", {"content": None}),
            ("null.llm.name", "POST", "/llm/configs", {"provider": "openai", "name": None}),
            ("null.modelconfigs.stop", "PUT", "/model-configs", [{"model": "x", "stop": None}]),
        ]:
            gs, gb, _ = run.call_raw(go, method, path, body=body)
            rs, rb, _ = run.call_raw(rust, method, path, body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
        run.check("null.table.cleanup", "DELETE", "/tables/null_table/rows/null-key?scope=user")
        for label, method, path, body in [
            ("weixin.login.start.missing_project", "POST", "/channels/weixin/login/start", {"projectId": "missing"}),
            ("weixin.logout.unknown_account", "POST", "/channels/weixin/logout", {"accountId": "missing"}),
            ("weixin.account.put.unknown", "PUT", "/channels/weixin/accounts/missing", {"projectId": ""}),
            ("weixin.login.wait.missing_session", "POST", "/channels/weixin/login/wait", {"sessionKey": ""}),
            ("weixin.login.wait.unknown_session", "POST", "/channels/weixin/login/wait", {"sessionKey": "nope", "timeoutMs": 1}),
        ]:
            gs, gb, _ = run.call_raw(go, method, path, body=body)
            rs, rb, _ = run.call_raw(rust, method, path, body=body)
            run.check_pair_ids(label, gs, gb, rs, rb)
        gs, gb, _ = run.call_raw(go, "PUT", "/model-configs", body=[])
        rs, rb, _ = run.call_raw(rust, "PUT", "/model-configs", body=[])
        run.check_pair_ids("modelconfigs.put.empty_cycle", gs, gb, rs, rb)
        gs, gb, _ = run.call_raw(go, "GET", "/model-configs")
        rs, rb, _ = run.call_raw(rust, "GET", "/model-configs")
        run.check_pair_ids("modelconfigs.get.after_empty_cycle", gs, gb, rs, rb)
        gs, gb, _ = run.call_raw(go, "GET", "/config")
        rs, rb, _ = run.call_raw(rust, "GET", "/config")
        run.check_pair_ids("config.get.after_empty_modelconfigs", gs, gb, rs, rb)

        print("\n== SUMMARY ==")
        print(f"passed={run.passed} failed={len(run.failures)}")
        for failure in run.failures:
            print(" -", failure)
        return 1 if run.failures else 0
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        mock_backend.stop()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
