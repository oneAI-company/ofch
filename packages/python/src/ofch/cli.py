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
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from . import __version__, update_check

DEFAULT_API_URL = "https://ofch.oneai.company"
DEFAULT_MODEL = "gemini-4-neon"
DEFAULT_MAX_TURNS = 40
MAX_OUTPUT_CHARS = 12_000
MAX_BASH_OUTPUT_CHARS = 128_000

_FORBIDDEN_URL_CHARS = re.compile(r'[\x00-\x1f\x7f\s\\"\'`<>|^;]')
_VALID_URL_HOST = re.compile(r"^[A-Za-z0-9.\-:\[\]]+$")

SAFE_SANDBOX_ENV_EXACT = frozenset({
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLORTERM",
    "NO_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "FORCE_COLOR",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TMPDIR",
    "TMP",
    "TEMP",
    "COLUMNS",
    "LINES",
    "PWD",
    "SHLVL",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "CI",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "VOLTA_HOME",
    "NVM_DIR",
    "FNM_DIR",
    "GOPATH",
    "GOROOT",
    "GOMODCACHE",
    "GOCACHE",
    "VIRTUAL_ENV",
    "CONDA_DEFAULT_ENV",
    "CONDA_PREFIX",
    "PYENV_ROOT",
    "PNPM_HOME",
    "BUN_INSTALL",
    "DENO_DIR",
    "JAVA_HOME",
    "ANDROID_HOME",
    "SDKROOT",
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "LDFLAGS",
    "PKG_CONFIG_PATH",
    "MANPATH",
    "INFOPATH",
})

_SAFE_WIN32_ENV_UPPER = frozenset({
    "PATH",
    "SYSTEMROOT",
    "COMSPEC",
    "PATHEXT",
    "WINDIR",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "MSYSTEM",
    "TEMP",
    "TMP",
})

