#!/usr/bin/env python3
"""Go/Rust plugin hooks runtime differential (builtin hook execution)."""
import argparse
import json
import os
import re
import shutil
import stat
import tempfile
import time

import rest_differential as rd
import turn_differential as td


def write_script(path, body):
    with open(path, "w") as handle:
        handle.write(body)
    os.chmod(path, os.stat(path).st_mode | stat.S_IEXEC)


def install_hook_plugin(home):
    plugins_dir = os.path.join(home, "plugins")
    installed = {"plugins": {}}

    # Builtin plugin with userPromptSubmit + subagentStart hooks.
    hook_root = os.path.join(plugins_dir, "hooktest")
    os.makedirs(hook_root, exist_ok=True)
    with open(os.path.join(hook_root, "plugin.json"), "w") as handle:
        json.dump({"name": "hooktest", "version": "1.0.0", "description": "hook test"}, handle)
    hooks_config = {
        "version": 1,
        "hooks": {
            "userPromptSubmit": [
                {
                    "matcher": "hookagent",
                    "hooks": [
                        {
                            "type": "command",
                            "command": '"${PLUGIN_DIR}/main.sh"',
                            "timeoutSec": 5,
                        },
                        {
                            "type": "command",
                            "command": '"${PLUGIN_DIR}/fail.sh"',
                            "timeoutSec": 5,
                        },
                    ],
                },
                {
                    "matcher": "otheragent",
                    "hooks": [
                        {
                            "type": "command",
                            "command": '"${PLUGIN_DIR}/never.sh"',
                        }
                    ],
                },
            ],
            "subagentStart": [
                {
                    "matcher": "hookworker",
                    "hooks": [
                        {
                            "type": "command",
                            "command": '"${PLUGIN_DIR}/sub.sh"',
                            "timeoutSec": 5,
                        }
                    ],
                }
            ],
        },
    }
    with open(os.path.join(hook_root, "hooks.json"), "w") as handle:
        json.dump(hooks_config, handle)
    write_script(
        os.path.join(hook_root, "main.sh"),
        "#!/bin/sh\n"
        'cat > "$(dirname "$0")/stdin-main.json"\n'
        "printf '%s' '{\"additionalContext\":\"main hook context\"}'\n",
    )
    write_script(
        os.path.join(hook_root, "sub.sh"),
        "#!/bin/sh\n"
        'cat > "$(dirname "$0")/stdin-sub.json"\n'
        "printf '%s' '{\"additionalContext\":\"sub hook context\"}'\n",
    )
    write_script(
        os.path.join(hook_root, "fail.sh"),
        "#!/bin/sh\n"
        'cat > "$(dirname "$0")/stdin-fail.json"\n'
        "printf '%s' 'not-json'\n",
    )
    write_script(
        os.path.join(hook_root, "never.sh"),
        "#!/bin/sh\n"
        'cat > "$(dirname "$0")/stdin-never.json"\n'
        "printf '%s' '{\"additionalContext\":\"wrong matcher\"}'\n",
    )
    installed["plugins"]["hooktest"] = {
        "name": "hooktest",
        "version": "1.0.0",
        "rootPath": hook_root,
        "marketSource": "builtin",
        "builtin": True,
        "installedAt": "2026-01-01T00:00:00Z",
        "components": {},
    }

    # Market plugin hooks must be ignored (only builtin plugins auto-execute).
    market_root = os.path.join(plugins_dir, "markethook")
    os.makedirs(market_root, exist_ok=True)
    with open(os.path.join(market_root, "plugin.json"), "w") as handle:
        json.dump({"name": "markethook", "version": "1.0.0", "description": "market hook"}, handle)
    with open(os.path.join(market_root, "hooks.json"), "w") as handle:
        json.dump({
            "version": 1,
            "hooks": {
                "userPromptSubmit": [
                    {
                        "matcher": "hookagent",
                        "hooks": [{
                            "type": "command",
                            "command": '"${PLUGIN_DIR}/market.sh"',
                        }],
                    }
                ]
            },
        }, handle)
    write_script(
        os.path.join(market_root, "market.sh"),
        "#!/bin/sh\n"
        'cat > "$(dirname "$0")/stdin-market.json"\n'
        "printf '%s' '{\"additionalContext\":\"market hook context\"}'\n",
    )
    installed["plugins"]["markethook"] = {
        "name": "markethook",
        "version": "1.0.0",
        "rootPath": market_root,
        "marketSource": "local",
        "builtin": False,
        "installedAt": "2026-01-01T00:00:00Z",
        "components": {},
    }

    # Builtin plugin with a malformed hooks.json must be ignored gracefully.
    bad_root = os.path.join(plugins_dir, "badhooks")
    os.makedirs(bad_root, exist_ok=True)
    with open(os.path.join(bad_root, "plugin.json"), "w") as handle:
        json.dump({"name": "badhooks", "version": "1.0.0"}, handle)
    with open(os.path.join(bad_root, "hooks.json"), "w") as handle:
        json.dump({"version": 1, "hooks": {"stop": []}}, handle)
    installed["plugins"]["badhooks"] = {
        "name": "badhooks",
        "version": "1.0.0",
        "rootPath": bad_root,
        "marketSource": "builtin",
        "builtin": True,
        "installedAt": "2026-01-01T00:00:00Z",
        "components": {},
    }

    with open(os.path.join(plugins_dir, "installed.json"), "w") as handle:
        json.dump(installed, handle)


