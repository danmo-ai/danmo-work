#!/usr/bin/env python3
"""Go/Rust sandbox status and seatbelt exec_shell runtime differential."""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import http.server

import rest_differential as rd
import turn_differential as td


class StaticHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"sandbox-net-ok"
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def sanitize_tool_events(server, session_id):
    status, payload, _ = server.request("GET", f"/sessions/{session_id}/events/poll?since=0")
    if status != 200:
        raise RuntimeError(f"events poll failed: {status}")
    events = json.loads(payload.decode("utf-8"))
    normalized = rd.normalize(events, server.base_paths)
    out = []
    for event in normalized:
        if not isinstance(event, dict):
            continue
        if "tool" not in str(event.get("type") or ""):
            continue
        for key in ("sessionId", "turnId", "createdAt"):
            if isinstance(event.get(key), str):
                event[key] = "<" + key + ">"
        out.append(event)
    return out


def podman_containers():
    try:
        result = subprocess.run(
            ["podman", "ps", "-a", "--format", "{{.Names}}"],
            capture_output=True, text=True, timeout=15,
        )
    except Exception:
        return set()
    if result.returncode != 0:
        return set()
    return {line.strip() for line in result.stdout.splitlines() if line.strip()}


def podman_inspect_limits(project_id):
    names = [name for name in podman_containers() if project_id in name]
    if not names:
        return None
    result = subprocess.run(
        ["podman", "inspect", names[0]],
        capture_output=True, text=True, timeout=15,
    )
    if result.returncode != 0:
        return None
    try:
        data = json.loads(result.stdout)
    except Exception:
        return None
    if not isinstance(data, list) or not data:
        return None
    host = data[0].get("HostConfig") or {}
    return {
        "nanoCpus": host.get("NanoCpus"),
        "memory": host.get("Memory"),
        "pidsLimit": host.get("PidsLimit"),
        "networkMode": host.get("NetworkMode"),
    }


