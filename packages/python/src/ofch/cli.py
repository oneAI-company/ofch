"""Thin local executor CLI for One AI Company Cloud (POST /api/v1/agent/step).

Zero proprietary prompts, thresholds, or compaction logic live in this package;
all harness orchestration runs server-side with per-session HMAC-SHA256 signing.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import math
import os
import re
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


def visible_text(text: str) -> str:
    """Makes invisible characters visible, so that a command cannot hide or rewrite part of itself on screen."""
    hidden = r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]"
    return re.sub(hidden, lambda m: f"\\u{{{ord(m[0]):x}}}", text)


def forget_typed_keys() -> None:
    """What was typed before a question appears is not an answer to it."""
    try:
        import termios
    except ImportError:  # Windows
        import msvcrt

        while msvcrt.kbhit():
            msvcrt.getwch()
    else:
        termios.tcflush(sys.stdin, termios.TCIFLUSH)


def confirm_command(title: str, command: str) -> str:
    """Asks before a command runs. Shows all of it: anything left out would be approved without being seen.

    Returns "run", "all" or "skip".
    """
    print(f"  ? {visible_text(title or 'Approve command?')}", file=sys.stderr)
    for i, line in enumerate(visible_text(command).split("\n")):
        print(f"    {' ' if i else '$'} {line}", file=sys.stderr)
    forget_typed_keys()
    while True:
        print("  y = run, n = skip, a = run this one and all others: ", end="", file=sys.stderr, flush=True)
        line = sys.stdin.readline()
        choice = {"y": "run", "n": "skip", "a": "all"}.get(line.strip().lower())
        if choice or not line:
            return choice or "skip"


def tool_answer(name: str, exit_code: int, output: str) -> dict[str, Any]:
    return {"functionResponse": {"name": name, "response": {"exit_code": exit_code, "output": output}}}


def blocked_output(notice: Any) -> str:
    """What the model reads about a call that did not run. The notice says why. Without one it was not a policy."""
    why = str(notice or "").strip()
    return f"[Not run: blocked by a safety policy. {why}]" if why else "[Not run]"


def calls_to_answer(model_content: dict[str, Any], allowed: list[dict[str, Any]]) -> list[tuple[dict[str, Any], bool]]:
    """The calls that need an answer, and whether each may run.

    Every call of the model needs exactly one answer, in the same order. A blocked call stays in the history but is
    missing in `allowed`.
    """

    def key(call: dict[str, Any]) -> tuple[str, Any]:
        return str(call.get("name") or "bash"), call.get("args") or {}

    left = list(allowed)
    calls = []
    for call in [p["functionCall"] for p in model_content.get("parts") or [] if p.get("functionCall")]:
        match = next((i for i, a in enumerate(left) if key(a) == key(call)), None)
        calls.append((call, False) if match is None else (left.pop(match), True))
    return calls or [(call, True) for call in allowed]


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


def cmd_run(prompt: str, *, model: str, effort: str, workspace: str, max_turns: int, max_cost: float | None, confirm: bool) -> int:
    """Returns 0 when the task is finished, 1 after a problem and 3 when `--max-turns` or `--max-cost` ended it."""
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

        # Set when the model could not finish its answer. The text says why.
        stop_reason = step.get("stop_reason")
        calls = [] if stop_reason else calls_to_answer(model_content, step.get("tool_calls") or [])
        if not calls:
            text = str(step.get("text") or "")
            if not text.strip():
                print("The model sent an empty answer.", file=sys.stderr)
                return 1
            print(text)
            return 1 if stop_reason else 0

        fn_responses: list[dict[str, Any]] = []
        for tc, may_run in calls:
            name = str(tc.get("name") or "bash")
            args = tc.get("args") or {}
            cmd = str(args.get("command") or "")
            if name == "bash" and not (confirm and may_run):
                summary = f" ({args['summary']})" if args.get("summary") else ""
                print(f"  $ {(cmd.strip().splitlines() or ['(empty command)'])[0][:120]}{summary}", file=sys.stderr)
            if not may_run:
                out = blocked_output(step.get("safety_notice"))
                print(f"  {name}: {out}", file=sys.stderr)
                fn_responses.append(tool_answer(name, 126, out))
            elif name == "bash":
                choice = confirm_command(str(args.get("summary") or ""), cmd) if confirm else "run"
                if choice == "skip":
                    fn_responses.append(tool_answer(name, 1, "Command skipped by user confirmation."))
                    continue
                confirm = confirm and choice != "all"
                rc, out = run_bash(cmd, cwd, int(args.get("timeout_seconds") or 60))
                last_tool = {"tool": "bash", "command": cmd, "exit_code": rc, "output": out[-2000:]}
                fn_responses.append(tool_answer(name, rc, f"{out}\n{hud}"))
            elif name == "view_image":
                fn_responses.append(tool_answer(name, 1, "This client cannot show images."))
            else:
                fn_responses.append(tool_answer(name, 0, "ok"))
        contents.append({"role": "user", "parts": fn_responses})

        if max_cost is not None and spent_usd >= max_cost:
            print(f"[ofch] stopped at cost cap (${spent_usd:.4f} >= ${max_cost:.2f})", file=sys.stderr)
            return 3

    print(f"[ofch] reached max turns ({max_turns})", file=sys.stderr)
    return 3


def _turns(text: str) -> int:
    if not text.isdecimal() or int(text) < 1:
        raise argparse.ArgumentTypeError(f'needs a whole number like 20, not "{text}"')
    return int(text)


def _cost(text: str) -> float:
    try:
        usd = float(text)
    except ValueError:
        usd = -1.0
    if not 0 <= usd < math.inf:
        raise argparse.ArgumentTypeError(f'needs a number like 0.50, not "{text}"')
    return usd


def main(argv: list[str] | None = None) -> int:
    args_in = list(sys.argv[1:] if argv is None else argv)
    if any(a in ("-h", "--help", "-v", "--version") for a in args_in) or (args_in and args_in[0] == "update"):
        return _dispatch(args_in)
    update_check.start()
    try:
        return _dispatch(args_in)
    except KeyboardInterrupt:
        print("Cancelled.", file=sys.stderr)
        return 130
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
    p.add_argument("--max-turns", type=_turns, default=DEFAULT_MAX_TURNS, help=f"Max turns (default: {DEFAULT_MAX_TURNS})")
    p.add_argument("--max-cost", type=_cost, default=None, help="Optional hard USD spend ceiling")
    p.add_argument("--confirm", action="store_true", help="Ask before every command (default in a terminal)")
    p.add_argument("--trust", action="store_true", help="Don't ask before commands")
    p.add_argument("prompt", nargs="*", help="Task prompt (or subcommand: exec | login | logout | status | update)")
    in_terminal = sys.stdin.isatty() and sys.stderr.isatty()
    is_exec = args_in[:1] == ["exec"]
    ns = p.parse_args(args_in[1:] if is_exec else args_in)
    if ns.confirm and not in_terminal:
        p.error("--confirm needs a terminal to ask in")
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
        # There is no sandbox here, so asking is the only protection
        confirm=ns.confirm or (in_terminal and not is_exec and not ns.trust),
    )
