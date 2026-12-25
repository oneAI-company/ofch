"""Hourly "is there a newer version?" check. The npm, PyPI and Rust CLIs share the cached answer.

The feed only supplies version numbers. The update commands are fixed in here.
"""
from __future__ import annotations

import json
import os
import re
import secrets
import stat
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from . import __version__

FEED_URL = "https://oneai.company/updates/ofch.json"
INTERVAL_MS = 60 * 60 * 1000
RETRY_MS = 2 * 60 * 1000
CHANNELS = ("npm", "pypi", "crates", "github")
_VERSION = re.compile(r"(\d{1,6})\.(\d{1,6})\.(\d{1,6})", re.ASCII)
_FORBIDDEN_URL_CHARS = re.compile(r'[\x00-\x1f\x7f\s\\"\'`<>|^;]')
_VALID_URL_HOST = re.compile(r"^[A-Za-z0-9.\-:\[\]]+$")


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req: urllib.request.Request, fp: Any, code: int, msg: str, headers: Any, newurl: str) -> None:
        raise urllib.error.HTTPError(newurl or req.full_url, code, f"HTTP redirect ({code}) blocked", headers, fp)


_NO_REDIRECT_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoRedirectHandler())


def _validate_feed_url(url: str) -> str:
    if not url or _FORBIDDEN_URL_CHARS.search(url) or "&&" in url:
        raise ValueError("invalid feed URL")
    parsed = urllib.parse.urlsplit(url)
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("userinfo not allowed")
    host = (parsed.hostname or "").lower()
    raw_netloc = parsed.netloc
    raw_host = raw_netloc.rsplit(":", 1)[0] if (":" in raw_netloc and not raw_netloc.endswith("]")) else raw_netloc
    if not host or not raw_host or not _VALID_URL_HOST.fullmatch(raw_host):
        raise ValueError("invalid host")
    scheme = parsed.scheme.lower()
    if scheme == "https":
        return url
    if scheme == "http" and (host in ("localhost", "127.0.0.1") or (host == "::1" and raw_host == "[::1]")):
        return url
    raise ValueError("only https:// or loopback http:// allowed")


def parse_version(value: Any) -> tuple[int, ...] | None:
    m = _VERSION.fullmatch(value) if isinstance(value, str) else None
    return tuple(int(x) for x in m.groups()) if m else None


def is_newer(candidate: Any, current: str) -> bool:
    a, b = parse_version(candidate), parse_version(current)
    return bool(a and b and a > b)


def cache_path() -> Path:
    base = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
    return base / "ofch" / "update-check.json"


