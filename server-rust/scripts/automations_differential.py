#!/usr/bin/env python3
"""Isolated Go/Rust automation runtime differential (manual run, webhook, update)."""
import argparse
import json
import os
import shutil
import tempfile
import time
from datetime import datetime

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
    tmp = tempfile.mkdtemp(prefix="automations-diff-")
    catalog_dir = tempfile.mkdtemp(prefix="automations-diff-catalog-")
    mock_llm = td.MockLlm()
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
                        "api": {"chat-completions": {"base_url": f"{mock_llm.url}/v1"}},
                        "recommended_api": "chat-completions",
                    }
                },
            }, handle)
        go = rd.Server("go", args.go_bin, {}, [mock_llm.url], os.path.join(tmp, "go.log"))
        rust = rd.Server("rust", args.rust_bin, {
            "AGENT_BUNDLED_CATALOG": catalog_dir,
            "MODELS_DEV_BASE_URL": "http://127.0.0.1:1",
        }, [mock_llm.url], os.path.join(tmp, "rust.log"))
        e2e = td.E2E(go, rust, mock_llm)
        go_project = e2e.setup_side("go", mock_llm)
        rust_project = e2e.setup_side("rust", mock_llm)

        def create_automation(side, project, body):
            status, _, value = e2e.request(side, "POST", "/automations", dict(
                body, projectId=project, agentId="team", modelId="openai/gpt-4o",
            ))
            if status != 201:
                raise RuntimeError(f"{side} automation create failed: {status} {value}")
            return value

        manual = {
            "name": "Nightly", "description": "manual run", "enabled": False,
            "trigger": "manual", "prompt": "manual automation prompt",
        }
        go_auto = create_automation("go", go_project, manual)
        rust_auto = create_automation("rust", rust_project, manual)
        e2e.compare("automations.create.manual", go_auto, rust_auto)

        # Manual run creates a session and completes a turn with the automation prompt.
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "manual automation done"}])
        go_run = e2e.request("go", "POST", f"/automations/{go_auto['id']}/run")[2]
        rust_run = e2e.request("rust", "POST", f"/automations/{rust_auto['id']}/run")[2]
        e2e.compare("automations.run.manual", go_run, rust_run)

        # Update fields and verify next read.
        update_body = {
            "name": "Nightly Updated", "description": "updated", "enabled": False,
            "trigger": "manual", "prompt": "updated automation prompt",
            "projectId": "",
        }
        go_updated = e2e.request("go", "PUT", f"/automations/{go_auto['id']}", update_body)[2]
        rust_updated = e2e.request("rust", "PUT", f"/automations/{rust_auto['id']}", update_body)[2]
        e2e.compare("automations.update", go_updated, rust_updated)
        e2e.compare_call("automations.get", "GET",
                         f"/automations/{go_auto['id']}", f"/automations/{rust_auto['id']}")

        # Webhook automation: enabled path triggers a session/turn.
        webhook = {
            "name": "Release Hook", "description": "hook", "enabled": True,
            "trigger": "webhook", "webhookPath": "/hooks/release-hook",
            "prompt": "webhook automation prompt",
        }
        go_hook = create_automation("go", go_project, webhook)
        rust_hook = create_automation("rust", rust_project, webhook)
        e2e.compare("automations.create.webhook", go_hook, rust_hook)
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "webhook automation done"}])
        go_hook_run = e2e.request("go", "POST", "/hooks/release-hook", {"event": "release"})[2]
        rust_hook_run = e2e.request("rust", "POST", "/hooks/release-hook", {"event": "release"})[2]
        e2e.compare("automations.run.webhook", go_hook_run, rust_hook_run)

        # Disabled webhook should not match.
        disabled = {
            "name": "Disabled Hook", "enabled": False, "trigger": "webhook",
            "webhookPath": "/hooks/disabled-hook", "prompt": "never run",
        }
        create_automation("go", go_project, disabled)
        create_automation("rust", rust_project, disabled)
        e2e.compare_call("automations.webhook.disabled", "POST",
                         "/hooks/disabled-hook", "/hooks/disabled-hook", {"event": "x"})

        def sessions_done(side):
            sessions = e2e.request(side, "GET", "/sessions")[2] or []
            if len(sessions) < 2:
                return False
            if any(s.get("status") == "active" for s in sessions):
                return False
            for session in sessions:
                turns = e2e.request(side, "GET", f"/sessions/{session['id']}/turns")[2] or []
                if not turns or any(turn.get("status") == "running" for turn in turns):
                    return False
            return True

        wait_until(lambda: sessions_done("go") and sessions_done("rust"), 15, "automation sessions done")
        go_sessions = e2e.request("go", "GET", "/sessions")[2]
        rust_sessions = e2e.request("rust", "GET", "/sessions")[2]
        e2e.compare("automations.sessions", go_sessions, rust_sessions)
        for idx, (go_session, rust_session) in enumerate(zip(go_sessions, rust_sessions)):
            for suffix in ("turns", "events"):
                path = "/turns" if suffix == "turns" else "/events/poll?since=0"
                gb = e2e.request("go", "GET", f"/sessions/{go_session['id']}{path}")[2]
                rb = e2e.request("rust", "GET", f"/sessions/{rust_session['id']}{path}")[2]
                e2e.compare(f"automations.{suffix}.{idx}", gb, rb)
        # Schedule automations: nextRunAt must use the same local-time cron interpretation.
        schedule_body = {
            "name": "Scheduled", "enabled": False, "trigger": "schedule",
            "schedule": "30 9 * * *", "prompt": "scheduled prompt",
        }
        go_sched = create_automation("go", go_project, schedule_body)
        rust_sched = create_automation("rust", rust_project, schedule_body)
        e2e.compare("automations.schedule.create", go_sched, rust_sched)
        def schedule_instant(value):
            raw = str(value.get("nextRunAt", "")).replace("Z", "+00:00")
            parsed = datetime.fromisoformat(raw)
            return parsed.astimezone().strftime("%Y-%m-%dT%H:%M%z")
        e2e.compare(
            "automations.schedule.create.time",
            schedule_instant(go_sched),
            schedule_instant(rust_sched),
        )
        go_sched_update = e2e.request("go", "PUT", f"/automations/{go_sched['id']}", {
            "name": "Scheduled", "enabled": False, "trigger": "schedule",
            "schedule": "15 14 * * *", "prompt": "scheduled prompt",
            "projectId": go_project,
        })[2]
        rust_sched_update = e2e.request("rust", "PUT", f"/automations/{rust_sched['id']}", {
            "name": "Scheduled", "enabled": False, "trigger": "schedule",
            "schedule": "15 14 * * *", "prompt": "scheduled prompt",
            "projectId": rust_project,
        })[2]
        e2e.compare("automations.schedule.update", go_sched_update, rust_sched_update)
        e2e.compare(
            "automations.schedule.update.time",
            schedule_instant(go_sched_update),
            schedule_instant(rust_sched_update),
        )

        go_list = e2e.request("go", "GET", "/automations")[2] or []
        rust_list = e2e.request("rust", "GET", "/automations")[2] or []
        e2e.compare(
            "automations.list",
            sorted(go_list, key=lambda item: item.get("name", "")),
            sorted(rust_list, key=lambda item: item.get("name", "")),
        )

        # Scheduler tick: an enabled every-minute schedule automation creates a session/turn.
        tick_body = {
            "name": "Every Minute", "enabled": True, "trigger": "schedule",
            "schedule": "* * * * *", "prompt": "scheduled tick prompt",
        }
        go_tick = create_automation("go", go_project, tick_body)
        rust_tick = create_automation("rust", rust_project, tick_body)
        e2e.compare("automations.scheduler.create", go_tick, rust_tick)
        for side in ("go", "rust"):
            mock_llm.queue(side, [{"content": "scheduled automation done"}])

        def tick_session_done(side):
            sessions = e2e.request(side, "GET", "/sessions")[2] or []
            matched = [
                session for session in sessions
                if session.get("title") == "Automation: Every Minute"
            ]
            if not matched:
                return None
            session = matched[0]
            if session.get("status") == "active":
                return None
            turns = e2e.request(side, "GET", f"/sessions/{session['id']}/turns")[2] or []
            if not turns or any(turn.get("status") == "running" for turn in turns):
                return None
            return session

        def both_tick_sessions():
            go_session = tick_session_done("go")
            rust_session = tick_session_done("rust")
            if go_session and rust_session:
                return (go_session, rust_session)
            return None

        go_tick_session, rust_tick_session = wait_until(
            both_tick_sessions, 100, "scheduler automation session"
        )
        e2e.compare("automations.scheduler.session", go_tick_session, rust_tick_session)
        for suffix in ("turns", "events"):
            path = "/turns" if suffix == "turns" else "/events/poll?since=0"
            gb = e2e.request("go", "GET", f"/sessions/{go_tick_session['id']}{path}")[2]
            rb = e2e.request("rust", "GET", f"/sessions/{rust_tick_session['id']}{path}")[2]
            e2e.compare(f"automations.scheduler.{suffix}", gb, rb)
        e2e.compare_call(
            "automations.scheduler.get", "GET",
            f"/automations/{go_tick['id']}", f"/automations/{rust_tick['id']}",
        )
        go_scheduler_list = e2e.request("go", "GET", "/automations")[2] or []
        rust_scheduler_list = e2e.request("rust", "GET", "/automations")[2] or []
        e2e.compare(
            "automations.scheduler.list",
            sorted(go_scheduler_list, key=lambda item: item.get("name", "")),
            sorted(rust_scheduler_list, key=lambda item: item.get("name", "")),
        )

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
        mock_llm.stop()
        shutil.rmtree(tmp, ignore_errors=True)
        shutil.rmtree(catalog_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())