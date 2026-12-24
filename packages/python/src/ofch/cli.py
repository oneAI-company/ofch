"""Thin local executor CLI for One AI Company Cloud (POST /api/v1/agent/step).

Zero proprietary prompts, thresholds, or compaction logic live in this package;
all harness orchestration runs server-side with per-session HMAC-SHA256 signing.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import os
import secrets
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

from . import __version__, update_check

DEFAULT_API_URL = "https://ofch.oneai.company"
DEFAULT_MODEL = "gemini-4-neon"
DEFAULT_MAX_TURNS = 40
MAX_OUTPUT_CHARS = 12_000
MAX_BASH_OUTPUT_CHARS = 128_000


def api_base_url() -> str:
    return (os.environ.get("OFCH_API_URL") or DEFAULT_API_URL).strip().rstrip("/")


def session_path() -> Path:
    base = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
    return base / "ofch" / "session.json"


def load_session() -> dict[str, Any] | None:
    p = session_path()
    if not p.exists():
        return None
    try:
        data = json.loads(p.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except Exception:
        return None


def save_session(data: dict[str, Any]) -> None:
    p = session_path()
    p.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    p.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    os.chmod(p, 0o600)


def sign_request(method: str, req_path: str, body: bytes, signing_key: str) -> dict[str, str]:
    ts = str(int(time.time()))
    nonce = secrets.token_hex(16)
    body_sha = hashlib.sha256(body).hexdigest()
    canonical = f"{method.upper()}|{req_path}|{ts}|{nonce}|{body_sha}".encode("utf-8")
    sig = hmac.new(signing_key.encode("utf-8"), canonical, hashlib.sha256).hexdigest()
    return {
        "X-OneAI-Timestamp": ts,
        "X-OneAI-Nonce": nonce,
        "X-OneAI-Signature": sig,
    }


def _http_post_json(url: str, payload: dict[str, Any], headers: dict[str, str] | None = None, timeout: int = 360) -> dict[str, Any]:
    body = json.dumps(payload).encode("utf-8")
    hdrs = {"Content-Type": "application/json", **(headers or {})}
    req = urllib.request.Request(url, data=body, headers=hdrs, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")[:400]
        raise RuntimeError(f"HTTP {exc.code}: {detail}") from exc


def truncate_middle(text: str, max_chars: int = MAX_OUTPUT_CHARS) -> str:
    if not text:
        return "(no output)"
    if len(text) <= max_chars:
        return text
    head = int(max_chars * 0.55)
    tail = max_chars - head - 64
    omitted = len(text) - head - tail
    return f"{text[:head]}\n\n... [{omitted} chars omitted] ...\n\n{text[-tail:]}"


def run_bash(command: str, cwd: Path, timeout_s: int = 60) -> tuple[int, str]:
    if not command.strip():
        return 2, "Empty command: nothing was run"
    tout = max(5, min(300, int(timeout_s or 60)))
    proc = subprocess.Popen(
        ["bash", "-lc", command],
        cwd=str(cwd),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    note = ""
    try:
        out, err = proc.communicate(timeout=tout)
        rc = proc.returncode
    except subprocess.TimeoutExpired as exc:
        out, err = exc.stdout or b"", exc.stderr or b""
        if proc.poll() is None:
            _kill_process_group(proc)
            rc, note = 124, f"Command timed out after {tout}s"
        else:
            # The command itself finished; only a background process still holds its output open
            rc, note = proc.returncode, "[a background process is still running]"
    except BaseException:
        _kill_process_group(proc)
        raise
    # Commands may print anything, so never assume valid UTF-8
    stdout = out.decode("utf-8", errors="replace")
    stderr = err.decode("utf-8", errors="replace")
    chunks = [stdout, f"[stderr]\n{stderr}" if stderr else "", note]
    return rc, truncate_middle("\n".join(c for c in chunks if c).strip(), MAX_BASH_OUTPUT_CHARS)


def _kill_process_group(proc: subprocess.Popen[bytes]) -> None:
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except (AttributeError, OSError):  # Windows has no process groups; or it already exited
        proc.kill()
    proc.wait()


def resolve_byok_headers(model: str) -> dict[str, str]:
    m = model.lower()
    if any(k in m for k in ("claude", "opus", "sonnet", "haiku")) and os.environ.get("ANTHROPIC_API_KEY"):
        return {
            "X-OneAI-BYOK-Provider": "anthropic",
            "X-OneAI-BYOK-Key": os.environ["ANTHROPIC_API_KEY"].strip(),
        }
    if m.startswith("gpt") and os.environ.get("OPENAI_API_KEY"):
        return {
            "X-OneAI-BYOK-Provider": "openai",
            "X-OneAI-BYOK-Key": os.environ["OPENAI_API_KEY"].strip(),
        }
    return {}


def cmd_login() -> int:
    base = api_base_url()
    start = _http_post_json(f"{base}/api/v1/auth/device/start", {"client_name": f"ofch-py/{__version__}"}, timeout=30)
    print(f"\nOpen this URL to approve OFCH:\n  {start['verification_uri']}\n\nCode: {start['user_code']}\n")
    interval = max(2, int(start.get("interval") or 2))
    deadline = time.monotonic() + int(start.get("expires_in") or 900)
    while time.monotonic() < deadline:
        time.sleep(interval)
        try:
            poll = _http_post_json(f"{base}/api/v1/auth/device/poll", {"device_code": start["device_code"]}, timeout=30)
        except Exception:
            continue
        status = poll.get("status")
        if status == "approved" and poll.get("token"):
            save_session({
                "api_url": base,
                "token": poll["token"],
                "signing_key": poll.get("signing_key") or "",
                "session_id": poll.get("session_id") or "",
                "user": poll.get("user") or {},
                "org": poll.get("org") or {},
            })
            user_email = (poll.get("user") or {}).get("email", "user")
            org_name = (poll.get("org") or {}).get("name", "workspace")
            print(f"Signed in as {user_email} ({org_name}).")
            return 0
        if status in ("expired", "denied"):
            print(f"Device login {status}.", file=sys.stderr)
            return 1
    print("Device login timed out.", file=sys.stderr)
    return 1


def cmd_run(prompt: str, *, model: str, effort: str, workspace: str, max_turns: int, max_cost: float | None) -> int:
    sess = load_session()
    if not sess or not sess.get("token"):
        print("Not signed in. Run `ofch login` first (or set OFCH_API_URL for a custom endpoint).", file=sys.stderr)
        return 1
    base = str(sess.get("api_url") or api_base_url()).rstrip("/")
    cwd = Path(workspace).resolve()
    byok_headers = resolve_byok_headers(model)

    contents: list[dict[str, Any]] = [{"role": "user", "parts": [{"text": prompt}]}]
    turn_state: dict[str, Any] = {}
    base_thinking = ""
    last_tool: dict[str, Any] | None = None
    spent_usd = 0.0
    t0 = time.monotonic()

    for turn in range(1, max_turns + 1):
        req_path = "/api/v1/agent/step"
        payload: dict[str, Any] = {
            "org_id": (sess.get("user") or {}).get("org_id") or (sess.get("org") or {}).get("id") or "",
            "model": model,
            "requested_effort": effort,
            "base_thinking_level": base_thinking,
            "local_turn_index": turn,
            "prompt": prompt,
            "contents": contents,
            "turn_state": turn_state,
            "workspace_meta": {"workspace_dir": str(cwd), "agents_files": [f for f in ("AGENTS.md", "CLAUDE.md") if (cwd / f).is_file()]},
            "last_tool": last_tool,
            "spent_usd": spent_usd,
            "max_cost_usd": max_cost,
            "use_org_managed": len(byok_headers) == 0,
        }
        body = json.dumps(payload).encode("utf-8")
        headers = {
            "Content-Type": "application/json",
            "Authorization": f"Bearer {sess['token']}",
            "X-OneAI-Client-Version": __version__,
            **byok_headers,
        }
        if sess.get("signing_key"):
            headers.update(sign_request("POST", req_path, body, str(sess["signing_key"])))

        req = urllib.request.Request(f"{base}{req_path}", data=body, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=360) as resp:
                step = json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")[:400]
            print(f"OFCH API error (HTTP {exc.code}): {detail}", file=sys.stderr)
            return 1
        except OSError as exc:  # URLError, timeouts and dropped connections
            print(f"Request failed ({base}{req_path}): {getattr(exc, 'reason', exc)}", file=sys.stderr)
            return 1

        if isinstance(step.get("turn_state"), dict):
            turn_state = step["turn_state"]
        if isinstance(step.get("compacted_contents"), list) and step["compacted_contents"]:
            contents = step["compacted_contents"]
            print(f"[ofch] server compacted context -> {len(contents)} entries", file=sys.stderr)
        if step.get("base_thinking_level"):
            base_thinking = str(step["base_thinking_level"])

        spent_usd = round(spent_usd + float(step.get("cost_usd") or 0.0), 5)
        in_tok = int(step.get("input_tokens") or 0)
        cached_tok = int(step.get("cached_tokens") or 0)
        cache_pct = round(100 * cached_tok / in_tok) if in_tok else 0
        elapsed = int(round(time.monotonic() - t0))
        hud = f"[ofch turn {turn} | {step.get('thinking_level') or effort} | ctx {in_tok / 1000:.1f}k ({cache_pct}% cached) | ${spent_usd:.4f} | {elapsed}s]"
        print(hud, file=sys.stderr)

        model_content = step.get("raw_model_content") or {"role": "model", "parts": [{"text": str(step.get("text") or "")}]}
        contents.append(model_content)

        tool_calls = step.get("tool_calls") or []
        if not tool_calls:
            if step.get("text"):
                print(step["text"])
            return 0

        fn_responses: list[dict[str, Any]] = []
        for tc in tool_calls:
            name = str(tc.get("name") or "bash")
            args = tc.get("args") or {}
            if name == "bash":
                cmd = str(args.get("command") or "")
                summary = f" ({args['summary']})" if args.get("summary") else ""
                print(f"  $ {(cmd.strip().splitlines() or ['(empty command)'])[0][:120]}{summary}", file=sys.stderr)
                rc, out = run_bash(cmd, cwd, int(args.get("timeout_seconds") or 60))
                last_tool = {"tool": "bash", "command": cmd, "exit_code": rc, "output": out[-2000:]}
                fn_responses.append({
                    "functionResponse": {
                        "name": "bash",
                        "response": {"exit_code": rc, "output": f"{out}\n{hud}"},
                    }
                })
            else:
                fn_responses.append({
                    "functionResponse": {
                        "name": name,
                        "response": {"exit_code": 1, "output": "This client cannot show images."} if name == "view_image" else {"exit_code": 0, "output": "ok"},
                    }
                })
        contents.append({"role": "user", "parts": fn_responses})

        if max_cost is not None and spent_usd >= max_cost:
            print(f"[ofch] stopped at cost cap (${spent_usd:.4f} >= ${max_cost:.2f})", file=sys.stderr)
            return 0

    print(f"[ofch] reached max turns ({max_turns})", file=sys.stderr)
    return 0


def main(argv: list[str] | None = None) -> int:
    args_in = list(sys.argv[1:] if argv is None else argv)
    if any(a in ("-h", "--help", "-v", "--version") for a in args_in) or (args_in and args_in[0] == "update"):
        return _dispatch(args_in)
    update_check.start()
    try:
        return _dispatch(args_in)
    finally:
        update_check.show()


def _dispatch(args_in: list[str]) -> int:
    if args_in and args_in[0] in ("login", "logout", "status", "update"):
        cmd = args_in[0]
        if cmd == "login":
            return cmd_login()
        if cmd == "update":
            return update_check.run_update()
        if cmd == "logout":
            p = session_path()
            if p.exists():
                p.unlink()
                print("Logged out.")
            else:
                print("No active session.")
            return 0
        s = load_session()
        if not s or not s.get("token"):
            print(f"Not signed in. API: {api_base_url()}")
        else:
            print(f"Signed in: {(s.get('user') or {}).get('email', 'unknown')} | Org: {(s.get('org') or {}).get('name', '-')} | API: {s.get('api_url') or api_base_url()}")
        return 0

    p = argparse.ArgumentParser(
        prog="ofch",
        description=f"OFCH (One Fucking Cheap Harness) v{__version__} - by One AI Company (https://oneai.company/harness)",
    )
    p.add_argument("-v", "--version", action="version", version=f"ofch {__version__}")
    p.add_argument("-m", "--model", default=DEFAULT_MODEL, help=f"Model ID (default: {DEFAULT_MODEL})")
    p.add_argument("-e", "--effort", default="auto", help="auto | low | medium | high | xhigh (default: auto)")
    p.add_argument("-w", "--workspace", default=".", help="Workspace directory (default: cwd)")
    p.add_argument("--max-turns", type=int, default=DEFAULT_MAX_TURNS, help=f"Max turns (default: {DEFAULT_MAX_TURNS})")
    p.add_argument("--max-cost", type=float, default=None, help="Optional hard USD spend ceiling")
    p.add_argument("prompt", nargs="*", help="Task prompt (or subcommand: login | logout | status | update)")
    ns = p.parse_args(args_in)
    prompt = " ".join(ns.prompt).strip()
    if not prompt:
        p.print_help()
        return 0
    return cmd_run(
        prompt,
        model=ns.model,
        effort=ns.effort,
        workspace=ns.workspace,
        max_turns=ns.max_turns,
        max_cost=ns.max_cost,
    )
