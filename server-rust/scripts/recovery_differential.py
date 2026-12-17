#!/usr/bin/env python3
"""Isolated Go/Rust crash-recovery differential.

Creates turns blocked in approval, running-tool and delegated-child approval
states, kills both servers with SIGKILL, restarts them on the same data
directories, and compares recovered sessions/turns/events/DB state.
"""
import argparse
import json
import os
import shutil
import sqlite3
import tempfile
import time

import migration_differential as md
import rest_differential as rd
import turn_differential as td


def wait_event(server, sid, kind, timeout=15):
    deadline = time.time() + timeout
    while time.time() < deadline:
        status, events, _ = server.request("GET", f"/sessions/{sid}/events/poll?since=0")
        if status == 200:
            for event in events or []:
                if event.get("type") == kind:
                    return event
        time.sleep(0.05)
    raise RuntimeError(f"{server.name} event {kind} missing for {sid}")


def rows(path, sql):
    conn = sqlite3.connect(path, timeout=10)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql)]
    finally:
        conn.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    root = tempfile.mkdtemp(prefix="recovery-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="recovery-diff-catalog-")
    go_home = os.path.join(root, "go-home")
    rust_home = os.path.join(root, "rust-home")
    mock = td.MockLlm()
    go = rust = None
    passed = 0
    failures = []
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
        go = md.AppServer("go", args.go_bin, go_home, {}, os.path.join(root, "go-1.log"), init_home=True)
        rust = md.AppServer("rust", args.rust_bin, rust_home, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, os.path.join(root, "rust-1.log"), init_home=True)

        projects = {}
        for side, server in [("go", go), ("rust", rust)]:
            status, _, _ = server.request("POST", "/llm/configs", {
                "provider": "openai", "name": "openai", "apiKey": "test-key",
                "baseUrl": f"{mock.url}/{side}/v1", "defaultProtocolDialect": "openai",
                "models": [{"name": td.CATALOG_MODEL, "enabled": True}],
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} provider config failed: {status}")
            status, project, _ = server.request("POST", "/projects", {
                "name": "Recovery Project", "directory": "",
            })
            if status != 201:
                raise RuntimeError(f"{side} project failed: {status} {project}")
            projects[side] = project["id"]
            status, _, created = server.request("POST", "/agents", {
                "id": "sheller", "name": "Sheller", "description": "Runs shell commands",
                "persona": "Shell specialist", "mode": "subagent",
                "systemPrompt": "You run one shell command.", "steps": 8,
                "skillIds": [], "tools": [{"toolId": "exec_shell", "riskLevel": "low"}],
                "mcpServers": [], "knowledgeIds": [], "canDelegate": False,
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} sheller create failed: {status} {created}")

        # Session A: parent waiting for exec_shell approval.
        session_a = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.queue(side, [
                {"tool_calls": [{"id": "rec-call-shell", "name": "exec_shell", "arguments": {
                    "command": "echo crash-approved",
                }}]},
            ])
            status, session, _ = server.request("POST", "/sessions", {
                "content": "crash during approval", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session A failed: {status} {session}")
            session_a[side] = session["id"]
            wait_event(server, session["id"], "permission.ask")

        # Session B: parent blocked in a running tool.
        session_b = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.queue(side, [
                {"tool_calls": [{"id": "rec-call-sleep", "name": "sleep", "arguments": {
                    "seconds": 30,
                }}]},
            ])
            status, session, _ = server.request("POST", "/sessions", {
                "content": "crash during tool", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session B failed: {status} {session}")
            session_b[side] = session["id"]
            wait_event(server, session["id"], "tool.running")

        # Session C: delegated child waiting for approval.
        session_c = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.queue(side, [
                {"tool_calls": [{"id": "rec-call-delegate", "name": "delegate_agent", "arguments": {
                    "agent_id": "sheller", "goal": "run child shell",
                }}]},
                {"tool_calls": [{"id": "rec-call-child-shell", "name": "exec_shell", "arguments": {
                    "command": "echo child-crash",
                }}]},
            ])
            status, session, _ = server.request("POST", "/sessions", {
                "content": "crash delegated approval", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session C failed: {status} {session}")
            session_c[side] = session["id"]
            wait_event(server, session["id"], "permission.ask")

        # Session D: parent blocked waiting for the LLM response.
        session_d = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.set_match(side, "crash during llm", {
                "delay": 10, "content": "late llm answer",
            })
            before = sum(1 for call in mock.calls if call[0] == side)
            status, session, _ = server.request("POST", "/sessions", {
                "content": "crash during llm", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session D failed: {status} {session}")
            session_d[side] = session["id"]
            wait_event(server, session["id"], "turn.started")
            deadline = time.time() + 10
            while time.time() < deadline:
                if sum(1 for call in mock.calls if call[0] == side) > before:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} llm call did not start")

        # Session E: crash with a persisted pending queued message while a tool runs.
        session_e = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.set_match(side, "crash queued work", {
                "tool_calls": [{"id": "rec-call-queued-sleep", "name": "sleep", "arguments": {
                    "seconds": 30,
                }}],
            })
            status, session, _ = server.request("POST", "/sessions", {
                "content": "crash queued work", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session E failed: {status} {session}")
            session_e[side] = session["id"]
            wait_event(server, session["id"], "tool.running")
            status, _, pending = server.request(
                "POST", f"/sessions/{session['id']}/pending", {"content": "queued across crash"}
            )
            if status not in (200, 201):
                raise RuntimeError(f"{side} session E pending failed: {status} {pending}")

        # Session F: crash during post-turn compaction LLM handoff call.
        session_f = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.queue(side, [
                {"content": "compaction seed answer 1"},
                {"content": "compaction seed answer 2"},
                {"content": "compaction seed answer 3"},
                {"content": "compaction final answer"},
            ])
            status, session, _ = server.request("POST", "/sessions", {
                "content": "compaction seed 1", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session F failed: {status} {session}")
            sid = session["id"]
            session_f[side] = sid

            def wait_turns(expected, label):
                deadline = time.time() + 15
                while time.time() < deadline:
                    status, turns, _ = server.request("GET", f"/sessions/{sid}/turns")
                    if status == 200 and isinstance(turns, list) and len(turns) >= expected:
                        _, sess, _ = server.request("GET", f"/sessions/{sid}")
                        if turns[expected - 1].get("status") != "running" and sess.get("status") != "active":
                            return
                    time.sleep(0.05)
                raise RuntimeError(f"{side} session F {label} timeout")

            wait_turns(1, "turn1")
            for turn_no, goal in [(2, "compaction seed 2"), (3, "compaction seed 3")]:
                status, _, sent = server.request("POST", f"/sessions/{sid}/turns", {
                    "userInput": goal, "modelId": "openai/gpt-4o",
                })
                if status not in (200, 201):
                    raise RuntimeError(f"{side} session F turn {turn_no} failed: {status} {sent}")
                wait_turns(turn_no, f"turn{turn_no}")
            status, cfg, _ = server.request("GET", "/config")
            if status != 200 or not isinstance(cfg, dict):
                raise RuntimeError(f"{side} session F config get failed: {status} {cfg}")
            cfg.setdefault("runtime", {}).setdefault("compaction", {}).update({
                "enabled": True, "triggerRatio": 0.000001, "cutTokens": 1,
            })
            status, _, updated = server.request("PUT", "/config", cfg)
            if status != 200:
                raise RuntimeError(f"{side} session F config put failed: {status} {updated}")
            mock.set_compaction(side, {"delay": 10, "content": "late compaction summary"})
            compact_before = sum(
                1 for call in mock.calls
                if call[0] == side and "compaction handoff for an AI agent" in json.dumps(call[2], ensure_ascii=False)
            )
            status, _, sent = server.request("POST", f"/sessions/{sid}/turns", {
                "userInput": "compaction final", "modelId": "openai/gpt-4o",
            })
            if status not in (200, 201):
                raise RuntimeError(f"{side} session F final turn failed: {status} {sent}")
            deadline = time.time() + 15
            while time.time() < deadline:
                compact_now = sum(
                    1 for call in mock.calls
                    if call[0] == side and "compaction handoff for an AI agent" in json.dumps(call[2], ensure_ascii=False)
                )
                if compact_now > compact_before:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} session F compaction call did not start")
            wait_turns(4, "turn4")

        # Session G: crash while a claimed pending message is draining into a second turn.
        session_g = {}
        for side, server in [("go", go), ("rust", rust)]:
            mock.set_match(side, "queued drain turn", {"delay": 10, "content": "late queued drain answer"})
            mock.queue(side, [
                {"tool_calls": [{"id": "rec-call-drain-sleep", "name": "sleep", "arguments": {
                    "seconds": 2,
                }}]},
                {"content": "drain first answer"},
            ])
            status, session, _ = server.request("POST", "/sessions", {
                "content": "drain seed", "agentId": "team", "projectId": projects[side],
                "modelId": "openai/gpt-4o", "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} session G failed: {status} {session}")
            sid = session["id"]
            session_g[side] = sid
            wait_event(server, sid, "tool.running")
            status, _, pending = server.request(
                "POST", f"/sessions/{sid}/pending", {"content": "queued drain turn"}
            )
            if status not in (200, 201):
                raise RuntimeError(f"{side} session G pending failed: {status} {pending}")
            before = sum(
                1 for call in mock.calls
                if call[0] == side and "queued drain turn" in json.dumps(call[2], ensure_ascii=False)
            )
            deadline = time.time() + 15
            while time.time() < deadline:
                now = sum(
                    1 for call in mock.calls
                    if call[0] == side and "queued drain turn" in json.dumps(call[2], ensure_ascii=False)
                )
                if now > before:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} session G drain LLM call did not start")
            deadline = time.time() + 5
            while time.time() < deadline:
                status, turns, _ = server.request("GET", f"/sessions/{sid}/turns")
                if status == 200 and isinstance(turns, list) and len(turns) >= 2:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"{side} session G second turn row missing")
        time.sleep(0.3)

        # SIGKILL both servers while all turns are blocked or compaction is in flight.
        go.stop(kill=True)
        rust.stop(kill=True)
        go = rust = None
        time.sleep(0.2)
        for side in ("go", "rust"):
            mock.set_compaction(side, {"content": "resumed compaction summary"})
            mock.set_match(side, "crash during llm", {
                "content": "resumed after llm crash",
            })
            mock.set_match(side, "crash queued work", {
                "content": "resumed queued turn",
            })
            mock.set_match(side, "queued across crash", {
                "content": "queued reply after crash",
            })
            mock.set_match(side, "queued drain turn", {
                "content": "resumed queued drain answer",
            })

        # Restart on the same homes.
        go = md.AppServer("go", args.go_bin, go_home, {}, os.path.join(root, "go-2.log"), init_home=False)
        rust = md.AppServer("rust", args.rust_bin, rust_home, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, os.path.join(root, "rust-2.log"), init_home=False)
        deadline = time.time() + 15
        while time.time() < deadline:
            ready = True
            for side, server in [("go", go), ("rust", rust)]:
                for sid, min_turns in [(session_d[side], 1), (session_e[side], 2), (session_g[side], 2)]:
                    status, session, _ = server.request("GET", f"/sessions/{sid}")
                    _, turns, _ = server.request("GET", f"/sessions/{sid}/turns")
                    if status != 200 or not isinstance(turns, list) or len(turns) < min_turns:
                        ready = False
                        break
                    if any(turn.get("status") == "running" for turn in turns) or session.get("status") == "active":
                        ready = False
                        break
                if not ready:
                    break
            if ready:
                break
            time.sleep(0.1)
        time.sleep(0.4)

        base_paths = {
            "go": [f"{mock.url}/go/v1", go_home, f"127.0.0.1:{go.port}"],
            "rust": [f"{mock.url}/rust/v1", rust_home, f"127.0.0.1:{rust.port}"],
        }

        def normalize(value, side):
            return rd.normalize(value, base_paths[side])

        def compare(label, go_value, rust_value):
            nonlocal passed
            g = normalize(go_value, "go")
            r = normalize(rust_value, "rust")
            if g == r:
                passed += 1
                print(f"PASS {label}")
            else:
                failures.append(label)
                print(f"FAIL {label}")
                print("  go  :", json.dumps(g, ensure_ascii=False, sort_keys=True)[:20000])
                print("  rust:", json.dumps(r, ensure_ascii=False, sort_keys=True)[:20000])

        def canonical_events(events):
            out = []
            for event in events or []:
                item = {k: v for k, v in event.items() if k not in ("seq", "createdAt")}
                out.append(item)
            return sorted(out, key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))

        for name, sessions in [("approval", session_a), ("running", session_b), ("delegate", session_c), ("llm", session_d), ("queued", session_e), ("compaction", session_f), ("drain", session_g)]:
            for suffix, path in [("session", ""), ("turns", "/turns"), ("events", "/events/poll?since=0"), ("pending", "/pending"), ("usage", "/usage")]:
                gs, gb, _ = go.request("GET", f"/sessions/{sessions['go']}{path}")
                rs, rb, _ = rust.request("GET", f"/sessions/{sessions['rust']}{path}")
                if gs != rs:
                    failures.append(f"recovery.{name}.{suffix}.status")
                    print(f"FAIL recovery.{name}.{suffix}.status go={gs} rust={rs}")
                    continue
                if suffix == "events":
                    compare(f"recovery.{name}.{suffix}", canonical_events(gb), canonical_events(rb))
                else:
                    compare(f"recovery.{name}.{suffix}", gb, rb)

        # Approvals observed through events and raw DB statuses.
        for name, sessions in [("approval", session_a), ("delegate", session_c)]:
            go_events = go.request("GET", f"/sessions/{sessions['go']}/events/poll?since=0")[1]
            rust_events = rust.request("GET", f"/sessions/{sessions['rust']}/events/poll?since=0")[1]
            go_approval = None
            rust_approval = None
            for event in go_events or []:
                if event.get("type") == "permission.ask":
                    go_approval = event.get("payload", {}).get("approvalId")
                    break
            for event in rust_events or []:
                if event.get("type") == "permission.ask":
                    rust_approval = event.get("payload", {}).get("approvalId")
                    break
            if go_approval and rust_approval:
                gs, gb, _ = go.request("POST", f"/approvals/{go_approval}/decide", {"approved": True, "scope": "once"})
                rs, rb, _ = rust.request("POST", f"/approvals/{rust_approval}/decide", {"approved": True, "scope": "once"})
                compare(f"recovery.{name}.stale_approval", {"status": gs, "body": gb}, {"status": rs, "body": rb})
            else:
                failures.append(f"recovery.{name}.approval_id")
                print(f"FAIL recovery.{name}.approval_id go={go_approval} rust={rust_approval}")

        # Raw SQLite approval/session/turn state after recovery.
        go_work = os.path.join(go_home, "work.db")
        rust_product = os.path.join(rust_home, "data", "product.db")
        if not os.path.isfile(rust_product):
            rust_product = os.path.join(rust_home, "product.db")

        def norm_rows(items, side):
            out = []
            for item in items:
                out.append({k: normalize(v, side) for k, v in item.items()})
            return sorted(out, key=lambda x: json.dumps(x, ensure_ascii=False, sort_keys=True))

        go_approvals = rows(go_work, "SELECT status FROM approvals ORDER BY id")
        rust_approvals = rows(rust_product, "SELECT status FROM product_approvals ORDER BY id")
        compare("recovery.db.approval_statuses", go_approvals, rust_approvals)

        go_turns = rows(go_work, "SELECT id,session_id,agent_id,status,goal,nested FROM turns ORDER BY id")
        rust_turns = rows(rust_product, "SELECT id,session_id,agent_id,status,goal,nested FROM product_turns ORDER BY id")
        compare("recovery.db.turns", norm_rows(go_turns, "go"), norm_rows(rust_turns, "rust"))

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
        shutil.rmtree(root, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
