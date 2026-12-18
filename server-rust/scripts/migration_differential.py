#!/usr/bin/env python3
"""End-to-end Go -> Rust database migration differential.

Boots an isolated frozen Go server, creates real product data through the Go
REST API (turns, tools, approval, knowledge, automations, MCP, tables), leaves
one approval waiting, stops Go, then runs the Rust startup migration on a copy
of the same WORK_HOME and compares the migrated database/REST state with Go.
"""
import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

import rest_differential as rd
import turn_differential as td


class AppServer:
    def __init__(self, name, binary, home, env_extra, log_path, init_home):
        self.name = name
        self.timeline_state = {"next": 0, "map": {}, "cursors": {}}
        self.home = home
        if init_home:
            os.makedirs(home, exist_ok=True)
            with open(os.path.join(home, "config.yaml"), "w") as handle:
                handle.write("{}\n")
            for filename in ("work.db", "store.db"):
                open(os.path.join(home, filename), "a").close()
        self.port = rd.free_port()
        self.base = f"http://127.0.0.1:{self.port}/api/v1"
        data_dir = os.path.join(home, "data")
        os.makedirs(data_dir, exist_ok=True)
        env = os.environ.copy()
        env.update({
            "WORK_HOME": home,
            "WORK_CONFIG": os.path.join(home, "config.yaml"),
            "WORK_DATA_DIR": data_dir,
            "WORK_DB_PATH": os.path.join(home, "work.db"),
            "WORK_STORE_DB_PATH": os.path.join(home, "store.db"),
            "WORK_ADDR": f"127.0.0.1:{self.port}",
            "WORK_REST_LISTEN": f"127.0.0.1:{self.port}",
            "WORK_SANDBOX_ENABLED": "false",
            "WORK_BROWSER_ENABLED": "false",
            "WORK_REMOTE_ENABLED": "false",
        })
        env.update(env_extra)
        self.log_path = log_path
        self.log = open(log_path, "wb")
        self.proc = subprocess.Popen(
            [binary], env=env, stdin=subprocess.DEVNULL,
            stdout=self.log, stderr=subprocess.STDOUT,
        )
        self.wait_ready()

    def wait_ready(self, timeout=30):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self.proc.poll() is not None:
                self.log.flush()
                with open(self.log_path, "r", errors="replace") as handle:
                    tail = handle.read()[-4000:]
                raise RuntimeError(f"{self.name} exited early ({self.proc.returncode}):\n{tail}")
            try:
                status, _, _ = self.request("GET", "/version")
                if status == 200:
                    return
            except Exception:
                pass
            time.sleep(0.1)
        raise RuntimeError(f"{self.name} did not become ready")

    def request(self, method, path, body=None):
        if self.name == "rust" and method == "GET" and "/events/poll" in path:
            session_id = path.split("/")[2]
            status, payload, raw = self.request("GET", f"/v2/sessions/{session_id}/timeline?after=0&limit=500")
            if status == 200:
                events = rd.timeline_page_events(payload, self.timeline_state)
                raw = json.dumps(events).encode()
                return status, events, raw
            return status, payload, raw
        if path.startswith("/v2/"):
            url = self.base.removesuffix("/api/v1") + "/api" + path
        else:
            url = self.base + path
        data = None
        headers = {}
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=20) as resp:
                raw = resp.read()
                payload = json.loads(raw.decode()) if raw else None
                return resp.status, payload, raw
        except urllib.error.HTTPError as err:
            raw = err.read()
            try:
                payload = json.loads(raw.decode()) if raw else None
            except Exception:
                payload = raw.decode("utf-8", "replace")
            return err.code, payload, raw

    def stop(self, kill=False):
        try:
            if kill:
                self.proc.kill()
            else:
                self.proc.terminate()
            self.proc.wait(timeout=10)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass
        try:
            self.log.close()
        except Exception:
            pass


def wait_turn_done(server, session_id, expected=1, timeout=20):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        status, turns, _ = server.request("GET", f"/sessions/{session_id}/turns")
        _, session, _ = server.request("GET", f"/sessions/{session_id}")
        if status == 200 and isinstance(turns, list) and len(turns) >= expected:
            last = turns[expected - 1]
            if last.get("status") != "running" and session.get("status") != "active":
                return turns, session
        time.sleep(0.05)
    raise RuntimeError(f"turn did not settle: {last}")


def wait_permission_ask(server, session_id, timeout=15):
    deadline = time.time() + timeout
    while time.time() < deadline:
        _, events, _ = server.request("GET", f"/sessions/{session_id}/events/poll?since=0")
        for event in events or []:
            if event.get("type") == "permission.ask":
                approval_id = event.get("payload", {}).get("approvalId")
                if approval_id:
                    return approval_id
        time.sleep(0.05)
    raise RuntimeError("permission.ask not observed")


