#!/usr/bin/env python3
"""Seed an isolated OFCH Desktop + CLI demo environment for website & marketing screenshots.

Creates:
- Clean fictional Git repositories under /tmp/ofch-demo-repos/ (acme-payments, acme-ios, acme-docs)
- Isolated ONEAI_OFCH_HOME under /tmp/ofch-demo-home/ (never touches ~/.one-ai-company-ofch/)
- Realistic threads, per-turn savings telemetry, and a live Mermaid architecture artifact
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import time
from pathlib import Path

DEMO_HOME = Path(os.environ.get("OFCH_DEMO_HOME", "/tmp/ofch-demo-home"))
DEMO_REPOS = Path(os.environ.get("OFCH_DEMO_REPOS", "/tmp/ofch-demo-repos"))


def _git(cwd: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", *args],
        cwd=str(cwd),
        text=True,
        stderr=subprocess.DEVNULL,
    ).strip()


def _init_repo(path: Path, branch: str, files: dict[str, str]) -> str:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-b", "main")
    _git(path, "config", "user.name", "Alex Rivera")
    _git(path, "config", "user.email", "alex@acme.dev")
    for rel, content in files.items():
        fp = path / rel
        fp.parent.mkdir(parents=True, exist_ok=True)
        fp.write_text(content, encoding="utf-8")
    _git(path, "add", ".")
    _git(path, "commit", "-m", "Initial commit")
    if branch != "main":
        _git(path, "checkout", "-b", branch)
    return _git(path, "rev-parse", "HEAD")


def seed() -> None:
    if DEMO_HOME.exists():
        shutil.rmtree(DEMO_HOME)
    if DEMO_REPOS.exists():
        shutil.rmtree(DEMO_REPOS)

    DEMO_HOME.mkdir(parents=True, exist_ok=True)
    DEMO_REPOS.mkdir(parents=True, exist_ok=True)

    # 1. Create clean fictional Git repositories
    payments_repo = DEMO_REPOS / "acme-payments"
    payments_sha = _init_repo(
        payments_repo,
        "ofch/idempotent-webhooks",
        {
            "README.md": "# acme-payments\n\nHigh-throughput Stripe & SEPA payment processor.\n",
            "pyproject.toml": '[project]\nname = "acme-payments"\nversion = "1.4.0"\n',
            "src/webhooks/queue.py": (
                '"""Idempotent webhook dispatcher with Redis dedup lock."""\n\n'
                "def enqueue_event(event_id: str, payload: dict) -> bool:\n"
                '    """Return True if newly enqueued, False if duplicate."""\n'
                "    return bool(event_id and payload)\n"
            ),
            "src/webhooks/handler.py": (
                "from .queue import enqueue_event\n\n"
                "def handle_stripe_webhook(event_id: str, payload: dict) -> dict:\n"
                '    accepted = enqueue_event(event_id, payload)\n'
                '    return {"event_id": event_id, "duplicate": not accepted}\n'
            ),
        },
    )

    ios_repo = DEMO_REPOS / "acme-ios"
    ios_sha = _init_repo(
        ios_repo,
        "ofch/cold-launch-opt",
        {
            "README.md": "# acme-ios\n\nNative SwiftUI iOS client.\n",
            "Sources/AppDelegate.swift": "// Lazy-loaded analytics & telemetry init\n",
        },
    )

    docs_repo = DEMO_REPOS / "acme-docs"
    _init_repo(
        docs_repo,
        "main",
        {
            "README.md": "# acme-docs\n\nPublic API reference and SDK guides.\n",
        },
    )

    now = time.time()

    # 2. Settings (zero real secrets; clean light theme; show_tool_turns=false)
    settings = {
        "theme": "light",
        "default_model": "gemini-4-neon",
        "default_effort": "auto",
        "vertex_project": "acme-prod-ai",
        "vertex_location": "global",
        "max_cost_per_run_usd": 1.0,
        "max_cost_daily_usd": 15.0,
        "show_reasoning": False,
        "show_tool_turns": False,
        "show_cost_savings": True,
        "savings_baseline": "both",
        "trust_mode": False,
        "cloud_url": "https://ofch.oneai.company",
        "cloud_use_managed_llm": False,
    }
    (DEMO_HOME / "settings.json").write_text(json.dumps(settings, indent=2), encoding="utf-8")

    # 3. Projects + Threads state.json
    projects = [
        {
            "id": "proj-acme-payments",
            "name": "acme-payments",
            "path": str(payments_repo),
            "last_model": "gemini-4-neon",
            "last_effort": "auto",
            "last_workspace_mode": "worktree",
            "created_at": now - 86400 * 5,
        },
        {
            "id": "proj-acme-ios",
            "name": "acme-ios",
            "path": str(ios_repo),
            "last_model": "claude-opus-5-5",
            "last_effort": "auto",
            "last_workspace_mode": "worktree",
            "created_at": now - 86400 * 3,
        },
        {
            "id": "proj-acme-docs",
            "name": "acme-docs",
            "path": str(docs_repo),
            "last_model": "gemini-4-neon",
            "last_effort": "auto",
            "last_workspace_mode": "local",
            "created_at": now - 86400 * 2,
        },
    ]

    threads = [
        {
            "id": "thr-demo-webhooks",
            "project_id": "proj-acme-payments",
            "project_name": "acme-payments",
            "repo_path": str(payments_repo),
            "workspace_path": str(payments_repo),
            "workspace_mode": "worktree",
            "branch": "ofch/idempotent-webhooks",
            "base_sha": payments_sha,
            "title": "Migrate Stripe webhooks to idempotent queue",
            "model": "gemini-4-neon",
            "effort": "auto",
            "status": "done",
            "turns": 6,
            "cost_usd": 0.0482,
            "max_cost_usd": 1.0,
            "ctx_tokens": 9420,
            "turn1_tokens": 1180,
            "cache_pct": 84.0,
            "skills_loaded": [],
            "parent_thread_id": None,
            "forked_from_turn": None,
            "pr_url": "https://github.com/acme-corp/acme-payments/pull/418",
            "created_at": now - 3600,
            "updated_at": now - 120,
        },
        {
            "id": "thr-demo-retry",
            "project_id": "proj-acme-payments",
            "project_name": "acme-payments",
            "repo_path": str(payments_repo),
            "workspace_path": str(payments_repo),
            "workspace_mode": "worktree",
            "branch": "ofch/retry-race-fix",
            "base_sha": payments_sha,
            "title": "Fix checkout retry race condition",
            "model": "claude-opus-5-5",
            "effort": "auto",
            "status": "done",
            "turns": 4,
            "cost_usd": 0.0814,
            "max_cost_usd": 1.0,
            "ctx_tokens": 6810,
            "turn1_tokens": 1180,
            "cache_pct": 79.0,
            "skills_loaded": [],
            "parent_thread_id": None,
            "forked_from_turn": None,
            "pr_url": None,
            "created_at": now - 7200,
            "updated_at": now - 5400,
        },
        {
            "id": "thr-demo-otel",
            "project_id": "proj-acme-payments",
            "project_name": "acme-payments",
            "repo_path": str(payments_repo),
            "workspace_path": str(payments_repo),
            "workspace_mode": "worktree",
            "branch": "ofch/graphql-otel-spans",
            "base_sha": payments_sha,
            "title": "Add OpenTelemetry spans to GraphQL gateway",
            "model": "gemini-4-neon",
            "effort": "auto",
            "status": "done",
            "turns": 5,
            "cost_usd": 0.0391,
            "max_cost_usd": 1.0,
            "ctx_tokens": 7150,
            "turn1_tokens": 1180,
            "cache_pct": 81.0,
            "skills_loaded": [],
            "parent_thread_id": None,
            "forked_from_turn": None,
            "pr_url": None,
            "created_at": now - 14400,
            "updated_at": now - 10800,
        },
        {
            "id": "thr-demo-ios",
            "project_id": "proj-acme-ios",
            "project_name": "acme-ios",
            "repo_path": str(ios_repo),
            "workspace_path": str(ios_repo),
            "workspace_mode": "worktree",
            "branch": "ofch/cold-launch-opt",
            "base_sha": ios_sha,
            "title": "Reduce SwiftUI cold launch latency by 40%",
            "model": "claude-opus-5-5",
            "effort": "auto",
            "status": "done",
            "turns": 7,
            "cost_usd": 0.1120,
            "max_cost_usd": 1.0,
            "ctx_tokens": 11240,
            "turn1_tokens": 1240,
            "cache_pct": 86.0,
            "skills_loaded": [],
            "parent_thread_id": None,
            "forked_from_turn": None,
            "pr_url": None,
            "created_at": now - 21600,
            "updated_at": now - 18000,
        },
    ]

    state = {"projects": projects, "threads": threads, "timers": []}
    (DEMO_HOME / "state.json").write_text(json.dumps(state, indent=2), encoding="utf-8")

    # 4. Rich session history + visual Mermaid artifact for thr-demo-webhooks
    sess_dir = DEMO_HOME / "sessions" / "thr-demo-webhooks"
    art_dir = sess_dir / "artifacts"
    art_dir.mkdir(parents=True, exist_ok=True)

    ui_history = [
        {
            "kind": "user",
            "text": (
                "Migrate our Stripe webhook handler to an idempotent Redis-backed queue so duplicate "
                "deliveries never double-charge customers, run the test suite, and write an architecture "
                "diagram to the artifacts panel."
            ),
            "ts": now - 3500,
        },
        {
            "kind": "turn",
            "turn": 1,
            "model": "gemini-4-neon",
            "thinking_level": "low",
            "input_tokens": 1180,
            "cached_tokens": 0,
            "cache_pct": 0.0,
            "output_tokens": 190,
            "cost_usd": 0.0049,
            "meter": "$0.005",
            "thoughts": "",
            "text": "",
            "tools": [
                {
                    "name": "bash",
                    "command": "rg -n 'handle_stripe_webhook|enqueue' src/ tests/",
                    "summary": "Inspecting webhook handlers and test suite",
                    "exit_code": 0,
                    "duration_s": 0.18,
                    "output": "src/webhooks/handler.py:3:def handle_stripe_webhook(...)",
                }
            ],
            "ts": now - 3480,
        },
        {
            "kind": "turn",
            "turn": 6,
            "model": "gemini-4-neon",
            "thinking_level": "low",
            "input_tokens": 9420,
            "cached_tokens": 7912,
            "cache_pct": 84.0,
            "output_tokens": 412,
            "cost_usd": 0.0482,
            "meter": "$0.048",
            "thoughts": "",
            "tools": [],
            "text": (
                "Migrated `src/webhooks/handler.py` and `src/webhooks/queue.py` to an atomic Redis "
                "`SET NX EX` idempotency guard with dead-letter retry isolation, and verified all 42 tests pass.\n\n"
                "| Component | Change | Latency Impact |\n"
                "|---|---|---|\n"
                "| `src/webhooks/queue.py` | Atomic `SET NX EX 86400` event dedup lock + stream push | `1.4 ms` p99 |\n"
                "| `src/webhooks/handler.py` | Early `200 OK` ack on duplicate `evt_*` IDs | Zero double-charges |\n"
                "| `tests/test_webhooks.py` | Added 8 concurrency + replay idempotency tests | `42 passed` in `0.84s` |\n\n"
                "### Key Safeguards\n"
                "- **Signature verification first**: Rejects invalid `Stripe-Signature` headers before touching Redis.\n"
                "- **Idempotent replay**: Duplicate deliveries return `{\"duplicate\": true}` in `< 2 ms` without re-enqueueing.\n"
                "- **Architecture diagram**: Saved live flowchart to `webhook-architecture.mmd` in the Artifacts pane."
            ),
            "ts": now - 120,
        },
    ]
    (sess_dir / "ui_history.json").write_text(json.dumps(ui_history, indent=2), encoding="utf-8")

    (art_dir / "webhook-architecture.mmd").write_text(
        "flowchart TD\n"
        '    A["Stripe Webhook POST"] --> B{"Verify Stripe-Signature"}\n'
        '    B -->|Invalid| C["401 Unauthorized"]\n'
        '    B -->|Valid| D["Redis SET NX EX 86400\\n(evt_id dedup key)"]\n'
        '    D -->|Already Exists| E["200 OK · duplicate: true\\n(< 2 ms, zero charge)"]\n'
        '    D -->|New Event| F["Enqueue Worker Stream"]\n'
        '    F --> G["200 OK · queued"]\n'
        '    F --> H["Payment Worker Pool"]\n'
        '    H -->|Success| I["Commit Ledger Entry"]\n'
        '    H -->|Transient Error| J["Exponential Backoff DLQ"]\n',
        encoding="utf-8",
    )

    print(f"Seeded isolated demo environment:")
    print(f"  ONEAI_OFCH_HOME = {DEMO_HOME}")
    print(f"  Demo repos      = {DEMO_REPOS}")


if __name__ == "__main__":
    seed()
