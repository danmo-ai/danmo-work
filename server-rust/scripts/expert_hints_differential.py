#!/usr/bin/env python3
"""Go/Rust delegation expert-context differential (codegraph + github hints)."""
import argparse
import json
import os
import shutil
import stat
import tempfile
import time

import rest_differential as rd
import turn_differential as td


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="expert-hints-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="expert-hints-catalog-")
    mock = td.MockLlm()
    fake_gh = os.path.join(tmp, "fake-gh")
    fake_git = os.path.join(tmp, "fake-git")
    for path in (fake_gh, fake_git):
        with open(path, "w") as handle:
            handle.write("#!/bin/sh\nexit 0\n")
        os.chmod(path, os.stat(path).st_mode | stat.S_IEXEC)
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

        go_env = {"WORK_GH_BIN": fake_gh, "WORK_GIT_BIN": fake_git}
        rust_env = {
            "WORK_GH_BIN": fake_gh,
            "WORK_GIT_BIN": fake_git,
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }

        def prepare(env):
            def inner(home):
                env["HOME"] = home
            return inner

        go = rd.Server(
            "go", args.go_bin, go_env, [mock.url],
            os.path.join(tmp, "go.log"), prepare=prepare(go_env),
        )
        rust = rd.Server(
            "rust", args.rust_bin, rust_env, [mock.url],
            os.path.join(tmp, "rust.log"), prepare=prepare(rust_env),
        )
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)

        codegraph_agent = {
            "id": "codegraph",
            "name": "CodeGraph",
            "description": "code graph specialist",
            "persona": "codegraph persona",
            "mode": "subagent",
            "systemPrompt": "CodeGraph worker.",
            "steps": 6,
            "skillIds": [],
            "tools": [],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        }
        for side in ("go", "rust"):
            status, _, body = e2e.request(side, "POST", "/agents", codegraph_agent)
            if status not in (200, 201):
                raise RuntimeError(f"{side} codegraph agent create failed: {status} {body}")
            status2, _, body2 = e2e.request(side, "GET", "/agents/github")
            if status2 != 200:
                raise RuntimeError(f"{side} github agent missing: {status2} {body2}")

        def run_delegate_scenario(label, worker_id, goal, responses):
            sessions = {}
            for side, project in [("go", go_project), ("rust", rust_project)]:
                mock.queue(side, responses(worker_id, goal))
                status, _, session = e2e.request(side, "POST", "/sessions", {
                    "content": f"{label} task",
                    "agentId": "team",
                    "projectId": project,
                    "modelId": "openai/gpt-4o",
                    "skipAutoTitle": True,
                })
                if status != 201:
                    raise RuntimeError(f"{side} {label} session failed: {status} {session}")
                sid = session["id"]
                sessions[side] = sid
                deadline = time.time() + 20
                turns = []
                while time.time() < deadline:
                    _, _, turns = e2e.request(side, "GET", f"/sessions/{sid}/turns")
                    _, _, state = e2e.request(side, "GET", f"/sessions/{sid}")
                    if (
                        turns
                        and len(turns) >= 2
                        and all(turn.get("status") != "running" for turn in turns)
                        and state.get("status") != "active"
                    ):
                        break
                    time.sleep(0.05)
                else:
                    raise RuntimeError(f"{side} {label} turn did not settle: {turns}")
                time.sleep(0.1)
            go_data = e2e.collect_session("go", go_project, sessions["go"])
            rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
            for key in go_data:
                e2e.compare(f"{label}.{key}", go_data[key], rust_data[key])
            go_child = next((turn for turn in go_data["turns"] if turn.get("nested")), None)
            rust_child = next((turn for turn in rust_data["turns"] if turn.get("nested")), None)
            if not go_child or not rust_child or not go_child["goal"].endswith(f"\n\n{goal}"):
                raise RuntimeError(f"{label} child goal missing expected suffix: {go_child}")
            return go_child, rust_child

        def delegate_responses(worker_id, goal):
            return [
                {"tool_calls": [{"id": f"call-{worker_id}-1", "name": "delegate_agent", "arguments": {
                    "agent_id": worker_id,
                    "goal": goal,
                }}]},
                {"content": f"{worker_id} child done"},
                {"content": f"{worker_id} parent done"},
            ]

        go_cg_child, rust_cg_child = run_delegate_scenario(
            "codegraph",
            "codegraph",
            "map auth flow",
            delegate_responses,
        )
        e2e.compare(
            "codegraph.hint.prefix",
            "[codegraph-index: failed] projectPath=" in go_cg_child["goal"],
            "[codegraph-index: failed] projectPath=" in rust_cg_child["goal"],
        )

        go_gh_child, rust_gh_child = run_delegate_scenario(
            "github",
            "github",
            "inspect prs",
            delegate_responses,
        )
        e2e.compare(
            "github.hint.prefix",
            go_gh_child["goal"].startswith(
                f"[github-access: gh] MCP not configured — use exec_shell → gh (bin={fake_gh}); verify with gh auth status before mutating. Configure the builtin github connector (PAT/OAuth) to enable MCP.\n\n"
            ),
            rust_gh_child["goal"].startswith(
                f"[github-access: gh] MCP not configured — use exec_shell → gh (bin={fake_gh}); verify with gh auth status before mutating. Configure the builtin github connector (PAT/OAuth) to enable MCP.\n\n"
            ),
        )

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
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