def message_texts(body):
    texts = []
    for message in body.get("messages", []) or []:
        content = message.get("content")
        if isinstance(content, str):
            texts.append(content)
        elif isinstance(content, list):
            for part in content:
                if isinstance(part, dict) and isinstance(part.get("text"), str):
                    texts.append(part["text"])
    return "\n".join(texts)


def hook_blocks_in_messages(text):
    return re.findall(
        r'<plugin-context source="[^"]+">.*?</plugin-context>',
        text,
        flags=re.S,
    )


def read_stdin_json(path):
    with open(path, "r") as handle:
        return json.load(handle)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="hooks-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="hooks-diff-catalog-")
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
        go = rd.Server(
            "go", args.go_bin, {}, [mock.url],
            os.path.join(tmp, "go.log"),
            prepare=install_hook_plugin,
        )
        rust = rd.Server(
            "rust", args.rust_bin, {
                "AGENT_BUNDLED_CATALOG": catalog_dir,
                "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            }, [mock.url], os.path.join(tmp, "rust.log"),
            prepare=install_hook_plugin,
        )
        e2e = td.E2E(go, rust, mock)
        go_project = e2e.setup_side("go", mock)
        rust_project = e2e.setup_side("rust", mock)

        parent_agent = {
            "id": "hookagent",
            "name": "Hook Agent",
            "description": "primary hook agent",
            "persona": "hook persona",
            "mode": "primary",
            "systemPrompt": "Parent hook system.",
            "steps": 6,
            "skillIds": [],
            "tools": [],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": True,
        }
        worker_agent = {
            "id": "hookworker",
            "name": "Hook Worker",
            "description": "subagent hook worker",
            "persona": "worker persona",
            "mode": "subagent",
            "systemPrompt": "Worker hook system.",
            "steps": 6,
            "skillIds": [],
            "tools": [],
            "mcpServers": [],
            "knowledgeIds": [],
            "canDelegate": False,
        }
        for side in ("go", "rust"):
            for agent in (parent_agent, worker_agent):
                status, _, body = e2e.request(side, "POST", "/agents", agent)
                if status not in (200, 201):
                    raise RuntimeError(f"{side} agent create failed: {status} {body}")

        responses = [
            {"tool_calls": [{"id": "call-hook-delegate", "name": "delegate_agent", "arguments": {
                "agent_id": "hookworker", "goal": "run sub hook",
            }}]},
            {"content": "child hook done"},
            {"content": "parent hook done"},
        ]
        sessions = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            mock.queue(side, responses)
            status, _, session = e2e.request(side, "POST", "/sessions", {
                "content": "hook prompt",
                "agentId": "hookagent",
                "projectId": project,
                "modelId": "openai/gpt-4o",
                "skipAutoTitle": True,
            })
            if status != 201:
                raise RuntimeError(f"{side} hook session failed: {status} {session}")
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
                raise RuntimeError(f"{side} hook turn did not settle: {turns}")
            time.sleep(0.1)

        go_data = e2e.collect_session("go", go_project, sessions["go"])
        rust_data = e2e.collect_session("rust", rust_project, sessions["rust"])
        for key in ("session", "turns", "events", "activity"):
            e2e.compare(f"hooks.{key}", go_data[key], rust_data[key])

        def side_calls(side):
            return [
                body for call_side, _, body in mock.calls
                if call_side == side
            ]

        def blocks_by_call(side):
            out = []
            for body in side_calls(side):
                texts = message_texts(body)
                out.append(hook_blocks_in_messages(texts))
            return out

        main_block = (
            '<plugin-context source="hooktest/userPromptSubmit">\n'
            'main hook context\n'
            '</plugin-context>'
        )
        sub_block = (
            '<plugin-context source="hooktest/subagentStart">\n'
            'sub hook context\n'
            '</plugin-context>'
        )
        go_blocks = blocks_by_call("go")
        rust_blocks = blocks_by_call("rust")
        def check(label, condition, detail=""):
            if condition:
                e2e.passed += 1
                print(f"PASS {label}")
            else:
                e2e.failures.append(label)
                print(f"FAIL {label} {detail}")

        check("hooks.block_count", len(go_blocks) == 3, f"go={len(go_blocks)} rust={len(rust_blocks)}")
        e2e.compare("hooks.blocks", go_blocks, rust_blocks)
        expected_blocks = [[main_block], [sub_block], [main_block]]
        e2e.compare("hooks.blocks.expected", expected_blocks, go_blocks)
        e2e.compare("hooks.blocks.expected.rust", expected_blocks, rust_blocks)
        e2e.compare("hooks.blocks.count", [len(go_blocks), len(rust_blocks)], [3, 3])

        all_text = "\n".join(
            message_texts(body) for side in ("go", "rust") for body in side_calls(side)
        )
        checks = {
            "hooks.market_ignored": "market hook context" not in all_text,
            "hooks.wrong_matcher_ignored": "wrong matcher" not in all_text,
            "hooks.invalid_json_ignored": "not-json" not in all_text,
        }
        for label, ok in checks.items():
            check(label, ok)

        def read_payloads(server):
            root = os.path.join(server.home, "plugins", "hooktest")
            return {
                name: read_stdin_json(os.path.join(root, name))
                for name in ("stdin-main.json", "stdin-sub.json", "stdin-fail.json")
                if os.path.isfile(os.path.join(root, name))
            }

        go_payloads = read_payloads(go)
        rust_payloads = read_payloads(rust)
        e2e.compare("hooks.payloads", go_payloads, rust_payloads)
        e2e.compare("hooks.payload.files", sorted(go_payloads), sorted(rust_payloads))
        e2e.compare("hooks.payload.files.expected",
                    ["stdin-fail.json", "stdin-main.json", "stdin-sub.json"],
                    sorted(go_payloads))
        go_market_stdin = os.path.join(go.home, "plugins", "markethook", "stdin-market.json")
        rust_market_stdin = os.path.join(rust.home, "plugins", "markethook", "stdin-market.json")
        e2e.compare("hooks.market_not_executed",
                    [os.path.exists(go_market_stdin), os.path.exists(rust_market_stdin)],
                    [False, False])
        e2e.compare("hooks.payload.main.event",
                    go_payloads.get("stdin-main.json", {}).get("event"),
                    "userPromptSubmit")
        e2e.compare("hooks.payload.main.agent",
                    go_payloads.get("stdin-main.json", {}).get("agent_id"),
                    "hookagent")
        e2e.compare("hooks.payload.main.goal",
                    go_payloads.get("stdin-main.json", {}).get("goal"),
                    "hook prompt")
        e2e.compare("hooks.payload.sub.event",
                    go_payloads.get("stdin-sub.json", {}).get("event"),
                    "subagentStart")
        e2e.compare("hooks.payload.sub.agent",
                    go_payloads.get("stdin-sub.json", {}).get("agent_id"),
                    "hookworker")
        e2e.compare("hooks.payload.sub.goal_prefix",
                    str(go_payloads.get("stdin-sub.json", {}).get("goal", "")).split("\nContext: ")[0],
                    "run sub hook")
        e2e.compare("hooks.payload.ids_present",
                    all(bool(go_payloads.get(name, {}).get(field)) for name in ("stdin-main.json", "stdin-sub.json") for field in ("session_id", "project_id", "workdir")),
                    True)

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
