#!/usr/bin/env python3
"""Isolated Go/Rust runtime database-state differential.

Drives the same multi-turn product scenarios through Go and Rust REST, then
dumps normalized rows from both SQLite stores (projects, sessions, turns,
approvals, pending queue, memories, knowledge, automations, stream events,
file changes, turn logs, checkpoints and table rows) and compares them.
"""
import argparse
import json
import os
import shutil
import sqlite3
import re
import tempfile
import time

import rest_differential as rd
import turn_differential as td


def rows(path, sql, params=()):
    conn = sqlite3.connect(path, timeout=10)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, params)]
    finally:
        conn.close()


def wait_turn(e2e, side, sid, expected, timeout=20):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
        _, _, session = e2e.request(side, "GET", f"/sessions/{sid}")
        if isinstance(turns, list) and len(turns) >= expected:
            last = turns[expected - 1]
            if all(t.get("status") != "running" for t in turns) and session.get("status") != "active":
                return turns
        time.sleep(0.05)
    raise RuntimeError(f"{side} turn did not settle: {last}")


def wait_event(e2e, side, sid, kind, timeout=15):
    deadline = time.time() + timeout
    while time.time() < deadline:
        _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
        for event in events or []:
            if event.get("type") == kind:
                return event
        time.sleep(0.05)
    raise RuntimeError(f"{side} event {kind} missing")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="runtime-db-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="runtime-db-diff-catalog-")
    mock = td.MockLlm()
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
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    }
                },
            }, handle)
        go = rd.Server("go", args.go_bin, {}, [mock.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, [mock.url], os.path.join(tmp, "rust.log"))
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)
        for side, project in [("go", go_project), ("rust", rust_project)]:
            e2e.request(side, "PATCH", f"/projects/{project}", {"name": "Runtime DB Project"})
        projects = {"go": go_project, "rust": rust_project}

        # Custom writer worker for nested delegation + child file change.
        writer = {
            "id": "writer",
            "name": "Writer",
            "description": "Writes files",
            "persona": "Writer specialist",
            "mode": "subagent",
            "systemPrompt": "You write files.",
            "steps": 6,
            "skillIds": [],
            "tools": [{"toolId": "write", "riskLevel": "low"}],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        }
        for side in ("go", "rust"):
            status, _, created = e2e.request(side, "POST", "/agents", writer)
            if status not in (200, 201):
                raise RuntimeError(f"{side} writer create failed: {status} {created}")

        # Persistent knowledge, automation (disabled), memory and table rows.
        for side in ("go", "rust"):
            project = projects[side]
            status, _, base = e2e.request(side, "POST", "/knowledge/bases", {
                "name": "Runtime DB KB", "description": "db parity",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} kb create failed: {status} {base}")
            status, _, doc = e2e.request(side, "POST", f"/knowledge/bases/{base['id']}/docs", {
                "title": "Guide", "content": "# Guide" + chr(10) + chr(10) + "Runtime knowledge body." + chr(10),
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} kb doc create failed: {status} {doc}")
            status, _, auto = e2e.request(side, "POST", "/automations", {
                "name": "Db Auto", "description": "disabled automation", "enabled": False,
                "trigger": "cron", "schedule": "0 9 * * *", "agentId": "team",
                "projectId": project, "modelId": "openai/gpt-4o", "prompt": "run later",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} automation create failed: {status} {auto}")

        # Session A: memory + table, write file, approval, ask_user.
        a_responses = [
            {"tool_calls": [
                {"id": "call-db-mem", "name": "memory_update", "arguments": {
                    "scope": "project", "key": "db-style", "content": "Use tabs", "mode": "set",
                }},
                {"id": "call-db-table", "name": "table_upsert", "arguments": {
                    "scope": "project", "table": "dbnotes", "key": "row1",
                    "data": {"title": "One", "n": 1},
                }},
            ]},
            {"content": "state stored"},
            {"tool_calls": [{"id": "call-db-write", "name": "write", "arguments": {
                "path": "db-state.txt", "content": "runtime db" + chr(10),
            }}]},
            {"content": "write done"},
            {"tool_calls": [{"id": "call-db-shell", "name": "exec_shell", "arguments": {
                "command": "echo db-approved",
            }}]},
            {"content": "shell done"},
            {"tool_calls": [{"id": "call-db-ask", "name": "ask_user", "arguments": {
                "question": "DB choice", "options": ["A", "B"],
            }}]},
            {"content": "ask done"},
        ]
        session_a = {}
        for side in ("go", "rust"):
            project = projects[side]
            mock.queue(side, a_responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "runtime database state", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session A failed: {status} {session}")
            sid = session["id"]
            session_a[side] = sid
            turn_a, _ = wait_turn(e2e, side, sid, 1), None
            status, _, sent = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                "userInput": "write file", "modelId": "openai/gpt-4o",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} session A write turn failed: {status} {sent}")
            wait_turn(e2e, side, sid, 2)
            status, _, sent = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                "userInput": "run approved command", "modelId": "openai/gpt-4o",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} session A shell turn failed: {status} {sent}")
            ask = wait_event(e2e, side, sid, "permission.ask")
            approval_id = ask.get("payload", {}).get("approvalId")
            status, _, decided = e2e.request(side, "POST", f"/approvals/{approval_id}/decide", {
                "approved": True, "scope": "once",
            })
            if status != 200:
                raise RuntimeError(f"{side} decide failed: {status} {decided}")
            wait_turn(e2e, side, sid, 3)
            status, _, sent = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                "userInput": "ask question", "modelId": "openai/gpt-4o",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} session A ask turn failed: {status} {sent}")
            ask = wait_event(e2e, side, sid, "ask_user.pending")
            ask_id = ask.get("payload", {}).get("askId") or ask.get("payload", {}).get("callId")
            status, _, resolved = e2e.request(side, "POST", f"/asks/{ask_id}/resolve", {
                "answer": "B",
            })
            if status != 200:
                raise RuntimeError(f"{side} ask resolve failed: {status} {resolved}")
            wait_turn(e2e, side, sid, 4)
            e2e.request(side, "PATCH", f"/sessions/{sid}", {"title": "Runtime DB Session"})

        # Session B: pending queue while a slow turn runs, then drained follow-up.
        session_b = {}
        for side in ("go", "rust"):
            project = projects[side]
            mock.queue(side, [
                {"tool_calls": [{"id": "call-db-sleep", "name": "sleep", "arguments": {"seconds": 2}}]},
                {"content": "slow done"},
                {"content": "queued done"},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "slow runtime task", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session B failed: {status} {session}")
            sid = session["id"]
            session_b[side] = sid
            wait_event(e2e, side, sid, "tool.running")
            status, _, pending = e2e.request(side, "POST", f"/sessions/{sid}/pending", {
                "content": "queued database follow-up",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} pending enqueue failed: {status} {pending}")
            wait_turn(e2e, side, sid, 2)

        # Session C: nested delegation with child write file and turn log.
        session_c = {}
        for side in ("go", "rust"):
            project = projects[side]
            mock.queue(side, [
                {"tool_calls": [{"id": "call-db-delegate", "name": "delegate_agent", "arguments": {
                    "agent_id": "writer", "goal": "write child file",
                }}]},
                {"tool_calls": [{"id": "call-db-child-write", "name": "write", "arguments": {
                    "path": "child-db.txt", "content": "child db" + chr(10),
                }}]},
                {"content": "child db done"},
                {"content": "parent db done"},
            ])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "delegate database write", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session C failed: {status} {session}")
            sid = session["id"]
            session_c[side] = sid
            wait_turn(e2e, side, sid, 2)

        # Session D: compaction checkpoint persistence.
        for side in ("go", "rust"):
            status, _, cfg = e2e.request(side, "GET", "/config")
            runtime = cfg.setdefault("runtime", {})
            compaction = runtime.setdefault("compaction", {})
            compaction["enabled"] = True
            compaction["triggerRatio"] = 0.000001
            compaction["cutTokens"] = 1
            status, _, updated = e2e.request(side, "PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} compaction config failed: {status} {updated}")
        session_d = {}
        for side in ("go", "rust"):
            project = projects[side]
            mock.queue(side, [{"content": "compact first"}])
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "compact goal one", "agentId": "team", "projectId": project,
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session D failed: {status} {session}")
            sid = session["id"]
            session_d[side] = sid
            wait_turn(e2e, side, sid, 1)
            for turn_no, (goal, answer) in enumerate([
                ("compact goal two", "compact second"),
                ("compact goal three", "compact third"),
                ("compact goal four", "compact fourth"),
            ], start=2):
                mock.queue(side, [{"content": answer}])
                status, _, sent = e2e.request(side, "POST", f"/sessions/{sid}/turns", {
                    "userInput": goal, "modelId": "openai/gpt-4o",
                })
                if status not in (200, 201):
                    raise RuntimeError(f"{side} session D turn {turn_no} failed: {status} {sent}")
                wait_turn(e2e, side, sid, turn_no)
        time.sleep(0.4)

        paths = {
            "go": [f"{mock.url}/go/v1"] + go.base_paths,
            "rust": [f"{mock.url}/rust/v1"] + rust.base_paths,
        }

        timestamp_space = re.compile(
            r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[+-]\d{2}:\d{2}|Z)?$"
        )

        def norm(value, side):
            if isinstance(value, dict):
                return {k: norm(v, side) for k, v in sorted(value.items())}
            if isinstance(value, list):
                return [norm(v, side) for v in value]
            if isinstance(value, str):
                if timestamp_space.match(value):
                    return "<time>"
                return rd.normalize(value, paths[side])
            return value

        def parse_json(value):
            if isinstance(value, str):
                text = value.strip()
                if not text:
                    return None
                try:
                    return json.loads(text)
                except Exception:
                    return value
            return value

        def rfc(value):
            if isinstance(value, (int, float)):
                return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(value))
            return value

        def snapshot(path, sql, json_fields=(), unix_fields=()):
            out = []
            for row in rows(path, sql):
                obj = {}
                for key, value in row.items():
                    if key in json_fields:
                        value = parse_json(value)
                    if key in unix_fields:
                        value = rfc(value)
                    obj[key] = value
                out.append(obj)
            return out

        def normalized_rows(sql_go, sql_rust, json_fields=(), unix_fields=(), parse_fields=None):
            go_rows = snapshot(go_work, sql_go, json_fields, unix_fields)
            rust_rows = snapshot(rust_product, sql_rust, json_fields, unix_fields)
            # parse_fields differ only in column name; build normalized forms.
            def norm_side(items, side, side_parse_fields):
                result = []
                for item in items:
                    obj = {}
                    for key, value in item.items():
                        if side_parse_fields and key in side_parse_fields:
                            value = parse_json(value)
                        obj[key] = norm(value, side)
                    result.append(obj)
                return sorted(result, key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))
            return norm_side(go_rows, "go", parse_fields.get("go") if parse_fields else None), norm_side(rust_rows, "rust", parse_fields.get("rust") if parse_fields else None)

        go_home = go.home
        rust_home = rust.home
        go_work = os.path.join(go_home, "work.db")
        go_hist = os.path.join(go_home, "history.db")
        if not os.path.isfile(go_hist):
            go_hist = go_work
        rust_product = os.path.join(rust_home, "product.db")
        if not os.path.isfile(rust_product):
            rust_product = os.path.join(rust_home, "data", "product.db")
        rust_agent = os.path.join(rust_home, "data", "agent.db")
        if not os.path.isfile(rust_agent):
            rust_agent = os.path.join(rust_home, "agent.db")
        go_store = os.path.join(go_home, "store.db")
        rust_store = os.path.join(rust_home, "store.db")

        passed = 0
        failures = []

        def compare(label, go_rows, rust_rows):
            nonlocal passed
            if go_rows == rust_rows:
                passed += 1
                print(f"PASS {label}")
            else:
                failures.append(label)
                print(f"FAIL {label}")
                print("  go  :", json.dumps(go_rows, ensure_ascii=False, sort_keys=True)[:30000])
                print("  rust:", json.dumps(rust_rows, ensure_ascii=False, sort_keys=True)[:30000])

        tables = [
            ("db.projects",
             "SELECT id,name,directory,created_at,updated_at FROM projects ORDER BY id",
             "SELECT id,name,directory,created_at,updated_at FROM product_projects ORDER BY id",
             (), ()),
            ("db.sessions",
             "SELECT id,title,project_id,agent_id,model_id,plan_mode,content,status,created_at,updated_at FROM sessions ORDER BY id",
             "SELECT id,title,project_id,agent_id,model_id,plan_mode,content,status,created_at,updated_at FROM product_sessions ORDER BY id",
             (), ()),
            ("db.turns",
             "SELECT id,session_id,project_id,agent_id,status,goal,nested FROM turns ORDER BY id",
             "SELECT id,session_id,project_id,agent_id,status,goal,nested FROM product_turns ORDER BY id",
             (), ()),
            ("db.approvals",
             "SELECT id,session_id,turn_id,tool_name,summary,status,created_at FROM approvals ORDER BY id",
             "SELECT id,session_id,turn_id,tool_name,description AS summary,status,created_at FROM product_approvals ORDER BY id",
             (), ()),
            ("db.pending",
             "SELECT id,session_id,content,attachments_json,position,status,agent_id,model_id,created_at,updated_at FROM pending_messages ORDER BY id",
             "SELECT id,session_id,content,attachments_json,position,status,agent_id,model_id,created_at,updated_at FROM product_pending_messages ORDER BY id",
             ("attachments_json",), ()),
            ("db.memories",
             "SELECT id,scope,scope_id,key,content,updated_at FROM memories ORDER BY id",
             "SELECT id,scope,scope_id,key,content,updated_at FROM product_memories ORDER BY id",
             (), ()),
            ("db.knowledge_bases",
             "SELECT id,name,description,created_at,updated_at FROM knowledge_bases WHERE id != 'kb-office-ir' ORDER BY id",
             "SELECT id,name,description,created_at,updated_at FROM knowledge_bases WHERE id != 'kb-office-ir' ORDER BY id",
             (), ()),
            ("db.knowledge_docs",
             "SELECT id,kb_id,title,rel_path,content,created_at,updated_at FROM knowledge_docs WHERE kb_id != 'kb-office-ir' ORDER BY id",
             "SELECT id,kb_id,title,rel_path,content,created_at,updated_at FROM knowledge_docs WHERE kb_id != 'kb-office-ir' ORDER BY id",
             (), ()),
            ("db.automations",
             "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at FROM automations ORDER BY id",
             "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at FROM product_automations ORDER BY id",
             (), ("created_at", "updated_at", "last_run_at", "next_run_at")),
        ]
        for label, go_sql, rust_sql, json_fields, unix_fields in tables:
            # Go and Rust JSON/column names differ for events only; handle inline.
            go_items = snapshot(go_work, go_sql, json_fields, unix_fields)
            rust_items = snapshot(rust_product, rust_sql, json_fields, unix_fields)
            def finish(items, side):
                return sorted(
                    [{k: norm(v, side) for k, v in item.items()} for item in items],
                    key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True),
                )
            compare(label, finish(go_items, "go"), finish(rust_items, "rust"))

        # Stream events: Go payload column vs Rust payload_json.
        go_events = snapshot(go_hist, "SELECT session_id,turn_id,seq,type,payload AS payload_json,created_at FROM stream_events ORDER BY session_id,seq", ("payload_json",))
        journal_rows = snapshot(rust_agent, "SELECT id,session_id,run_id,type,payload_json,created_at FROM event_journal WHERE flags & 2 != 0 ORDER BY id", ("payload_json",))
        run_rows = snapshot(rust_agent, "SELECT id,request_json FROM runs", ("request_json",))
        run_turns = {row["id"]: row["request_json"].get("external_turn_id", "") for row in run_rows}
        rust_events = []
        timeline_state = {"next": 0, "map": {}, "cursors": {}}
        for row in journal_rows:
            payload = row["payload_json"]
            item = {
                "id": str(row["id"]), "cursor": str(row["id"]),
                "sessionId": row["session_id"], "turnId": run_turns.get(row["run_id"], ""),
                "occurredAt": row["created_at"], "type": row["type"],
                "payload": (payload.get("presentation") or payload) if row["type"] == "user" else payload,
            }
            if row["type"] == "assistant":
                item["blocks"] = []
                if payload.get("reasoning_content"):
                    item["blocks"].append({"type": "thinking", "text": payload["reasoning_content"]})
                if "content" in payload:
                    item["blocks"].append({"type": "text", "text": payload.get("content", "")})
                item["payload"] = None
            elif row["type"] == "tool_result":
                presentation = payload.get("presentation") or {}
                failed = presentation.get("status") == "error" or bool(presentation.get("error"))
                item["type"] = "tool.error" if failed else "tool.completed"
                projected = {"callId": payload.get("call_id", ""), "name": payload.get("name", ""), "status": "error" if failed else "completed"}
                if presentation.get("description"):
                    projected["description"] = presentation["description"]
                if failed:
                    if presentation.get("error"):
                        projected["error"] = presentation["error"]
                elif payload.get("output"):
                    projected["output"] = payload["output"]
                item["payload"] = projected
            rust_events.extend(rd.timeline_item_events(item, timeline_state))
        def finish_items(items, side):
            return sorted(
                [{k: norm(v, side) for k, v in item.items()} for item in items],
                key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True),
            )
        rust_events = [
            {
                "session_id": event["sessionId"], "turn_id": event.get("turnId", ""),
                "payload_json": event.get("payload"), "type": event["type"],
            }
            for event in rust_events
        ]
        def event_rows(items, side):
            return sorted([
                {k: norm(v, side) for k, v in item.items() if k not in ("seq", "createdAt", "created_at")}
                for item in items
            ], key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))
        compare("db.timeline_events", event_rows(go_events, "go"), event_rows(rust_events, "rust"))

        # File changes live in Go's history plane and Rust's product.db.
        go_changes = snapshot(go_hist, "SELECT session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at FROM file_changes ORDER BY session_id,seq")
        rust_changes = snapshot(rust_product, "SELECT session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at FROM product_file_changes ORDER BY session_id,seq")
        compare("db.file_changes", finish_items(go_changes, "go"), finish_items(rust_changes, "rust"))

        # Turn log entries: compare normalized (type, data) pairs.
        go_log = snapshot(go_hist, "SELECT turn_id,seq,type,data FROM turn_log_entries ORDER BY turn_id,seq", ("data",))
        rust_log = snapshot(rust_agent, "SELECT run_id,model_ordinal AS ordinal,type,payload_json AS data FROM event_journal WHERE flags & 1 != 0 ORDER BY run_id,model_ordinal", ("data",))
        def log_rows(items, side):
            out = []
            for item in items:
                data = item["data"]
                if isinstance(data, dict):
                    data = {key: value for key, value in data.items() if key != "presentation"}
                out.append({
                    "type": item["type"],
                    "data": norm(data, side),
                })
            return sorted(out, key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))
        compare("db.turn_log", log_rows(go_log, "go"), log_rows(rust_log, "rust"))

        # Compaction checkpoints: parse checkpoint JSON and normalize ids/times.
        go_cp = snapshot(go_work, "SELECT session_id,data FROM compaction_checkpoints", ("data",))
        rust_cp = snapshot(rust_agent, "SELECT session_id,data_json AS data FROM compaction_checkpoints", ("data",))
        def cp_rows(items, side):
            out = [{"session_id": norm(item["session_id"], side), "data": norm(item["data"], side)} for item in items]
            return sorted(out, key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))
        compare("db.checkpoints", cp_rows(go_cp, "go"), cp_rows(rust_cp, "rust"))

        # Table store rows.
        go_tables = snapshot(go_store, "SELECT scope,scope_id,table_name,row_key,data,created_at,updated_at FROM store_rows", ("data",))
        rust_tables = snapshot(rust_store, "SELECT scope,scope_id,table_name,row_key,data,created_at,updated_at FROM store_rows", ("data",))
        compare("db.table_rows", finish_items(go_tables, "go"), finish_items(rust_tables, "rust"))

        print("\n== SUMMARY ==")
        print(f"passed={passed} failed={len(failures)}")
        for failure in failures:
            print(" -", failure)
        return 1 if failures else 0
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
