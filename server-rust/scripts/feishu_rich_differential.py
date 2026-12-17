#!/usr/bin/env python3
"""Isolated Go/Rust Feishu channel runtime differential with richProgress=false."""
import argparse
import json
import os
import re
import shutil
import tempfile
import time

import channel_https_proxy as proxy_mod
import feishu_differential as fd
import rest_differential as rd
import turn_differential as td


def wait_until(condition, timeout=15.0, label="condition"):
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
    tmp = tempfile.mkdtemp(prefix="feishu-rich-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="feishu-rich-diff-catalog-")
    mock_llm = td.MockLlm()
    go_ws = fd.MockFeishuWs()
    rust_ws = fd.MockFeishuWs()
    go_backend = fd.MockFeishuBackend("go", go_ws)
    rust_backend = fd.MockFeishuBackend("rust", rust_ws)

    def proxy_handler(host, method, path, headers, body):
        return go_backend.handle_http(method, path, headers, body)

    proxy = proxy_mod.HttpsMockProxy(proxy_handler)
    go = rust = None
    try:
        with open(os.path.join(catalog_dir, "openai.json"), "w") as handle:
            json.dump({
                "id": "openai", "name": "OpenAI", "env": [],
                "models": {td.CATALOG_MODEL: {
                    "id": td.CATALOG_MODEL, "name": "GPT-4o",
                    "release_date": "2025-01-01",
                    "modalities": {"input": ["text"], "output": ["text"]},
                    "api": {"chat-completions": {"base_url": f"{mock_llm.url}/v1"}},
                    "recommended_api": "chat-completions",
                }},
            }, handle)
        go = rd.Server("go", args.go_bin, proxy.go_env(), [mock_llm.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
            "WORK_FEISHU_API_ORIGIN": rust_backend.url,
        }, [mock_llm.url], os.path.join(tmp, "rust.log"))
        go.base_paths.append(mock_llm.url)
        rust.base_paths.append(mock_llm.url)
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)

        configs = {}
        for side, project in [("go", go_project), ("rust", rust_project)]:
            status, _, body = e2e.request(side, "PUT", "/channels/feishu", {
                "enabled": True, "defaultAgentId": "team", "defaultModelId": "openai/gpt-4o",
                "autoApprove": False, "appId": "app-1", "appSecret": "secret-1",
                "projectId": project, "richProgress": False,
            })
            if status != 200:
                raise RuntimeError(f"{side} feishu rich=false configure failed: {status} {body}")
            configs[side] = body
        wait_until(lambda: go_ws.connected.is_set() and rust_ws.connected.is_set(), 10, "feishu ws connect")
        e2e.compare("feishu.rich.configure", configs["go"], configs["rust"])
        e2e.compare_call("feishu.rich.status", "GET", "/channels/feishu/status", "/channels/feishu/status")

        def body_contains(backend, needle):
            return any(needle in json.dumps(item.get("body"), ensure_ascii=False) for item in backend.snapshot())

        def wait_body(backend, needle, label):
            wait_until(lambda: body_contains(backend, needle), 15, label)

        def card_request(backend, needle):
            for item in reversed(backend.snapshot()):
                card = fd.card_from_message_request(item)
                if isinstance(card, dict) and needle in json.dumps(card, ensure_ascii=False):
                    return item
            return None

        # Turn 1: plain text uses text placeholder + text PATCH final.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "rich false plain reply"}])
        go_ws.send_message("rich false plain", "om-rich-1", open_id="ou_r1", chat_id="oc_r1")
        rust_ws.send_message("rich false plain", "om-rich-1", open_id="ou_r1", chat_id="oc_r1")
        wait_body(go_backend, "rich false plain reply", "go rich plain final")
        wait_body(rust_backend, "rich false plain reply", "rust rich plain final")
        wait_until(lambda: any(
            s.get("content") == "rich false plain" and s.get("status") != "active"
            for s in e2e.request("go", "GET", "/sessions")[2]
        ), 15, "go rich plain session")
        wait_until(lambda: any(
            s.get("content") == "rich false plain" and s.get("status") != "active"
            for s in e2e.request("rust", "GET", "/sessions")[2]
        ), 15, "rust rich plain session")

        # Turn 2: permission is still delivered as a new interactive card.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "fs-rich-exec", "name": "exec_shell", "arguments": {
                    "command": "echo rich-false",
                }}]},
                {"content": "rich false command done"},
            ])
        go_ws.send_message("rich false exec", "om-rich-2", open_id="ou_r1", chat_id="oc_r1")
        rust_ws.send_message("rich false exec", "om-rich-2", open_id="ou_r1", chat_id="oc_r1")
        wait_until(lambda: card_request(go_backend, "需要授权工具执行") is not None, 15, "go rich permission card")
        wait_until(lambda: card_request(rust_backend, "需要授权工具执行") is not None, 15, "rust rich permission card")
        go_perm = card_request(go_backend, "需要授权工具执行")
        rust_perm = card_request(rust_backend, "需要授权工具执行")
        e2e.compare(
            "feishu.rich.permission_card_meta",
            {"method": go_perm.get("method"), "path": re.sub(r"om-\d+", "<id>", go_perm.get("path", ""))},
            {"method": rust_perm.get("method"), "path": re.sub(r"om-\d+", "<id>", rust_perm.get("path", ""))},
        )
        go_token = fd.find_permission_token(go_backend.snapshot())
        rust_token = fd.find_permission_token(rust_backend.snapshot())
        go_ws.send_card_action(go_token, open_id="ou_r1", chat_id="oc_r1", message_id="om-rich-perm")
        rust_ws.send_card_action(rust_token, open_id="ou_r1", chat_id="oc_r1", message_id="om-rich-perm")
        wait_body(go_backend, "rich false command done", "go rich command final")
        wait_body(rust_backend, "rich false command done", "rust rich command final")

        # Turn 3: ask_user is still delivered as a new interactive card.
        for side in ("go", "rust"):
            mock_llm.queue(side, [
                {"tool_calls": [{"id": "fs-rich-ask", "name": "ask_user", "arguments": {
                    "question": "Pick rich false", "options": ["A", "B"],
                }}]},
                {"content": "rich false ask done"},
            ])
        go_ws.send_message("rich false ask", "om-rich-3", open_id="ou_r1", chat_id="oc_r1")
        rust_ws.send_message("rich false ask", "om-rich-3", open_id="ou_r1", chat_id="oc_r1")
        wait_until(lambda: card_request(go_backend, "Pick rich false") is not None, 15, "go rich ask card")
        wait_until(lambda: card_request(rust_backend, "Pick rich false") is not None, 15, "rust rich ask card")
        go_ask = fd.find_callback_token(go_backend.snapshot(), "dw|a|", "|B")
        rust_ask = fd.find_callback_token(rust_backend.snapshot(), "dw|a|", "|B")
        go_ws.send_card_action(go_ask, open_id="ou_r1", chat_id="oc_r1", message_id="om-rich-ask")
        rust_ws.send_card_action(rust_ask, open_id="ou_r1", chat_id="oc_r1", message_id="om-rich-ask")
        wait_body(go_backend, "rich false ask done", "go rich ask final")
        wait_body(rust_backend, "rich false ask done", "rust rich ask final")
        wait_until(lambda: any(
            s.get("content") == "rich false plain" and s.get("status") != "active"
            and len(e2e.request("go", "GET", f"/sessions/{s['id']}/turns")[2]) >= 3
            for s in e2e.request("go", "GET", "/sessions")[2]
        ), 15, "go rich turns")
        wait_until(lambda: any(
            s.get("content") == "rich false plain" and s.get("status") != "active"
            and len(e2e.request("rust", "GET", f"/sessions/{s['id']}/turns")[2]) >= 3
            for s in e2e.request("rust", "GET", "/sessions")[2]
        ), 15, "rust rich turns")
        time.sleep(0.4)

        go_sessions = e2e.request("go", "GET", "/sessions")[2]
        rust_sessions = e2e.request("rust", "GET", "/sessions")[2]
        e2e.compare("feishu.rich.sessions", go_sessions, rust_sessions)
        for idx, (g_sess, r_sess) in enumerate(zip(go_sessions, rust_sessions)):
            for suffix, path in [("turns", "/turns"), ("events", "/events/poll?since=0")]:
                e2e.compare(
                    f"feishu.rich.{suffix}.{idx}",
                    e2e.request("go", "GET", f"/sessions/{g_sess['id']}{path}")[2],
                    e2e.request("rust", "GET", f"/sessions/{r_sess['id']}{path}")[2],
                )

        def normalized(backend):
            items = fd.summarize_requests(backend.snapshot())
            def scrub(obj):
                if isinstance(obj, dict):
                    return {k: scrub(v) for k, v in obj.items()}
                if isinstance(obj, list):
                    return [scrub(v) for v in obj]
                if isinstance(obj, str):
                    return re.sub(r"/messages/om-\d+", "/messages/<id>", obj)
                return obj
            return scrub(items)
        e2e.compare("feishu.rich.requests", normalized(go_backend), normalized(rust_backend))

        print("\n== SUMMARY ==")
        print(f"passed={e2e.passed} failed={len(e2e.failures)}")
        for failure in e2e.failures:
            print(" -", failure)
        return 1 if e2e.failures else 0
    finally:
        if go:
            go.stop()
        if rust:
            rust.stop()
        go_ws.stop_server()
        rust_ws.stop_server()
        go_backend.stop()
        rust_backend.stop()
        proxy.stop()
        mock_llm.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)
        shutil.rmtree(proxy.tempdir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())