def read_cache() -> dict[str, Any]:
    try:
        data = json.loads(cache_path().read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def _write_cache(next_check_ms: int, latest: dict[str, str], *, clear_snooze: bool = False) -> None:
    try:
        data = read_cache()
        data["next_check_ms"] = next_check_ms
        data["latest"] = latest
        if clear_snooze:
            data.pop("snoozed_version", None)
            data.pop("snoozed_until_ms", None)
        p = cache_path()
        try:
            st = os.lstat(p)
            if stat.S_ISLNK(st.st_mode) or stat.S_ISDIR(st.st_mode):
                return
        except FileNotFoundError:
            pass
        p.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        raw = (json.dumps(data) + "\n").encode("utf-8")
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
        if hasattr(os, "O_NOFOLLOW"):
            flags |= os.O_NOFOLLOW
        tmp = p.with_name(f".{p.name}.tmp-{os.getpid()}-{secrets.token_hex(8)}")
        fd = os.open(tmp, flags, 0o600)
        try:
            os.write(fd, raw)
            if hasattr(os, "fchmod"):
                os.fchmod(fd, 0o600)
            os.fsync(fd)
        finally:
            os.close(fd)
        try:
            os.replace(tmp, p)
        except OSError:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise
    except OSError:
        pass  # A read-only home only means we ask again next time.


def enabled() -> bool:
    off = any(os.environ.get(k) for k in ("CI", "OFCH_NO_UPDATE_CHECK", "NO_UPDATE_NOTIFIER"))
    return bool(sys.stderr and sys.stderr.isatty()) and not off


def _refresh(previous: dict[str, Any], now_ms: int) -> None:
    try:
        url = _validate_feed_url((os.environ.get("OFCH_UPDATE_FEED_URL") or FEED_URL).strip())
        req = urllib.request.Request(
            url,
            headers={"User-Agent": f"ofch-py/{__version__}"},
        )
        with _NO_REDIRECT_OPENER.open(req, timeout=3) as resp:
            cli = json.loads(resp.read(65536))["cli"]
        latest = {c: cli[c] for c in CHANNELS if parse_version(cli.get(c))}
        _write_cache(now_ms + INTERVAL_MS, latest)
    except Exception:
        old = previous.get("latest")
        _write_cache(now_ms + RETRY_MS, old if isinstance(old, dict) else {})


def start() -> None:
    """Refresh the cache in the background when it is older than an hour. Never delays the command."""
    if not enabled():
        return
    cache, now_ms = read_cache(), int(time.time() * 1000)
    due = cache.get("next_check_ms")
    if isinstance(due, (int, float)) and 0 < due - now_ms <= INTERVAL_MS:
        return
    threading.Thread(target=_refresh, args=(cache, now_ms), daemon=True).start()


def update_argv(prefix: str | None = None) -> tuple[list[str], str, bool]:
    where = (prefix or sys.prefix).replace("\\", "/")
    if "/pipx/" in where:
        return (["pipx", "upgrade", "ofch"], "pipx upgrade ofch", False)
    if "/uv/tools/" in where:
        return (["uv", "tool", "upgrade", "ofch"], "uv tool upgrade ofch", False)
    if "/uv/" in where:
        return (["uvx", "ofch@latest"], "uvx ofch@latest", True)
    return ([sys.executable, "-m", "pip", "install", "-U", "ofch"], "pip install -U ofch", False)


def update_command(prefix: str | None = None) -> str:
    return update_argv(prefix)[1]


def run_update() -> int:
    """Check the feed now and upgrade via the detected Python installer."""
    argv, display_cmd, ephemeral = update_argv()
    try:
        url = _validate_feed_url((os.environ.get("OFCH_UPDATE_FEED_URL") or FEED_URL).strip())
        req = urllib.request.Request(
            url,
            headers={"User-Agent": f"ofch-py/{__version__}"},
        )
        with _NO_REDIRECT_OPENER.open(req, timeout=3) as resp:
            cli = json.loads(resp.read(65536))["cli"]
        latest_map = {c: cli[c] for c in CHANNELS if parse_version(cli.get(c))}
    except Exception:
        print(f"Could not check for updates (network unreachable).\n  Manual update: {display_cmd}", file=sys.stderr)
        return 1

    now_ms = int(time.time() * 1000)
    latest = latest_map.get("pypi")
    if not is_newer(latest, __version__):
        _write_cache(now_ms + INTERVAL_MS, latest_map, clear_snooze=True)
        print(f"OFCH v{__version__} is already up to date.")
        return 0

    _write_cache(now_ms + INTERVAL_MS, latest_map)
    print(f"Update available  {__version__} -> {latest}")
    if ephemeral:
        print(f"Running via uvx. Exit and run:\n  {display_cmd}")
        return 0
    print(f"Running: {display_cmd}")
    rc = subprocess.call(argv)
    if rc == 0:
        _write_cache(now_ms + INTERVAL_MS, latest_map, clear_snooze=True)
        print(f"Updated to {latest}.")
        return 0
    print(f"Update failed (exit {rc}). Run manually:\n  {display_cmd}", file=sys.stderr)
    return 1


def notice(current: str = __version__, color: bool = False) -> str:
    versions = read_cache().get("latest")
    latest = versions.get("pypi") if isinstance(versions, dict) else None
    if not is_newer(latest, current):
        return ""

    def style(code: str, text: str) -> str:
        return f"\x1b[{code}m{text}\x1b[0m" if color else text

    bar = style("32", "▌")
    title = f"{style('1', 'Update available')}  {style('2', current + ' →')} {style('1;32', latest)}"
    return f"{bar} {title}\n{bar} {update_command()}"


def show() -> None:
    if not enabled():
        return
    color = not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb"
    text = notice(color=color)
    if text:
        try:
            print(f"\n{text}\n", file=sys.stderr)
        except UnicodeEncodeError:
            pass  # Legacy terminals without the bar character.