def rows(path, sql, params=()):
    conn = sqlite3.connect(path, timeout=10)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, params)]
    finally:
        conn.close()


def table_exists(path, table):
    conn = sqlite3.connect(path, timeout=10)
    try:
        return bool(conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (table,)
        ).fetchone())
    finally:
        conn.close()


def parsed(value, default=None):
    if isinstance(value, (dict, list)):
        return value
    try:
        return json.loads(value) if value else default
    except Exception:
        return default


def unix_to_rfc(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(int(seconds)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    root = tempfile.mkdtemp(prefix="migration-diff-")
    go_home = os.path.join(root, "go-home")
    rust_home = os.path.join(root, "rust-home")
    mock = td.MockLlm()
    go = rust = None
    passed = 0
    failures = []

    def check(label, condition, detail=""):
        nonlocal passed
        if condition:
            passed += 1
            print(f"PASS {label}")
        else:
            failures.append(label)
            print(f"FAIL {label} {detail}")

    try:
        go = AppServer(
            "go", args.go_bin, go_home, {},
            os.path.join(root, "go.log"), init_home=True,
        )
        # Provider + base project + custom project.
        status, body, _ = go.request("POST", "/llm/configs", {
            "provider": "openai",
            "name": "openai",
            "apiKey": "migrate-secret-key",
            "baseUrl": f"{mock.url}/go/v1",
            "defaultProtocolDialect": "openai",
            "models": [
                {"name": td.CATALOG_MODEL, "enabled": True},
                {"name": "disabled-model", "enabled": False},
            ],
        })
        if status not in (200, 201):
            raise RuntimeError(f"llm config failed: {status} {body}")
        status, project, _ = go.request("POST", "/projects", {
            "name": "Migration Project", "directory": "",
        })
        if status not in (200, 201):
            raise RuntimeError(f"project create failed: {status} {project}")
        project_id = project["id"]

        status, agent, _ = go.request("POST", "/agents", {
            "id": "migration-agent",
            "name": "Migration Agent",
            "description": "custom migrated agent",
            "persona": "migration persona",
            "mode": "primary",
            "systemPrompt": "Migration system prompt",
            "steps": 9,
            "skillIds": ["debugging"],
            "tools": [{"toolId": "read_file", "riskLevel": "low"}],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        })
        if status not in (200, 201):
            raise RuntimeError(f"agent create failed: {status} {agent}")

        status, kb, _ = go.request("POST", "/knowledge/bases", {
            "name": "Migration KB", "description": "migrated docs",
        })
        if status not in (200, 201):
            raise RuntimeError(f"kb create failed: {status} {kb}")
        kb_id = kb["id"]
        status, doc, _ = go.request("POST", f"/knowledge/bases/{kb_id}/docs", {
            "title": "Deploy Guide",
            "content": "# Deploy Guide\n\nMigrated kubernetes deployment runbook.\n",
        })
        if status not in (200, 201):
            raise RuntimeError(f"kb doc create failed: {status} {doc}")
        doc_id = doc["id"]

        status, automation, _ = go.request("POST", "/automations", {
            "name": "Migration Nightly",
            "description": "migrated automation",
            "enabled": False,
            "trigger": "manual",
            "prompt": "run migration automation",
            "agentId": "team",
            "projectId": project_id,
            "modelId": "openai/gpt-4o",
        })
        if status not in (200, 201):
            raise RuntimeError(f"automation create failed: {status} {automation}")
        automation_id = automation["id"]

        status, mcp, _ = go.request("POST", "/mcp/servers", {
            "name": "Migration MCP",
            "description": "migrated stdio server",
            "transport": "stdio",
            "command": "echo",
            "args": "migrated",
            "env": "MIGRATE=1",
            "headers": {},
            "auth": "none",
            "enabled": False,
            "toolTimeout": 30,
            "ambientMount": False,
        })
        if status not in (200, 201):
            raise RuntimeError(f"mcp create failed: {status} {mcp}")

        status, _, _ = go.request("PUT", "/tables/migration_rows/rows/k1?scope=user", {
            "data": {"answer": 42, "source": "go"},
        })
        if status not in (200, 201):
            raise RuntimeError(f"table upsert failed: {status}")
        status, _, _ = go.request("PUT", "/tables/migration_rows/rows/k2?scope=project&scopeId=" + project_id, {
            "data": {"answer": 7},
        })
        if status not in (200, 201):
            raise RuntimeError(f"project table upsert failed: {status}")

        # Session A: write tool + memory update.
        mock.queue("go", [
            {"tool_calls": [{"id": "call-mig-write", "name": "write", "arguments": {
                "path": "migrated.txt", "content": "hello migration\n",
            }}]},
            {"tool_calls": [{"id": "call-mig-mem", "name": "memory_update", "arguments": {
                "scope": "project", "key": "style", "content": "Use tabs", "mode": "set",
            }}]},
            {"content": "migration turn done"},
        ])
        status, session_a, _ = go.request("POST", "/sessions", {
            "content": "migrate base", "agentId": "team", "projectId": project_id,
            "modelId": "openai/gpt-4o", "skipAutoTitle": True,
        })
        if status != 201:
            raise RuntimeError(f"session A failed: {status} {session_a}")
        session_a_id = session_a["id"]
        turns_a, _ = wait_turn_done(go, session_a_id, 1)
        turn_a_id = turns_a[0]["id"]

        # Session B: approved exec_shell turn.
        mock.queue("go", [
            {"tool_calls": [{"id": "call-mig-shell", "name": "exec_shell", "arguments": {
                "command": "echo migrated-shell",
            }}]},
            {"content": "shell done"},
        ])
        status, session_b, _ = go.request("POST", "/sessions", {
            "content": "approve shell", "agentId": "team", "projectId": project_id,
            "modelId": "openai/gpt-4o", "skipAutoTitle": True,
        })
        if status != 201:
            raise RuntimeError(f"session B failed: {status} {session_b}")
        session_b_id = session_b["id"]
        approval_b = wait_permission_ask(go, session_b_id)
        status, decided_b, _ = go.request("POST", f"/approvals/{approval_b}/decide", {
            "approved": True, "scope": "once",
        })
        if status != 200:
            raise RuntimeError(f"approval B decide failed: {status} {decided_b}")
        turns_b, _ = wait_turn_done(go, session_b_id, 1)
        turn_b_id = turns_b[0]["id"]

        # Session C: leave a running turn waiting for approval.
        mock.queue("go", [
            {"tool_calls": [{"id": "call-mig-wait", "name": "exec_shell", "arguments": {
                "command": "echo waiting-shell",
            }}]},
        ])
        status, session_c, _ = go.request("POST", "/sessions", {
            "content": "wait shell", "agentId": "team", "projectId": project_id,
            "modelId": "openai/gpt-4o", "skipAutoTitle": True,
        })
        if status != 201:
            raise RuntimeError(f"session C failed: {status} {session_c}")
        session_c_id = session_c["id"]
        approval_c = wait_permission_ask(go, session_c_id)
        _, turns_c, _ = go.request("GET", f"/sessions/{session_c_id}/turns")
        parent_c = next(turn for turn in turns_c if not turn.get("nested"))
        turn_c_id = parent_c["id"]

        # Kill Go while Session C is still waiting for approval.
        go.stop(kill=True)
        go = None
        time.sleep(0.15)

        # Seed legacy-channel tables + compaction checkpoint directly in Go DB
        # (these are the same rows Go runtime persists).
        work_db = os.path.join(go_home, "work.db")
        history_db = os.path.join(go_home, "history.db")
        conn = sqlite3.connect(work_db, timeout=10)
        try:
            conn.execute(
                "INSERT OR REPLACE INTO compaction_checkpoints(session_id,data,updated_at) VALUES(?,?,?)",
                (session_a_id, json.dumps({
                    "sessionId": session_a_id,
                    "turnId": turn_a_id,
                    "summary": "migrated checkpoint",
                    "turnCount": 1,
                    "todos": [],
                    "fileChanges": [],
                }), "2026-01-01T00:00:00Z"),
            )
            conn.execute(
                "INSERT OR REPLACE INTO channel_bindings(id,channel_type,account_id,peer_id,session_id,meta_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)",
                ("chbind-migrate-1", "wecom", "bot-migrate", "peer-migrate",
                 session_a_id, json.dumps({"project_id": project_id}),
                 "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z"),
            )
            for table, create in [
                ("weixin_accounts", "CREATE TABLE IF NOT EXISTS weixin_accounts(account_id TEXT PRIMARY KEY, token TEXT, base_url TEXT, user_id TEXT, project_id TEXT, sync_buf TEXT, created_at TEXT, updated_at TEXT)"),
                ("weixin_bindings", "CREATE TABLE IF NOT EXISTS weixin_bindings(id TEXT PRIMARY KEY, account_id TEXT, peer_user_id TEXT, session_id TEXT, context_token TEXT, meta_json TEXT, created_at TEXT, updated_at TEXT)"),
            ]:
                conn.execute(create)
            conn.execute(
                "INSERT OR REPLACE INTO weixin_accounts(account_id,token,base_url,user_id,project_id,sync_buf,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)",
                ("bot-migrate@im.bot", "wx-token", "https://ilink.example",
                 "wx-user", project_id, "sync-buf-1",
                 "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z"),
            )
            conn.execute(
                "INSERT OR REPLACE INTO weixin_bindings(id,account_id,peer_user_id,session_id,context_token,meta_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)",
                ("wxbind-migrate-1", "bot-migrate@im.bot", "wx-peer", session_a_id,
                 "ctx-migrate-1", json.dumps({"project_id": project_id}),
                 "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z"),
            )
            conn.commit()
            conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        finally:
            conn.close()

        # Snapshot Go source truth before migration.
        source = {
            "projects": rows(work_db, "SELECT id,name,directory,created_at,updated_at FROM projects ORDER BY id"),
            "sessions": rows(work_db, "SELECT id,title,project_id,agent_id,model_id,plan_mode,content,status,created_at,updated_at FROM sessions ORDER BY id"),
            "turns": rows(work_db, "SELECT id,session_id,project_id,agent_id,status,goal,nested FROM turns ORDER BY id"),
            "approvals": rows(work_db, "SELECT id,session_id,turn_id,tool_name,summary,status,created_at FROM approvals ORDER BY id"),
            "memories": rows(work_db, "SELECT id,scope,scope_id,key,content,updated_at FROM memories ORDER BY id"),
            "knowledge_bases": rows(work_db, "SELECT id,name,description,created_at,updated_at FROM knowledge_bases ORDER BY id"),
            "knowledge_docs": rows(work_db, "SELECT id,kb_id,title,rel_path,content,created_at,updated_at FROM knowledge_docs ORDER BY id"),
            "automations": rows(work_db, "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at FROM automations ORDER BY id"),
            "channel_bindings": rows(work_db, "SELECT channel_type,account_id,peer_id,session_id,meta_json,created_at,updated_at FROM channel_bindings ORDER BY channel_type,account_id,peer_id"),
            "weixin_accounts": rows(work_db, "SELECT account_id,token,base_url,user_id,project_id,sync_buf,created_at,updated_at FROM weixin_accounts ORDER BY account_id"),
            "weixin_bindings": rows(work_db, "SELECT id,account_id,peer_user_id,session_id,context_token,meta_json,created_at,updated_at FROM weixin_bindings ORDER BY id"),
            "llm_configs": rows(work_db, "SELECT id,provider,base_url,default_dialect,models,api_key FROM llm_configs ORDER BY id"),
            "checkpoints": rows(work_db, "SELECT session_id,data,updated_at FROM compaction_checkpoints ORDER BY session_id"),
            "events": rows(history_db, "SELECT id,session_id,turn_id,seq,type,payload,created_at FROM stream_events ORDER BY session_id,seq,id"),
            "file_changes": rows(history_db, "SELECT session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at FROM file_changes ORDER BY session_id,seq,id"),
            "turn_log_entries": rows(history_db, "SELECT turn_id,seq,type,data FROM turn_log_entries ORDER BY turn_id,seq,id"),
            "table_rows": rows(os.path.join(go_home, "store.db"), "SELECT scope,scope_id,table_name,row_key,data,created_at,updated_at FROM store_rows ORDER BY scope,scope_id,table_name,row_key"),
        }
        check("source.session_c_running", any(t["id"] == turn_c_id and t["status"] == "running" for t in source["turns"]), source["turns"])
        check("source.approval_c_pending", any(a["id"] == approval_c and a["status"] == "pending" for a in source["approvals"]))
        check("source.mcp_file", os.path.isfile(os.path.join(go_home, "data", "mcp.json")))
        check("source.knowledge_file", os.path.isdir(os.path.join(go_home, "knowledge", kb_id)))

        # Copy Go home for the Rust migration (keep Go source available).
        shutil.copytree(go_home, rust_home)
        for stale in ("product.db", "product.db-wal", "product.db-shm", "agent.db", "agent.db-wal", "agent.db-shm"):
            for candidate in (
                os.path.join(rust_home, stale),
                os.path.join(rust_home, "data", stale),
            ):
                if os.path.exists(candidate):
                    os.remove(candidate)

        rust = AppServer(
            "rust", args.rust_bin, rust_home,
            {"WORK_RUN_STARTUP_MIGRATION": "1", "MODELS_DEV_BASE_URL": "http://127.0.0.1:1"},
            os.path.join(root, "rust.log"), init_home=False,
        )
        rust.stop()
        rust = None

        product_db = os.path.join(rust_home, "data", "product.db")
        agent_db = os.path.join(rust_home, "data", "agent.db")
        check("target.product_db_exists", os.path.isfile(product_db))
        check("target.agent_db_exists", os.path.isfile(agent_db))

        # --- product.db state comparisons ---
        target_projects = rows(product_db, "SELECT id,name,directory,created_at,updated_at FROM product_projects ORDER BY id")
        check("db.projects", target_projects == source["projects"],
              f"go={source['projects']} rust={target_projects}")

        target_sessions = rows(product_db, "SELECT id,title,project_id,agent_id,model_id,plan_mode,content,status,created_at,updated_at FROM product_sessions ORDER BY id")
        check("db.sessions", target_sessions == source["sessions"],
              f"go={source['sessions']} rust={target_sessions}")

        target_turns = rows(product_db, "SELECT id,session_id,project_id,agent_id,status,goal,nested,agent_run_id FROM product_turns ORDER BY id")
        expected_turns = [
            {
                "id": t["id"], "session_id": t["session_id"], "project_id": t["project_id"],
                "agent_id": t["agent_id"],
                "status": "failed" if t["status"] == "running" else t["status"],
                "goal": t["goal"], "nested": t["nested"],
                "agent_run_id": f"migrated-run-{t['id']}",
            }
            for t in source["turns"]
        ]
        check("db.turns", target_turns == expected_turns,
              f"expected={expected_turns} rust={target_turns}")

        target_events = rows(agent_db, "SELECT session_id,run_id,run_seq AS seq,type,payload_json,created_at FROM event_journal WHERE flags & 2 != 0 ORDER BY session_id,id")
        source_event_rows = [
            {
                "session_id": e["session_id"], "turn_id": e["turn_id"],
                "type": e["type"], "payload": parsed(e["payload"], {}),
            }
            for e in source["events"]
        ]
        target_event_rows = []
        extra_events = []
        for row in target_events:
            item = {
                "session_id": row["session_id"],
                "turn_id": row["run_id"].removeprefix("migrated-run-"),
                "type": row["type"], "payload": parsed(row["payload_json"], {}),
            }
            if (
                row["type"] == "permission.decided"
                and item["payload"].get("approvalId") == approval_c
                and item["payload"].get("approved") is False
            ):
                extra_events.append(item)
            else:
                target_event_rows.append(item)
        event_key = lambda item: json.dumps(item, ensure_ascii=False, sort_keys=True)
        check("db.timeline_events", sorted(source_event_rows, key=event_key) == sorted(target_event_rows, key=event_key),
              f"go={source_event_rows} rust={target_event_rows}")
        check(
            "db.timeline_events.expired_approval_decision",
            len(extra_events) == 1,
            f"extra={extra_events} approval_c={approval_c}",
        )

        target_file_changes = rows(product_db, "SELECT session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at FROM product_file_changes ORDER BY session_id,seq")
        check("db.file_changes", target_file_changes == source["file_changes"],
              f"go={source['file_changes']} rust={target_file_changes}")

        target_memories = rows(product_db, "SELECT id,scope,scope_id,key,content,updated_at FROM product_memories ORDER BY id")
        check("db.memories", target_memories == source["memories"],
              f"go={source['memories']} rust={target_memories}")

        target_kbs = rows(product_db, "SELECT id,name,description,created_at,updated_at FROM knowledge_bases ORDER BY id")
        expected_kbs = [k for k in source["knowledge_bases"] if k["id"] != "kb-office-ir"]
        check("db.knowledge_bases", target_kbs == expected_kbs,
              f"go={expected_kbs} rust={target_kbs}")
        target_docs = rows(product_db, "SELECT id,kb_id,title,rel_path,created_at,updated_at FROM knowledge_docs ORDER BY id")
        expected_docs = [
            {key: d[key] for key in ("id", "kb_id", "title", "rel_path", "created_at", "updated_at")}
            for d in source["knowledge_docs"]
            if d["kb_id"] != "kb-office-ir"
        ]
        check("db.knowledge_docs", target_docs == expected_docs,
              f"go={expected_docs} rust={target_docs}")
        for d in source["knowledge_docs"]:
            if d["kb_id"] != kb_id:
                continue
            rel = d.get("rel_path") or f"{d['kb_id']}/{d['id']}.md"
            path = os.path.join(rust_home, "data", "knowledge", rel)
            check(f"file.knowledge.{d['id']}", os.path.isfile(path), path)

        target_automations = rows(product_db, "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at FROM product_automations ORDER BY id")
        expected_automations = [
            dict(row, created_at=unix_to_rfc(row["created_at"]), updated_at=unix_to_rfc(row["updated_at"]))
            for row in source["automations"]
        ]
        check("db.automations", target_automations == expected_automations,
              f"expected={expected_automations} rust={target_automations}")

        target_bindings = rows(product_db, "SELECT channel_type,account_id,peer_id,session_id,meta_json,created_at,updated_at FROM product_channel_bindings ORDER BY channel_type,account_id,peer_id")
        norm_source_bindings = [dict(row, meta_json=parsed(row["meta_json"], {})) for row in source["channel_bindings"]]
        norm_target_bindings = [dict(row, meta_json=parsed(row["meta_json"], {})) for row in target_bindings]
        check("db.channel_bindings", norm_target_bindings == norm_source_bindings,
              f"go={norm_source_bindings} rust={norm_target_bindings}")

        target_wx_accounts = rows(product_db, "SELECT account_id,token,base_url,user_id,project_id,sync_buf,created_at,updated_at FROM weixin_accounts ORDER BY account_id")
        check("db.weixin_accounts", target_wx_accounts == source["weixin_accounts"],
              f"go={source['weixin_accounts']} rust={target_wx_accounts}")
        target_wx_bindings = rows(product_db, "SELECT id,account_id,peer_user_id,session_id,context_token,meta_json,created_at,updated_at FROM weixin_bindings ORDER BY id")
        norm_source_wx = [dict(row, meta_json=parsed(row["meta_json"], {})) for row in source["weixin_bindings"]]
        norm_target_wx = [dict(row, meta_json=parsed(row["meta_json"], {})) for row in target_wx_bindings]
        check("db.weixin_bindings", norm_target_wx == norm_source_wx,
              f"go={norm_source_wx} rust={norm_target_wx}")

        target_approvals = rows(product_db, "SELECT id,session_id,turn_id,agent_run_id,tool_name,description,status,created_at,decided_at FROM product_approvals ORDER BY id")
        expected_approvals = []
        for a in source["approvals"]:
            expected_approvals.append({
                "id": a["id"], "session_id": a["session_id"], "turn_id": a["turn_id"],
                "agent_run_id": f"migrated-run-{a['turn_id']}",
                "tool_name": a["tool_name"], "description": a["summary"],
                "status": "expired" if a["status"] == "pending" else a["status"],
                "created_at": a["created_at"], "decided_at": None,
            })
        expected_approvals.sort(key=lambda item: item["id"])
        approvals_core_ok = [
            {k: a[k] for k in a if k != "decided_at"} for a in target_approvals
        ] == [
            {k: a[k] for k in a if k != "decided_at"} for a in expected_approvals
        ]
        approvals_decided_ok = all(
            (a["decided_at"] is not None) == (a["status"] == "expired")
            for a in target_approvals
        )
        check("db.approvals", approvals_core_ok and approvals_decided_ok,
              f"expected={expected_approvals} rust={target_approvals}")

        migrations = rows(product_db, "SELECT version,checksum,applied_at FROM product_data_migrations ORDER BY version")
        check("db.product_migration_marker", len(migrations) == 1 and migrations[0]["version"] == 2 and len(migrations[0]["checksum"]) == 64,
              migrations)

        # --- agent.db state comparisons ---
        target_runs = rows(agent_db, "SELECT id,command_id,request_json,status,result_json FROM runs ORDER BY id")
        expected_run_ids = sorted(f"migrated-run-{t['id']}" for t in source["turns"])
        check("agent.runs", sorted(r["id"] for r in target_runs) == expected_run_ids,
              f"expected={expected_run_ids} rust={[r['id'] for r in target_runs]}")
        run_by_id = {r["id"]: r for r in target_runs}
        for t in source["turns"]:
            run = run_by_id.get(f"migrated-run-{t['id']}")
            if not run:
                check(f"agent.run.{t['id']}", False, "missing run")
                continue
            request = parsed(run["request_json"], {})
            result = parsed(run["result_json"], {})
            expected_status = "failed" if t["status"] == "running" else t["status"]
            ok = (
                run["status"] == expected_status
                and run["command_id"] == t["id"]
                and request.get("goal") == t["goal"]
                and request.get("agent_id") == t["agent_id"]
                and request.get("external_turn_id") == t["id"]
                and bool(result.get("summary"))
            )
            check(f"agent.run.{t['id']}", ok, f"run={run}")

        target_log = rows(agent_db, "SELECT run_id,model_ordinal AS ordinal,type,payload_json AS data_json FROM event_journal WHERE flags & 1 != 0 ORDER BY run_id,model_ordinal")
        source_log_by_turn = {}
        for entry in source["turn_log_entries"]:
            source_log_by_turn.setdefault(entry["turn_id"], []).append(entry)
        target_log_by_turn = {}
        for entry in target_log:
            run = entry["run_id"]
            turn_id = run[len("migrated-run-"):] if run.startswith("migrated-run-") else run
            target_log_by_turn.setdefault(turn_id, []).append(entry)
        log_ok = True
        log_detail = ""
        for turn_id, entries in source_log_by_turn.items():
            target_entries = target_log_by_turn.get(turn_id, [])
            if len(target_entries) != len(entries):
                log_ok = False
                log_detail = f"turn={turn_id} go_len={len(entries)} rust_len={len(target_entries)}"
                break
            for old, new in zip(entries, target_entries):
                if old["type"] != new["type"] or parsed(old["data"]) != parsed(new["data_json"]):
                    log_ok = False
                    log_detail = f"turn={turn_id} go={old} rust={new}"
                    break
            if not log_ok:
                break
        check("agent.turn_log", log_ok, log_detail)

        target_checkpoints = rows(agent_db, "SELECT session_id,data_json FROM compaction_checkpoints ORDER BY session_id")
        checkpoint_map = {row["session_id"]: parsed(row["data_json"], {}) for row in target_checkpoints}
        session_a_checkpoint = checkpoint_map.get(session_a_id, {})
        check(
            "agent.checkpoint",
            session_a_checkpoint.get("summary") == "migrated checkpoint"
            and (session_a_checkpoint.get("turn_id") == turn_a_id or session_a_checkpoint.get("turnId") == turn_a_id),
            checkpoint_map,
        )

        agent_event_rows = rows(agent_db, "SELECT run_id,run_seq AS seq,type,payload_json FROM event_journal WHERE flags & 2 != 0 ORDER BY run_id,run_seq")
        agent_events_by_turn = {}
        for row in agent_event_rows:
            turn_id = row["run_id"][len("migrated-run-"):] if row["run_id"].startswith("migrated-run-") else row["run_id"]
            agent_events_by_turn.setdefault(turn_id, []).append(row)
        expected_events_by_turn = {}
        for event in source["events"]:
            expected_events_by_turn.setdefault(event["turn_id"], []).append({
                "type": event["type"], "payload": parsed(event["payload"], {}),
            })
        event_ok = True
        event_detail = ""
        for turn_id, expected in expected_events_by_turn.items():
            actual = [
                {"type": row["type"], "payload": parsed(row["payload_json"], {})}
                for row in agent_events_by_turn.get(turn_id, [])
                if row["type"] != "permission.decided" or row["payload_json"] not in ("", "{}")
            ]
            actual = [item for item in actual if item["type"] != "permission.decided" or item["payload"].get("approvalId") != approval_c]
            if actual != expected:
                event_ok = False
                event_detail = f"turn={turn_id} expected={expected[:2]} actual={actual[:2]}"
                break
        check("agent.events", event_ok, event_detail)
        agent_migrations = rows(agent_db, "SELECT version,checksum FROM agent_data_migrations")
        check("agent.migration_marker", len(agent_migrations) == 1 and agent_migrations[0]["version"] == 2 and len(agent_migrations[0]["checksum"]) == 64,
              agent_migrations)

        # --- Settings file ---
        settings_path = os.path.join(rust_home, "data", "settings", "default.json")
        check("settings.exists", os.path.isfile(settings_path), settings_path)
        settings_text = open(settings_path).read() if os.path.isfile(settings_path) else "{}"
        settings = parsed(settings_text, {})
        source_llm = source["llm_configs"][0]
        provider_id = source_llm["id"][len("llm-"):] if source_llm["id"].startswith("llm-") else source_llm["id"]
        provider = settings.get("providers", {}).get(provider_id, {})
        enabled = settings.get("enabled_models", {})
        check(
            "settings.provider",
            provider.get("base_url") == source_llm["base_url"]
            and provider.get("secret_ref") == f"llm_config:{source_llm['id']}"
            and provider.get("protocol") == "openai"
            and provider.get("dialect") == "openai",
            f"provider={provider}",
        )
        check(
            "settings.enabled_models",
            f"{provider_id}/{td.CATALOG_MODEL}" in enabled
            and f"{provider_id}/disabled-model" not in enabled
            and "migrate-secret-key" not in settings_text,
            f"enabled={enabled} secret_leaked={'migrate-secret-key' in settings_text}",
        )

        # --- Shared Table Store DB (Go store_rows schema) ---
        target_table_rows = rows(os.path.join(rust_home, "store.db"), "SELECT scope,scope_id,table_name,row_key,data,created_at,updated_at FROM store_rows ORDER BY scope,scope_id,table_name,row_key")
        check("store.table_rows_preserved",
              target_table_rows == source["table_rows"],
              f"go={source['table_rows']} rust={target_table_rows}")

        # --- MCP config ---
        mcp_path = os.path.join(rust_home, "data", "mcp.json")
        mcp_data = parsed(open(mcp_path).read(), {}) if os.path.isfile(mcp_path) else {}
        mcp_servers = mcp_data.get("mcpServers", {})
        check("mcp.config", any(
            (srv.get("command") == "echo" and srv.get("args") in ("migrated", ["migrated"]))
            for srv in mcp_servers.values()
        ), mcp_data)

        # --- Backup directory + idempotent re-entry ---
        backup_dir = os.path.join(rust_home, "data", "migration-backups")
        check("backup.exists", os.path.isdir(backup_dir) and len(os.listdir(backup_dir)) >= 1,
              backup_dir)

        # Start Rust normally (no migration flag) and verify the API surface.
        rust = AppServer(
            "rust", args.rust_bin, rust_home,
            {"MODELS_DEV_BASE_URL": "http://127.0.0.1:1"},
            os.path.join(root, "rust-server.log"), init_home=False,
        )
        status, body, _ = rust.request("GET", f"/projects/{project_id}")
        check("rust.rest.project", status == 200 and body.get("name") == "Migration Project",
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/sessions/{session_a_id}")
        check("rust.rest.session", status == 200 and body.get("content") == "migrate base",
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/sessions/{session_a_id}/turns")
        check("rust.rest.turns", status == 200 and len(body) == 1 and body[0]["id"] == turn_a_id,
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/sessions/{session_a_id}/events/poll?since=0")
        check("rust.rest.events", status == 200 and len(body) == len(expected_events_by_turn[turn_a_id]),
              f"{status} {len(body) if isinstance(body, list) else body}")
        status, body, _ = rust.request("GET", f"/sessions/{session_a_id}/file-changes")
        check("rust.rest.file_changes", status == 200 and len(body) == len(source["file_changes"]),
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/memories?projectId={project_id}&agentId=team")
        check("rust.rest.memories", status == 200 and any(m.get("key") == "style" for m in body or []),
              f"{status} {body}")
        status, body, _ = rust.request("GET", "/knowledge/bases")
        check("rust.rest.knowledge", status == 200 and any(k.get("id") == kb_id for k in body or []),
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/knowledge/bases/{kb_id}/docs")
        check("rust.rest.knowledge_docs", status == 200 and any(d.get("id") == doc_id for d in body or []),
              f"{status} {body}")
        status, body, _ = rust.request("GET", "/automations")
        check("rust.rest.automations", status == 200 and any(a.get("id") == automation_id for a in body or []),
              f"{status} {body}")
        status, body, _ = rust.request("GET", "/mcp/servers")
        check("rust.rest.mcp", status == 200 and any(s.get("name") == "Migration MCP" for s in body or []),
              f"{status} {body}")
        status, body, _ = rust.request("GET", "/tables/migration_rows/rows/k1?scope=user")
        check("rust.rest.table_store", status == 200 and body.get("data") == {"answer": 42, "source": "go"},
              f"{status} {body}")
        status, body, _ = rust.request("GET", f"/usage/summary?projectId={project_id}")
        check("rust.rest.usage", status == 200 and isinstance(body, dict), f"{status} {body}")

        # Idempotent re-run with migration flag must not duplicate rows.
        rust.stop()
        rust = None
        rust_again = AppServer(
            "rust", args.rust_bin, rust_home,
            {"WORK_RUN_STARTUP_MIGRATION": "1", "MODELS_DEV_BASE_URL": "http://127.0.0.1:1"},
            os.path.join(root, "rust-rerun.log"), init_home=False,
        )
        rust_again.stop()
        rerun_projects = rows(product_db, "SELECT id FROM product_projects ORDER BY id")
        rerun_events = rows(agent_db, "SELECT COUNT(*) AS c FROM event_journal WHERE flags & 2 != 0")[0]["c"]
        rerun_migrations = rows(product_db, "SELECT version FROM product_data_migrations ORDER BY version")
        check("idempotent.projects", len(rerun_projects) == len(source["projects"]), rerun_projects)
        check("idempotent.events", rerun_events == len(target_events), f"{rerun_events} vs {len(target_events)}")
        check("idempotent.marker", len(rerun_migrations) == 1 and rerun_migrations[0]["version"] == 2, rerun_migrations)

        print("\n== SUMMARY ==")
        print(f"passed={passed} failed={len(failures)}")
        if failures:
            print("failures:", ", ".join(failures))
            raise SystemExit(1)
    finally:
        if go:
            go.stop(kill=True)
        if rust:
            rust.stop()
        mock.stop()
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
