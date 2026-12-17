#!/usr/bin/env python3
"""Go/Rust LLM protocol differential for Responses and Anthropic Messages."""
import argparse
import http.server
import json
import os
import shutil
import tempfile
import threading

import rest_differential as rd
import turn_differential as td


class ProtocolMock:
    def __init__(self):
        self.queues = {}
        self.calls = []
        self.lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0") or "0")
                raw = self.rfile.read(length) if length else b""
                try:
                    request_body = json.loads(raw) if raw else {}
                except Exception:
                    request_body = {"raw": raw.decode("utf-8", "replace")}
                parts = self.path.strip("/").split("/")
                side = parts[0] if parts else "default"
                with outer.lock:
                    response = {}
                    queue = outer.queues.get(side, [])
                    if queue:
                        response = queue.pop(0)
                    outer.calls.append((side, self.path, dict(self.headers), request_body))
                status = int(response.get("http_error", 200))
                if status != 200:
                    body = json.dumps({"error": response.get("error", "mock error")}).encode()
                elif self.path.endswith("/responses"):
                    body = json.dumps(outer.responses_payload(response)).encode()
                elif self.path.endswith("/messages"):
                    body = json.dumps(outer.messages_payload(response)).encode()
                else:
                    body = json.dumps(outer.chat_payload(response)).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def queue(self, side, responses):
        with self.lock:
            self.queues[side] = list(responses)

    def responses_payload(self, response):
        content = response.get("content", "")
        reasoning = response.get("reasoning", "")
        usage = response.get("usage") or {
            "input_tokens": 5, "output_tokens": 2, "total_tokens": 7,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 1 if reasoning else 0},
        }
        output = []
        if reasoning:
            output.append({"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": reasoning}]})
        if content:
            output.append({
                "type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": content, "annotations": []}],
            })
        for index, call in enumerate(response.get("tool_calls", [])):
            args = call.get("arguments", {})
            if not isinstance(args, str):
                args = json.dumps(args, ensure_ascii=False)
            output.append({
                "type": "function_call", "id": f"fc_{index + 1}",
                "call_id": call.get("id", f"call-{index + 1}"),
                "name": call["name"], "arguments": args, "status": "completed",
            })
        return {
            "id": "resp_mock", "object": "response", "created_at": 1, "status": "completed",
            "model": "gpt-4o", "output": output, "usage": usage,
        }

    def messages_payload(self, response):
        content = response.get("content", "")
        reasoning = response.get("reasoning", "")
        usage = response.get("usage") or {
            "input_tokens": 5, "output_tokens": 2,
            "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0,
        }
        blocks = []
        if reasoning:
            block = {"type": "thinking", "thinking": reasoning}
            signature = response.get("reasoning_signature", "sig-mock-1")
            if signature:
                block["signature"] = signature
            blocks.append(block)
        if content:
            blocks.append({"type": "text", "text": content})
        for index, call in enumerate(response.get("tool_calls", [])):
            args = call.get("arguments", {})
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except Exception:
                    args = {}
            blocks.append({
                "type": "tool_use", "id": call.get("id", f"toolu_{index + 1}"),
                "name": call["name"], "input": args,
            })
        return {
            "id": "msg_mock", "type": "message", "role": "assistant",
            "model": "claude-test", "content": blocks,
            "stop_reason": "tool_use" if response.get("tool_calls") else "end_turn",
            "stop_sequence": None,
            "usage": usage,
        }

    def chat_payload(self, response):
        message = {"role": "assistant", "content": response.get("content", "")}
        if response.get("reasoning"):
            message["reasoning_content"] = response["reasoning"]
        calls = []
        for index, call in enumerate(response.get("tool_calls", [])):
            args = call.get("arguments", {})
            if not isinstance(args, str):
                args = json.dumps(args, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
            calls.append({
                "id": call.get("id", f"call-{index + 1}"), "type": "function",
                "function": {"name": call["name"], "arguments": args},
            })
        if calls:
            message["tool_calls"] = calls
        usage = response.get("usage") or {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
        return {
            "id": "chatcmpl-mock", "object": "chat.completion", "created": 0,
            "model": "gpt-4o",
            "choices": [{"index": 0, "message": message,
                         "finish_reason": "tool_calls" if calls else "stop"}],
            "usage": usage,
        }

    def snapshot(self):
        with self.lock:
            return list(self.calls)

    def stop(self):
        self.server.shutdown()


def protocol_headers(headers):
    lower = {str(key).lower(): value for key, value in headers.items()}
    out = {}
    for key in ("content-type", "authorization", "x-api-key", "anthropic-version"):
        if key in lower:
            out[key] = lower[key]
    return out


def run_turn(e2e, side, project, prompt, model_id, responses, attachments=None):
    e2e.mock.queue(side, responses)
    body = {
        "content": prompt, "agentId": "team", "projectId": project,
        "modelId": model_id, "skipAutoTitle": True,
    }
    if attachments:
        body["attachments"] = attachments
    status, _, raw = e2e.request(side, "POST", "/sessions", body)
    if status != 201:
        raise RuntimeError(f"{side} create session failed: {status} {raw}")
    sid = raw["id"]
    e2e.wait_turn_done(side, sid, 1, timeout=60.0)
    return sid


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--go-bin", required=True)
    parser.add_argument("--rust-bin", required=True)
    args = parser.parse_args()
    tmp = tempfile.mkdtemp(prefix="protocol-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="protocol-diff-catalog-")
    mock = ProtocolMock()
    go = rust = None
    try:
        for provider_id, model_name in (("resp", "gpt-4o"), ("anth", "claude-test")):
            with open(os.path.join(catalog_dir, f"{provider_id}.json"), "w") as handle:
                json.dump({
                    "id": provider_id, "name": provider_id, "env": [],
                    "models": {
                        model_name: {
                            "id": model_name, "name": model_name, "release_date": "2025-01-01",
                            "modalities": {"input": ["text", "image"], "output": ["text"]},
                            "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                            "recommended_api": "chat-completions",
                        }
                    },
                }, handle)
        with open(os.path.join(catalog_dir, "openai.json"), "w") as handle:
            json.dump({
                "id": "openai", "name": "OpenAI", "env": [],
                "models": {
                    "gpt-4o": {
                        "id": "gpt-4o", "name": "GPT-4o", "release_date": "2025-01-01",
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "api": {"chat-completions": {"base_url": f"{mock.url}/v1"}},
                        "recommended_api": "chat-completions",
                    }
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

        configs = [
            {
                "provider": "openai_responses", "name": "resp",
                "apiKey": "resp-key", "baseUrl": f"{mock.url}/v1",
                "defaultProtocolDialect": "", "models": [{"name": "gpt-4o", "enabled": True}],
            },
            {
                "provider": "anthropic", "name": "anth",
                "apiKey": "anth-key", "baseUrl": f"{mock.url}/v1",
                "defaultProtocolDialect": "", "models": [{"name": "claude-test", "enabled": True}],
            },
        ]
        for side in ("go", "rust"):
            for template in configs:
                body = dict(template, baseUrl=f"{mock.url}/{side}/v1")
                status, payload, _ = e2e.request(side, "POST", "/llm/configs", body)
                if status != 201:
                    raise RuntimeError(f"{side} config create failed: {status}/{payload}")

        passed = 0
        failures = []

        def first_diff(go_value, rust_value, path="$"):
            if type(go_value) is not type(rust_value):
                return f"{path}: type go={type(go_value).__name__} rust={type(rust_value).__name__}"
            if isinstance(go_value, dict):
                for key in sorted(set(go_value) | set(rust_value)):
                    if key not in go_value:
                        return f"{path}.{key}: missing in go"
                    if key not in rust_value:
                        return f"{path}.{key}: missing in rust"
                    if go_value[key] != rust_value[key]:
                        return first_diff(go_value[key], rust_value[key], f"{path}.{key}")
            elif isinstance(go_value, list):
                if len(go_value) != len(rust_value):
                    return f"{path}: len go={len(go_value)} rust={len(rust_value)}"
                for index, (left, right) in enumerate(zip(go_value, rust_value)):
                    if left != right:
                        return first_diff(left, right, f"{path}[{index}]")
            elif go_value != rust_value:
                if isinstance(go_value, str) and isinstance(rust_value, str):
                    index = 0
                    limit = min(len(go_value), len(rust_value))
                    while index < limit and go_value[index] == rust_value[index]:
                        index += 1
                    start = max(0, index - 120)
                    return (
                        f"{path} at {index}: "
                        f"go={go_value[start:index + 200]!r} "
                        f"rust={rust_value[start:index + 200]!r}"
                    )
                return f"{path}: go={json.dumps(go_value, ensure_ascii=False)[:500]} rust={json.dumps(rust_value, ensure_ascii=False)[:500]}"
            return "equal"

        def compare(label, go_value, rust_value):
            nonlocal passed
            if go_value == rust_value:
                passed += 1
                print(f"PASS {label}")
            else:
                failures.append(label)
                print(f"FAIL {label}")
                print("  diff:", first_diff(go_value, rust_value))

        def normalize_for(server, value):
            return rd.normalize(value, server.base_paths + [mock.url])

        def normalize_prompt_text(value):
            if isinstance(value, dict):
                return {key: normalize_prompt_text(item) for key, item in value.items()}
            if isinstance(value, list):
                return [normalize_prompt_text(item) for item in value]
            if isinstance(value, str):
                import re
                value = rd.normalize_retired_team_prompt(
                    {"id": "team", "systemPrompt": value}
                )["systemPrompt"]
                value = re.sub(
                    r"<available_agents>.*?</available_agents>\n*",
                    "",
                    value,
                    flags=re.S,
                )
                value = re.sub(
                    r"<available_skills>.*?</available_skills>\n*",
                    "",
                    value,
                    flags=re.S,
                )
                return value
            return value

        def normalize_request(server, call):
            body = rd.normalize(call[3], server.base_paths + [mock.url])
            body = normalize_prompt_text(body)
            cache_count = 0
            if isinstance(body, dict) and isinstance(body.get("tools"), list):
                body = dict(body)
                normalized_tools = []
                for item in body["tools"]:
                    if isinstance(item, dict):
                        item = dict(item)
                        if "cache_control" in item:
                            cache_count += 1
                            item.pop("cache_control", None)
                    normalized_tools.append(item)
                def tool_name_key(item):
                    if not isinstance(item, dict):
                        return ""
                    if item.get("name"):
                        return item["name"]
                    function = item.get("function")
                    if isinstance(function, dict):
                        return function.get("name", "")
                    return ""

                normalized_tools.sort(key=tool_name_key)
                body["tools"] = normalized_tools
                body["__tools_cache_control_count"] = cache_count
            path = call[1].replace("/go/", "/").replace("/rust/", "/")
            return {
                "path": path,
                "headers": protocol_headers(call[2]),
                "body": body,
            }

        def compare_scenario(label, go_sid, rust_sid, go_project, rust_project, go_start, rust_start):
            go_data = e2e.collect_session("go", go_project, go_sid)
            rust_data = e2e.collect_session("rust", rust_project, rust_sid)
            for key in go_data:
                compare(f"{label}.{key}", normalize_for(go, go_data[key]), normalize_for(rust, rust_data[key]))
            go_calls = [c for c in mock.snapshot() if c[0] == "go" and c[2] and c[1].startswith("/go/")]
            rust_calls = [c for c in mock.snapshot() if c[0] == "rust" and c[2] and c[1].startswith("/rust/")]
            go_norm = [normalize_request(go, c) for c in go_calls[go_start:]]
            rust_norm = [normalize_request(rust, c) for c in rust_calls[rust_start:]]
            compare(f"{label}.llm_requests", go_norm, rust_norm)
            return len(go_calls), len(rust_calls)

        # 1. OpenAI Responses text + reasoning turn.
        go_sid = run_turn(e2e, "go", go_project, "responses text", "resp/gpt-4o", [
            {"content": "responses hello", "reasoning": "resp thought",
             "usage": {"input_tokens": 10, "output_tokens": 4, "total_tokens": 14,
                       "input_tokens_details": {"cached_tokens": 2},
                       "output_tokens_details": {"reasoning_tokens": 1}}},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "responses text", "resp/gpt-4o", [
            {"content": "responses hello", "reasoning": "resp thought",
             "usage": {"input_tokens": 10, "output_tokens": 4, "total_tokens": 14,
                       "input_tokens_details": {"cached_tokens": 2},
                       "output_tokens_details": {"reasoning_tokens": 1}}},
        ])
        gc, rc = compare_scenario("responses.text", go_sid, rust_sid, go_project, rust_project, 0, 0)

        # 2. OpenAI Responses tool call roundtrip.
        go_sid = run_turn(e2e, "go", go_project, "responses tool", "resp/gpt-4o", [
            {"content": "calling write", "tool_calls": [{"id": "call_resp_1", "name": "write",
                                                        "arguments": {"path": "resp-note.txt", "content": "resp body"}}]},
            {"content": "responses tool done", "usage": {"input_tokens": 20, "output_tokens": 3, "total_tokens": 23}},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "responses tool", "resp/gpt-4o", [
            {"content": "calling write", "tool_calls": [{"id": "call_resp_1", "name": "write",
                                                        "arguments": {"path": "resp-note.txt", "content": "resp body"}}]},
            {"content": "responses tool done", "usage": {"input_tokens": 20, "output_tokens": 3, "total_tokens": 23}},
        ])
        gc2, rc2 = compare_scenario("responses.tool", go_sid, rust_sid, go_project, rust_project, gc, rc)
        for side, sid in (("go", go_sid), ("rust", rust_sid)):
            status, _, content = e2e.request(side, "GET", f"/projects/{go_project if side == 'go' else rust_project}/files/content?path=resp-note.txt")
        compare("responses.tool.file", normalize_for(go, e2e.request("go", "GET", f"/projects/{go_project}/files/content?path=resp-note.txt")[2]),
                normalize_for(rust, e2e.request("rust", "GET", f"/projects/{rust_project}/files/content?path=resp-note.txt")[2]))

        # 3. Anthropic Messages text + thinking turn.
        go_sid = run_turn(e2e, "go", go_project, "anthropic text", "anth/claude-test", [
            {"content": "anthropic hello", "reasoning": "think step",
             "reasoning_signature": "sig-text-1",
             "usage": {"input_tokens": 10, "output_tokens": 4,
                       "cache_read_input_tokens": 2, "cache_creation_input_tokens": 1}},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "anthropic text", "anth/claude-test", [
            {"content": "anthropic hello", "reasoning": "think step",
             "reasoning_signature": "sig-text-1",
             "usage": {"input_tokens": 10, "output_tokens": 4,
                       "cache_read_input_tokens": 2, "cache_creation_input_tokens": 1}},
        ])
        gc, rc = compare_scenario("anthropic.text", go_sid, rust_sid, go_project, rust_project, gc2, rc2)

        # 4. Anthropic tool call roundtrip with thinking signature echo.
        go_sid = run_turn(e2e, "go", go_project, "anthropic tool", "anth/claude-test", [
            {"reasoning": "think for tool", "reasoning_signature": "sig-tool-1",
             "tool_calls": [{"id": "toolu_1", "name": "write",
                             "arguments": {"path": "anth-note.txt", "content": "anth body"}}]},
            {"content": "anthropic tool done"},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "anthropic tool", "anth/claude-test", [
            {"reasoning": "think for tool", "reasoning_signature": "sig-tool-1",
             "tool_calls": [{"id": "toolu_1", "name": "write",
                             "arguments": {"path": "anth-note.txt", "content": "anth body"}}]},
            {"content": "anthropic tool done"},
        ])
        gc, rc = compare_scenario("anthropic.tool", go_sid, rust_sid, go_project, rust_project, gc, rc)
        compare("anthropic.tool.file", normalize_for(go, e2e.request("go", "GET", f"/projects/{go_project}/files/content?path=anth-note.txt")[2]),
                normalize_for(rust, e2e.request("rust", "GET", f"/projects/{rust_project}/files/content?path=anth-note.txt")[2]))

        # 5. OpenAI Chat Completions text + tool call roundtrip.
        go_sid = run_turn(e2e, "go", go_project, "chat text", "openai/gpt-4o", [
            {"content": "chat hello", "reasoning": "chat thought"},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "chat text", "openai/gpt-4o", [
            {"content": "chat hello", "reasoning": "chat thought"},
        ])
        gc, rc = compare_scenario("chat.text", go_sid, rust_sid, go_project, rust_project, gc, rc)
        go_sid = run_turn(e2e, "go", go_project, "chat tool", "openai/gpt-4o", [
            {"content": "calling write", "tool_calls": [{"id": "call_chat_1", "name": "write",
                                                        "arguments": {"content": "chat body", "path": "chat-note.txt"}}]},
            {"content": "chat tool done"},
        ])
        rust_sid = run_turn(e2e, "rust", rust_project, "chat tool", "openai/gpt-4o", [
            {"content": "calling write", "tool_calls": [{"id": "call_chat_1", "name": "write",
                                                        "arguments": {"content": "chat body", "path": "chat-note.txt"}}]},
            {"content": "chat tool done"},
        ])
        gc, rc = compare_scenario("chat.tool", go_sid, rust_sid, go_project, rust_project, gc, rc)
        compare("chat.tool.file", normalize_for(go, e2e.request("go", "GET", f"/projects/{go_project}/files/content?path=chat-note.txt")[2]),
                normalize_for(rust, e2e.request("rust", "GET", f"/projects/{rust_project}/files/content?path=chat-note.txt")[2]))

        # 6. Image attachments across protocols.
        model_configs = [
            {"model": "gpt-4o", "vision": True},
            {"model": "claude-test", "vision": True},
        ]
        gs, gn, _ = e2e.request("go", "PUT", "/model-configs", model_configs)
        rs, rn, _ = e2e.request("rust", "PUT", "/model-configs", model_configs)
        compare("image.model_configs", {"status": gs, "body": gn}, {"status": rs, "body": rn})
        png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
        attachment = [{
            "type": "image", "name": "pixel.png", "mimeType": "image/png",
            "data": f"data:image/png;base64,{png_b64}",
        }]
        for label, model_id, reply in [
            ("responses", "resp/gpt-4o", "responses image seen"),
            ("anthropic", "anth/claude-test", "anthropic image seen"),
            ("chat", "openai/gpt-4o", "chat image seen"),
        ]:
            go_sid = run_turn(e2e, "go", go_project, "look at pixel", model_id, [{"content": reply}], attachment)
            rust_sid = run_turn(e2e, "rust", rust_project, "look at pixel", model_id, [{"content": reply}], attachment)
            gc, rc = compare_scenario(f"image.{label}", go_sid, rust_sid, go_project, rust_project, gc, rc)

        # 7. Tool result images (read_image) across protocols.
        png_bytes = __import__("base64").b64decode(png_b64)
        upload_paths = {}
        for side, server, project in (("go", go, go_project), ("rust", rust, rust_project)):
            boundary = "----protodiff" + side
            body = (
                f"--{boundary}\r\n"
                'Content-Disposition: form-data; name="file"; filename="pixel.png"\r\n'
                "Content-Type: image/png\r\n\r\n"
            ).encode() + png_bytes + f"\r\n--{boundary}--\r\n".encode()
            status, payload, _ = server.request(
                "POST", f"/projects/{project}/files/upload", None,
                {"Content-Type": f"multipart/form-data; boundary={boundary}"}, body,
            )
            if status != 200:
                raise RuntimeError(f"{side} upload failed: {status} {payload}")
            upload_paths[side] = json.loads(payload.decode())["path"]
        compare("tool_image.upload_path", upload_paths["go"].replace("go", "side", 1), upload_paths["rust"].replace("rust", "side", 1))
        for label, model_id, reply in [
            ("responses", "resp/gpt-4o", "responses tool image seen"),
            ("anthropic", "anth/claude-test", "anthropic tool image seen"),
            ("chat", "openai/gpt-4o", "chat tool image seen"),
        ]:
            responses = [
                {"tool_calls": [{"id": "tool-img-1", "name": "read_image",
                                 "arguments": {"path": upload_paths["go" if label == "responses" else "go"]}}]},
                {"content": reply},
            ]
            go_responses = [
                {"tool_calls": [{"id": "tool-img-1", "name": "read_image",
                                 "arguments": {"path": upload_paths["go"]}}]},
                {"content": reply},
            ]
            rust_responses = [
                {"tool_calls": [{"id": "tool-img-1", "name": "read_image",
                                 "arguments": {"path": upload_paths["rust"]}}]},
                {"content": reply},
            ]
            go_sid = run_turn(e2e, "go", go_project, f"read image {label}", model_id, go_responses)
            rust_sid = run_turn(e2e, "rust", rust_project, f"read image {label}", model_id, rust_responses)
            gc, rc = compare_scenario(f"tool_image.{label}", go_sid, rust_sid, go_project, rust_project, gc, rc)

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
        mock.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