def normalize_status(body):
    body = json.loads(json.dumps(body))
    if isinstance(body.get("allowlistProxy"), str):
        body["allowlistProxy"] = re.sub(r"127\.0\.0\.1:\d+", "127.0.0.1:<port>", body["allowlistProxy"])
    return body


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="sandbox-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="sandbox-diff-catalog-")
    repo_root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    workspace_root = tempfile.mkdtemp(prefix="sandbox-work-", dir=os.path.join(repo_root, "out", "run"))
    mock = td.MockLlm()
    go = rust = None
    static_server = None
    containers_before = podman_containers() if subprocess.run(
        ["podman", "info"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ).returncode == 0 else None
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
        static_server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StaticHandler)
        static_port = static_server.server_address[1]
        threading.Thread(target=static_server.serve_forever, daemon=True).start()

        common_env = {"WORK_SANDBOX_ENABLED": "true"}
        go_env = dict(common_env)
        go_env.update({
            "PATH": os.environ.get("PATH", ""),
        })
        rust_env = dict(common_env)
        rust_env.update({
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "PATH": os.environ.get("PATH", ""),
        })
        go = rd.Server("go", args.go_bin, go_env, [], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, rust_env, [], os.path.join(tmp, "rust.log"))
        e2e = td.E2E(go, rust, mock)

        def setup_side(side, mock):
            status, _, _ = e2e.request(side, "POST", "/llm/configs", {
                "provider": "openai",
                "name": "openai",
                "apiKey": "test-key",
                "baseUrl": f"{mock.url}/{side}/v1",
                "defaultProtocolDialect": "openai",
                "models": [{"name": td.CATALOG_MODEL, "enabled": True}],
            })
            if status != 201:
                raise RuntimeError(f"{side} config setup failed: {status}")
            workdir = os.path.join(workspace_root, side, "project")
            os.makedirs(workdir, exist_ok=True)
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": f"Sandbox-{side}",
                "directory": workdir,
            })
            if status != 201:
                raise RuntimeError(f"{side} project setup failed: {status} {project}")
            return project["id"]

        go_project = setup_side("go", mock)
        rust_project = setup_side("rust", mock)
        default_projects = {"go": go_project, "rust": rust_project}

        def create_extra_project(side, suffix):
            workdir = os.path.join(workspace_root, side, suffix)
            os.makedirs(workdir, exist_ok=True)
            status, _, project = e2e.request(side, "POST", "/projects", {
                "name": f"Sandbox-{side}-{suffix}",
                "directory": workdir,
            })
            if status != 201:
                raise RuntimeError(f"{side} project {suffix} setup failed: {status} {project}")
            return project["id"]
        passed = 0
        failures = []

        def compare(label, go_value, rust_value, limit=12000):
            nonlocal passed
            if go_value == rust_value:
                passed += 1
                print(f"PASS {label}")
            else:
                failures.append(label)
                print(f"FAIL {label}")
                print("  go  :", json.dumps(go_value, ensure_ascii=False, sort_keys=True)[:limit])
                print("  rust:", json.dumps(rust_value, ensure_ascii=False, sort_keys=True)[:limit])

        def set_sandbox(label, values):
            bodies = {}
            for side in ("go", "rust"):
                status, _, cfg = e2e.request(side, "GET", "/config")
                if status != 200:
                    raise RuntimeError(f"{side} config get failed: {status}")
                runtime = cfg.setdefault("runtime", {})
                sandbox = runtime.setdefault("sandbox", {})
                sandbox.update(values)
                status, _, updated = e2e.request(side, "PUT", "/config", cfg)
                if status != 200:
                    raise RuntimeError(f"{side} config put failed: {status} {updated}")
                status, body, _ = e2e.request(side, "GET", "/sandbox/status")
                if status != 200:
                    raise RuntimeError(f"{side} sandbox status failed: {status} {body}")
                bodies[side] = body
            compare(f"sandbox.status.{label}", normalize_status(bodies["go"]), normalize_status(bodies["rust"]))

        def finish_with_approvals(side, sid, timeout=120.0):
            deadline = time.time() + timeout
            decided = set()
            while time.time() < deadline:
                _, _, events = e2e.request(side, "GET", f"/sessions/{sid}/events/poll?since=0")
                for event in events or []:
                    if event.get("type") != "permission.ask":
                        continue
                    approval_id = (event.get("payload") or {}).get("approvalId")
                    if not approval_id or approval_id in decided:
                        continue
                    decided.add(approval_id)
                    status, _, body = e2e.request(
                        side, "POST", f"/approvals/{approval_id}/decide",
                        {"approved": True, "scope": "once"},
                    )
                    if status != 200:
                        raise RuntimeError(f"{side} approval {approval_id} failed: {status} {body}")
                _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                _, _, session = e2e.request(side, "GET", f"/sessions/{sid}")
                if (
                    isinstance(turns, list) and turns
                    and turns[-1].get("status") != "running"
                    and session.get("status") != "active"
                ):
                    return
                time.sleep(0.05)
            raise RuntimeError(f"{side} sandbox turn did not finish")

        def run_exec(label, commands, project_ids=None):
            responses = [{"tool_calls": [{"id": f"{label}-{index}", "name": "exec_shell", "arguments": {"command": command}}]}
                         for index, command in enumerate(commands)]
            responses.append({"content": "sandbox done"})
            sessions = {}
            results = {}
            for side in ("go", "rust"):
                project = (project_ids or default_projects)[side]
                mock.queue(side, responses)
                status, _, raw = e2e.request(side, "POST", "/sessions", {
                    "content": f"run sandbox {label}",
                    "agentId": "team",
                    "projectId": project,
                    "modelId": f"openai/{td.CATALOG_MODEL}",
                    "skipAutoTitle": True,
                })
                if status != 201:
                    raise RuntimeError(f"{side} create session failed: {status} {raw}")
                sid = raw["id"]
                sessions[side] = sid
                finish_with_approvals(side, sid)
                results[side] = sanitize_tool_events(
                    go if side == "go" else rust, sid
                )
            compare(f"sandbox.exec.{label}", results["go"], results["rust"], limit=16000)
            results["sessions"] = sessions
            return results

        def tool_value(events, call_id):
            for event in events:
                payload = event.get("payload") or {}
                if payload.get("callId") != call_id:
                    continue
                if payload.get("status") == "completed":
                    return payload.get("output")
                if payload.get("status") == "error":
                    return payload.get("error")
            return None

        def permission_events(server, session_id):
            status, payload, _ = server.request(
                "GET", f"/sessions/{session_id}/events/poll?since=0"
            )
            if status != 200:
                raise RuntimeError(f"events poll failed: {status}")
            events = json.loads(payload.decode("utf-8"))
            out = []
            for event in events:
                if not isinstance(event, dict):
                    continue
                if event.get("type") not in ("permission.ask", "permission.decided"):
                    continue
                payload = event.get("payload") or {}
                item = {"type": event.get("type")}
                for key in ("callId", "reason", "tool", "approved", "scope"):
                    if key in payload:
                        item[key] = payload[key]
                out.append(item)
            return out

        def expect_outputs(label, results, expected):
            values = {
                side: {call_id: tool_value(results[side], call_id) for call_id in expected}
                for side in ("go", "rust")
            }
            compare(f"sandbox.expect.{label}", values["go"], {call_id: expected_value for call_id, expected_value in expected.items()})
            compare(f"sandbox.expect.{label}.rust", values["rust"], {call_id: expected_value for call_id, expected_value in expected.items()})

        # Startup status with clean home.
        bodies = {}
        for side in ("go", "rust"):
            status, body, _ = e2e.request(side, "GET", "/sandbox/status")
            if status != 200:
                raise RuntimeError(f"{side} startup sandbox status failed: {status} {body}")
            bodies[side] = body
        compare("sandbox.status.startup", normalize_status(bodies["go"]), normalize_status(bodies["rust"]))

        # 1. workspace-write + network deny on seatbelt.
        set_sandbox("workspace_write_deny", {
            "enabled": True, "mode": "workspace-write", "network": "deny",
            "backend": "auto", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("write_deny", [
            "echo inside-ok > inside.txt; cat inside.txt",
            "echo outside-nope > ../outside-dq.txt 2>/dev/null; if [ -e ../outside-dq.txt ]; then echo outside-leaked; else echo outside-blocked; fi",
            "cat /etc/hosts >/dev/null && echo read-ok",
            f"curl -sS -m 2 http://127.0.0.1:{static_port}/ 2>/dev/null && echo net-open || echo net-blocked",
        ])
        expect_outputs("write_deny", results, {
            "write_deny-0": "inside-ok",
            "write_deny-1": "sh: ../outside-dq.txt: Operation not permitted\noutside-blocked",
            "write_deny-2": "read-ok",
            "write_deny-3": "sandbox-net-oknet-open",
        })
        for side in ("go", "rust"):
            leaked = os.path.join(workspace_root, side, "outside-dq.txt")
            compare(f"sandbox.file.outside_absent.{side}", os.path.exists(leaked), False)

        # 1b. autoApprove must never skip dangerous_command or unsandboxed.
        def set_auto_approve(value):
            for side in ("go", "rust"):
                status, _, cfg = e2e.request(side, "GET", "/config")
                if status != 200:
                    raise RuntimeError(f"{side} config get failed: {status}")
                cfg.setdefault("runtime", {})["autoApprove"] = value
                status, _, updated = e2e.request(side, "PUT", "/config", cfg)
                if status != 200:
                    raise RuntimeError(f"{side} config autoApprove failed: {status} {updated}")

        set_auto_approve(True)
        set_sandbox("auto_approve", {
            "enabled": True, "mode": "workspace-write", "network": "deny",
            "backend": "auto", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("approve", [
            "rm -rf /tmp/dq-sandbox-does-not-exist-xyz; echo dangerous-ok",
            f"curl -sS -m 2 http://127.0.0.1:{static_port}/ 2>/dev/null && echo net-open || echo net-blocked",
        ])
        expect_outputs("approve", results, {
            "approve-0": "dangerous-ok",
            "approve-1": "sandbox-net-oknet-open",
        })
        for side, server in (("go", go), ("rust", rust)):
            perms = permission_events(server, results["sessions"][side])
            compare(f"sandbox.approve.permission.{side}", perms, [
                {"type": "permission.ask", "callId": "approve-0", "tool": "exec_shell", "reason": "dangerous_command"},
                {"type": "permission.decided", "approved": True, "scope": "once"},
            ])
        set_auto_approve(False)

        # 2. read-only + network allow on seatbelt.
        set_sandbox("read_only_allow", {
            "enabled": True, "mode": "read-only", "network": "allow",
            "backend": "seatbelt", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("read_only", [
            "cat inside.txt",
            "echo read-only-nope > read-only.txt 2>/dev/null; if [ -e read-only.txt ]; then echo ro-leaked; else echo ro-blocked; fi",
            f"curl -sS -m 3 http://127.0.0.1:{static_port}/",
        ])
        expect_outputs("read_only", results, {
            "read_only-0": "inside-ok",
            "read_only-1": "sh: read-only.txt: Operation not permitted\nro-blocked",
            "read_only-2": "sandbox-net-ok",
        })
        for side in ("go", "rust"):
            leaked = os.path.join(workspace_root, side, "project", "read-only.txt")
            compare(f"sandbox.file.read_only_absent.{side}", os.path.exists(leaked), False)

        # 3. workspace-write + network allow.
        set_sandbox("workspace_write_allow", {
            "enabled": True, "mode": "workspace-write", "network": "allow",
            "backend": "seatbelt", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("network_allow", [
            f"curl -sS -m 3 http://127.0.0.1:{static_port}/",
            "echo second-write > second.txt; cat second.txt",
        ])
        expect_outputs("network_allow", results, {
            "network_allow-0": "sandbox-net-ok",
            "network_allow-1": "second-write",
        })

        # 4. allowlist with 127.0.0.1.
        set_sandbox("allowlist_loopback", {
            "enabled": True, "mode": "workspace-write", "network": "allowlist",
            "backend": "auto", "profile": "cli", "allowlistDomains": ["127.0.0.1"],
        })
        results = run_exec("allowlist_ok", [
            "if printenv HTTP_PROXY | grep -q '^http://127.0.0.1:'; then echo proxy-injected; else echo proxy-missing; fi",
            f"curl -sS -m 4 http://127.0.0.1:{static_port}/",
        ])
        expect_outputs("allowlist_ok", results, {
            "allowlist_ok-0": "proxy-injected",
            "allowlist_ok-1": "host not allowlisted",
        })

        # 5. allowlist with empty domains fails closed.
        set_sandbox("allowlist_empty", {
            "enabled": True, "mode": "workspace-write", "network": "allowlist",
            "backend": "auto", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("allowlist_empty", [
            f"curl -sS -m 2 http://127.0.0.1:{static_port}/ 2>/dev/null && echo net-open || echo net-blocked",
        ])
        expect_outputs("allowlist_empty", results, {
            "allowlist_empty-0": "net-blocked",
        })

        # 6. host-weak backend.
        set_sandbox("host_weak", {
            "enabled": True, "mode": "workspace-write", "network": "deny",
            "backend": "host-weak", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("host_weak", ["echo host-weak-ok"])
        expect_outputs("host_weak", results, {"host_weak-0": "host-weak-ok"})

        # 6b. OCI container backend (podman) when available.
        podman_extra_projects = {"go": [], "rust": []}
        if subprocess.run(["podman", "info"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            set_sandbox("podman_workspace", {
                "enabled": True, "mode": "workspace-write", "network": "allow",
                "backend": "podman", "profile": "cli",
                "image": "localhost/danmo-work-env:bundled", "allowlistDomains": [],
            })
            results = run_exec("podman", [
                "echo container-ok > container.txt; cat container.txt",
                "echo second-ok",
            ])
            expect_outputs("podman", results, {
                "podman-0": "container-ok",
                "podman-1": "second-ok",
            })
            for side in ("go", "rust"):
                container_file = os.path.join(workspace_root, side, "project", "container.txt")
                compare(f"sandbox.podman.workspace_file.{side}", os.path.exists(container_file), True)
            bodies = {}
            for side in ("go", "rust"):
                status, body, _ = e2e.request(side, "GET", "/environment/status")
                if status != 200:
                    raise RuntimeError(f"{side} environment status failed: {status} {body}")
                bodies[side] = body
            compare("sandbox.environment.podman", bodies["go"], bodies["rust"])

            mount_projects = {
                side: create_extra_project(side, "mount-project")
                for side in ("go", "rust")
            }
            for side in ("go", "rust"):
                podman_extra_projects[side].append(mount_projects[side])
            set_sandbox("podman_mount", {
                "enabled": True, "mode": "workspace-write", "network": "allow",
                "backend": "podman", "profile": "cli",
                "image": "localhost/danmo-work-env:bundled", "allowlistDomains": [],
                "workspaceMount": "/workspace",
            })
            results = run_exec("podman_mount", [
                "pwd; echo mounted-ok > mounted.txt; cat mounted.txt",
            ], project_ids=mount_projects)
            expect_outputs("podman_mount", results, {
                "podman_mount-0": "/workspace\nmounted-ok",
            })
            for side in ("go", "rust"):
                mounted_file = os.path.join(workspace_root, side, "mount-project", "mounted.txt")
                compare(f"sandbox.podman.mount_file.{side}", os.path.exists(mounted_file), True)

            deny_projects = {
                side: create_extra_project(side, "deny-project")
                for side in ("go", "rust")
            }
            for side in ("go", "rust"):
                podman_extra_projects[side].append(deny_projects[side])
            set_sandbox("podman_deny", {
                "enabled": True, "mode": "workspace-write", "network": "deny",
                "backend": "podman", "profile": "cli",
                "image": "localhost/danmo-work-env:bundled", "allowlistDomains": [],
                "workspaceMount": "",
                "resources": {"cpus": "1", "memory": "256m", "pids": 64},
            })
            results = run_exec("podman_deny", [
                "echo deny-ok > deny.txt; cat deny.txt",
                f"python3 -c 'import socket; socket.create_connection((\"127.0.0.1\", {static_port}), 1)' 2>/dev/null && echo net-open || echo net-blocked",
            ], project_ids=deny_projects)
            expect_outputs("podman_deny", results, {
                "podman_deny-0": "deny-ok",
                "podman_deny-1": "net-blocked",
            })
            for side in ("go", "rust"):
                deny_file = os.path.join(workspace_root, side, "deny-project", "deny.txt")
                compare(f"sandbox.podman.deny_file.{side}", os.path.exists(deny_file), True)
            inspect = {
                side: podman_inspect_limits(deny_projects[side])
                for side in ("go", "rust")
            }
            compare("sandbox.podman.deny_limits", inspect["go"], inspect["rust"])
            for side in ("go", "rust"):
                limits = inspect[side] or {}
                compare(f"sandbox.podman.deny_resources.{side}", {
                    "nanoCpus": limits.get("nanoCpus"),
                    "memory": limits.get("memory"),
                    "pidsLimit": limits.get("pidsLimit"),
                    "networkMode": limits.get("networkMode"),
                }, {
                    "nanoCpus": 1000000000,
                    "memory": 268435456,
                    "pidsLimit": 64,
                    "networkMode": "none",
                })

            allowlist_projects = {
                side: create_extra_project(side, "allowlist-project")
                for side in ("go", "rust")
            }
            for side in ("go", "rust"):
                podman_extra_projects[side].append(allowlist_projects[side])
            set_sandbox("podman_allowlist", {
                "enabled": True, "mode": "workspace-write", "network": "allowlist",
                "backend": "podman", "profile": "cli",
                "image": "localhost/danmo-work-env:bundled",
                "allowlistDomains": ["example.com"], "workspaceMount": "",
            })
            results = run_exec("podman_allowlist", [
                "if printenv HTTP_PROXY | grep -q '^http://127.0.0.1:'; then echo proxy-injected; else echo proxy-missing; fi",
                "curl -fsS -m 4 http://not-allowed.example/ 2>/dev/null && echo net-open || echo host-blocked",
            ], project_ids=allowlist_projects)
            expect_outputs("podman_allowlist", results, {
                "podman_allowlist-0": "proxy-injected",
                "podman_allowlist-1": "host-blocked",
            })

        # 7. unknown backend falls back to host-weak.
        set_sandbox("unknown_backend", {
            "enabled": True, "mode": "workspace-write", "network": "deny",
            "backend": "bogus", "profile": "cli", "allowlistDomains": [],
        })

        # 8. disabled.
        set_sandbox("disabled", {
            "enabled": False, "mode": "workspace-write", "network": "deny",
            "backend": "auto", "profile": "cli", "allowlistDomains": [],
        })
        results = run_exec("disabled", ["echo disabled-ok"])
        expect_outputs("disabled", results, {"disabled-0": "disabled-ok"})

        # 9. danger-full-access reports direct host execution.
        set_sandbox("danger_full_access", {
            "enabled": True, "mode": "danger-full-access", "network": "allow",
            "backend": "auto", "profile": "cli", "allowlistDomains": [],
        })

        if containers_before is not None:
            set_sandbox("podman_teardown", {
                "enabled": True, "mode": "workspace-write", "network": "allow",
                "backend": "podman", "profile": "cli",
                "image": "localhost/danmo-work-env:bundled", "allowlistDomains": [],
                "workspaceMount": "",
            })
            all_projects = {
                "go": [go_project] + podman_extra_projects["go"],
                "rust": [rust_project] + podman_extra_projects["rust"],
            }
            for side in ("go", "rust"):
                for project in all_projects[side]:
                    status, body, _ = e2e.request(side, "DELETE", f"/projects/{project}")
                    compare(f"sandbox.podman.teardown_status.{side}.{project == all_projects[side][-1]}", status, 200)
            names = podman_containers()
            for side in ("go", "rust"):
                for project in all_projects[side]:
                    compare(
                        f"sandbox.podman.teardown_container.{side}.{project == all_projects[side][-1]}",
                        any(project in name for name in names),
                        False,
                    )

        print("\n== SUMMARY ==")
        print(f"passed={passed} failed={len(failures)}")
        if failures:
            print("failed checks:", ", ".join(failures))
        return 0 if not failures else 1
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        if static_server:
            static_server.shutdown()
        mock.stop()
        if containers_before is not None:
            for name in podman_containers() - containers_before:
                subprocess.run(["podman", "rm", "-f", name],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)
        shutil.rmtree(workspace_root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