_SECRET_REDACT_PATTERNS: list[tuple[re.Pattern[str], str]] = [
    (re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----"), "[REDACTED_SECRET]"),
    (re.compile(r"\bsk-ant-[A-Za-z0-9_-]{12,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bsk-[A-Za-z0-9_-]{24,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})"), "[REDACTED_SECRET]"),
    (re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"), "[REDACTED_SECRET]"),
    (re.compile(r"\bABSK[A-Za-z0-9+/=_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bAIza[0-9A-Za-z_-]{20,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bAQ\.[A-Za-z0-9_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bya29\.[0-9A-Za-z_.-]{20,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\b(?:sk|rk)_(?:org_)?(?:live|test)_[0-9A-Za-z]{12,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bpk_live_[A-Za-z0-9_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bwhsec_[A-Za-z0-9_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bre_[A-Za-z0-9]{8}_[A-Za-z0-9]{16,}\b"), "[REDACTED_SECRET]"),
    (re.compile(r"\bre_[A-Za-z0-9]{16,}\b"), "[REDACTED_SECRET]"),
    (re.compile(r"\boneai_gw_[A-Za-z0-9_-]{16,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bnpm_[A-Za-z0-9]{30,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bxox[baprs]-[0-9A-Za-z-]{10,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"), "[REDACTED_SECRET]"),
    (re.compile(r"\bBearer[ \t]+[A-Za-z0-9_.\-/+=]{24,}"), "Bearer [REDACTED_SECRET]"),
]


class NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Refuses all HTTP 3xx redirects so Authorization and X-OneAI-BYOK-Key never leak across hosts."""

    def redirect_request(self, req: urllib.request.Request, fp: Any, code: int, msg: str, headers: Any, newurl: str) -> None:
        raise urllib.error.HTTPError(newurl or req.full_url, code, f"HTTP redirect ({code}) blocked", headers, fp)


_NO_REDIRECT_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirectHandler())


def validate_external_http_url(url: str, *, allow_loopback_http: bool = False) -> str:
    """Validate an HTTP(S) URL before transmitting credentials or displaying login links."""
    if not isinstance(url, str) or not url:
        raise ValueError("URL must not be empty.")
    if _FORBIDDEN_URL_CHARS.search(url):
        raise ValueError("URL contains forbidden whitespace, control, or shell characters.")
    if "&&" in url:
        raise ValueError("URL contains forbidden `&&` sequence.")
    parsed = urllib.parse.urlsplit(url)
    scheme = parsed.scheme.lower()
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("URL must not contain userinfo credentials.")
    if "://" in url:
        after_scheme = url.split("://", 1)[1]
        authority = re.split(r"[/?#]", after_scheme, maxsplit=1)[0]
        if "@" in authority:
            raise ValueError("URL authority must not contain `@`.")
    host = (parsed.hostname or "").lower()
    if not host:
        raise ValueError("URL is missing a host.")
    # Check raw host portion (including brackets for IPv6)
    raw_netloc = parsed.netloc
    raw_host = raw_netloc.rsplit(":", 1)[0] if (":" in raw_netloc and not raw_netloc.endswith("]")) else raw_netloc
    if not raw_host or not _VALID_URL_HOST.fullmatch(raw_host):
        raise ValueError("URL host contains invalid characters.")
    # Reject invalid IPv6 literals or unbracketed colons
    is_strict_loopback = host in ("localhost", "127.0.0.1") or (host == "::1" and raw_host == "[::1]")
    if scheme == "https":
        return url
    if scheme == "http" and allow_loopback_http and is_strict_loopback:
        return url
    if scheme == "http":
        raise ValueError("Only https:// URLs are allowed (non-loopback http:// is blocked).")
    raise ValueError(f"Unsupported URL scheme `{scheme}`: only https:// is allowed.")


def write_private_file_atomic(path: Path, data: str | bytes) -> None:
    """Atomically write a private 0600 file via O_CREAT|O_EXCL temp file + replace, rejecting symlinks."""
    try:
        st = os.lstat(path)
        if stat.S_ISLNK(st.st_mode) or stat.S_ISDIR(st.st_mode):
            raise OSError(f"Refusing to write private file through symlink or directory: {path}")
    except FileNotFoundError:
        pass

    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    raw = data.encode("utf-8") if isinstance(data, str) else data
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW

    tmp: Path | None = None
    fd: int | None = None
    for _ in range(8):
        cand = path.parent / f".{path.name}.tmp-{os.getpid()}-{secrets.token_hex(8)}"
        try:
            fd = os.open(cand, flags, 0o600)
            tmp = cand
            break
        except FileExistsError:
            continue
    if fd is None or tmp is None:
        raise OSError("Could not allocate unique temporary file.")

    try:
        view = memoryview(raw)
        written = 0
        while written < len(view):
            written += os.write(fd, view[written:])
        if hasattr(os, "fchmod"):
            os.fchmod(fd, 0o600)
        os.fsync(fd)
        os.close(fd)
        fd = None
        try:
            st = os.lstat(path)
            if stat.S_ISLNK(st.st_mode) or stat.S_ISDIR(st.st_mode):
                raise OSError(f"Refusing to write private file through symlink or directory: {path}")
        except FileNotFoundError:
            pass
        os.replace(tmp, path)
        tmp = None
    finally:
        if fd is not None:
            try:
                os.close(fd)
            except OSError:
                pass
        if tmp is not None:
            try:
                os.unlink(tmp)
            except OSError:
                pass


def is_safe_sandbox_env_key(key: str) -> bool:
    if key in SAFE_SANDBOX_ENV_EXACT or key.startswith("LC_") or key.startswith("XDG_"):
        return True
    if os.name == "nt" and key.upper() in _SAFE_WIN32_ENV_UPPER:
        return True
    return False


def build_sandboxed_env() -> dict[str, str]:
    clean = {k: v for k, v in os.environ.items() if is_safe_sandbox_env_key(k)}
    clean["NPM_CONFIG_USERCONFIG"] = "/dev/null"
    clean["GIT_TERMINAL_PROMPT"] = "0"
    clean["PYTHONUNBUFFERED"] = "1"
    return clean


def redact_secrets(text: str) -> str:
    out = text
    for pat, repl in _SECRET_REDACT_PATTERNS:
        out = pat.sub(repl, out)
    return out


def api_base_url() -> str:
    return (os.environ.get("OFCH_API_URL") or DEFAULT_API_URL).strip().rstrip("/")


def effective_api_base_url(sess: dict[str, Any] | None = None) -> str:
    env_url = (os.environ.get("OFCH_API_URL") or "").strip().rstrip("/")
    if env_url:
        return env_url
    sess_url = str((sess or {}).get("api_url") or "").strip().rstrip("/")
    return sess_url or DEFAULT_API_URL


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
    write_private_file_atomic(session_path(), json.dumps(data, indent=2) + "\n")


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
    validate_external_http_url(url, allow_loopback_http=True)
    body = json.dumps(payload).encode("utf-8")
    hdrs = {"Content-Type": "application/json", **(headers or {})}
    req = urllib.request.Request(url, data=body, headers=hdrs, method="POST")
    try:
        with _NO_REDIRECT_OPENER.open(req, timeout=timeout) as resp:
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


DEFAULT_BASH_TIMEOUT_S = 150
MAX_BASH_TIMEOUT_S = 235


def run_bash(command: str, cwd: Path, timeout_s: int = DEFAULT_BASH_TIMEOUT_S) -> tuple[int, str]:
    if not command.strip():
        return 2, "Empty command: nothing was run"
    tout = max(5, min(MAX_BASH_TIMEOUT_S, int(timeout_s or DEFAULT_BASH_TIMEOUT_S)))
    proc = subprocess.Popen(
        ["bash", "-lc", command],
        cwd=str(cwd),
        env=build_sandboxed_env(),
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
    combined = redact_secrets("\n".join(c for c in chunks if c).strip())
    return rc, truncate_middle(combined, MAX_BASH_OUTPUT_CHARS)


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


AUTO_DIRECT_FALLBACK: dict[str, tuple[str, str]] = {
    "claude-auto": ("claude-sonnet-5-6", "low"),
    "vertex/claude-auto": ("vertex/claude-sonnet-5-6", "low"),
    "gemini-auto": ("gemini-4-neon", "auto"),
    "openai-auto": ("gpt-5.5", "auto"),
}


def resolve_direct_byok_model(model: str, effort: str = "auto") -> tuple[str, str] | None:
    spec = AUTO_DIRECT_FALLBACK.get((model or "").strip().lower())
    if not spec:
        return None
    eff = (effort or "auto").strip().lower() or "auto"
    return spec[0], (spec[1] if eff == "auto" else eff)


def resolve_byok_headers(model: str) -> dict[str, str]:
    m = (model or "").strip().lower()
    if m.startswith("vertex/"):
        return {}
    if (m.startswith("claude-") or any(k in m for k in ("opus", "sonnet", "haiku"))) and os.environ.get("ANTHROPIC_API_KEY"):
        return {
            "X-OneAI-BYOK-Provider": "anthropic",
            "X-OneAI-BYOK-Key": os.environ["ANTHROPIC_API_KEY"].strip(),
        }
    if (m.startswith("openai-") or m.startswith("gpt") or m.startswith("o3") or m.startswith("o4")) and os.environ.get("OPENAI_API_KEY"):
        return {
            "X-OneAI-BYOK-Provider": "openai",
            "X-OneAI-BYOK-Key": os.environ["OPENAI_API_KEY"].strip(),
        }
    return {}


def cmd_login() -> int:
    base = api_base_url()
    try:
        validate_external_http_url(base, allow_loopback_http=True)
    except ValueError as exc:
        print(f"Refusing insecure OFCH API URL `{base}`: {exc}", file=sys.stderr)
        return 1
    try:
        start = _http_post_json(f"{base}/api/v1/auth/device/start", {"client_name": f"ofch-py/{__version__}"}, timeout=30)
    except Exception as exc:
        print(f"Device login start failed: {exc}", file=sys.stderr)
        return 1
    verify_uri = str(start.get("verification_uri") or "")
    try:
        validate_external_http_url(verify_uri, allow_loopback_http=True)
    except ValueError as exc:
        print(f"Server returned invalid sign-in URL: {exc}", file=sys.stderr)
        return 1
    print(f"\nOpen this URL to approve OFCH:\n  {verify_uri}\n\nCode: {start['user_code']}\n")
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


def cmd_run(prompt: str, *, model: str, effort: str, workspace: str, max_turns: int, max_cost: float | None, confirm: bool, trust: bool = False) -> int:
    """Returns 0 when the task is finished, 1 after a problem and 3 when `--max-turns` or `--max-cost` ended it."""
    if not confirm and not trust:
        print(
            "The fallback CLI has no OS sandbox, and nobody can be asked before a command runs here, so nothing was run. To run without protection, add `--trust`.",
            file=sys.stderr,
        )
        return 1
    sess = load_session()
    if not sess or not sess.get("token"):
        print("Not signed in. Run `ofch login` first (or set OFCH_API_URL for a custom endpoint).", file=sys.stderr)
        return 1
    base = effective_api_base_url(sess)
    try:
        validate_external_http_url(base, allow_loopback_http=True)
    except ValueError as exc:
        print(f"Refusing insecure OFCH API URL `{base}`: {exc}", file=sys.stderr)
        return 1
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
        resolved_hdr = ""
        fallback_resolved = ""
        try:
            with _NO_REDIRECT_OPENER.open(req, timeout=360) as resp:
                resolved_hdr = str(resp.headers.get("X-OneAI-Resolved-Model") or "").strip()
                step = json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")[:400]
            auto_fb = resolve_direct_byok_model(model, effort) if exc.code == 400 else None
            low_det = detail.lower()
            if auto_fb and any(
                k in low_det for k in ("invalid model", "unknown model", "unsupported model", "model_not_found", model.lower())
            ):
                fb_payload = {**payload, "model": auto_fb[0], "requested_effort": auto_fb[1]}
                fb_body = json.dumps(fb_payload).encode("utf-8")
                fb_headers = dict(headers)
                if sess.get("signing_key"):
                    fb_headers.update(sign_request("POST", req_path, fb_body, str(sess["signing_key"])))
                fb_req = urllib.request.Request(f"{base}{req_path}", data=fb_body, headers=fb_headers, method="POST")
                try:
                    with _NO_REDIRECT_OPENER.open(fb_req, timeout=360) as resp:
                        resolved_hdr = str(resp.headers.get("X-OneAI-Resolved-Model") or "").strip()
                        step = json.loads(resp.read().decode("utf-8"))
                    fallback_resolved = auto_fb[0]
                except urllib.error.HTTPError as exc2:
                    detail2 = exc2.read().decode("utf-8", errors="replace")[:400]
                    print(f"OFCH API error (HTTP {exc2.code}): {detail2}", file=sys.stderr)
                    return 1
            else:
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
        resolved_model = str(step.get("resolved_model") or step.get("model_id") or resolved_hdr or fallback_resolved or "").strip()
        model_tag = f"{resolved_model} | " if (resolved_model and resolved_model != model) else ""
        hud = f"[ofch turn {turn} | {model_tag}{step.get('thinking_level') or effort} | ctx {in_tok / 1000:.1f}k ({cache_pct}% cached) | ${spent_usd:.4f} | {elapsed}s]"
        model_meter = f"[turn {turn} | ctx {in_tok / 1000:.1f}k ({cache_pct}% cached) | {elapsed}s]"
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
                rc, out = run_bash(cmd, cwd, int(args.get("timeout_seconds") or DEFAULT_BASH_TIMEOUT_S))
                last_tool = {"tool": "bash", "command": cmd, "exit_code": rc, "output": out[-2000:]}
                fn_responses.append(tool_answer(name, rc, f"{out}\n{model_meter}"))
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


def _show_full_brand() -> bool:
    env_raw = (os.environ.get("OFCH_FULL_BRAND") or "").strip().lower()
    if env_raw in ("1", "true", "yes", "on"):
        return True
    if env_raw in ("0", "false", "no", "off"):
        return False
    try:
        home = Path(os.environ.get("ONEAI_OFCH_HOME") or (Path.home() / ".one-ai-company-ofch"))
        data = json.loads((home / "settings.json").read_text(encoding="utf-8"))
        return data.get("show_full_brand_name") is True
    except Exception:
        return False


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

    brand_label = "OFCH (One Fucking Cheap Harness)" if _show_full_brand() else "OFCH"
    p = argparse.ArgumentParser(
        prog="ofch",
        description=f"{brand_label} v{__version__} - by One AI Company (https://oneai.company/harness)",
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
    can_ask = in_terminal and not is_exec
    if not can_ask and not ns.trust:
        print(
            "The fallback CLI has no OS sandbox, and nobody can be asked before a command runs here, so nothing was run. To run without protection, add `--trust`.",
            file=sys.stderr,
        )
        return 1
    return cmd_run(
        prompt,
        model=ns.model,
        effort=ns.effort,
        workspace=ns.workspace,
        max_turns=ns.max_turns,
        max_cost=ns.max_cost,
        # There is no sandbox here, so asking is the only protection
        confirm=ns.confirm or (can_ask and not ns.trust),
        trust=ns.trust,
    )
