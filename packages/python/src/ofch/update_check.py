"""Daily "is there a newer version?" check. The npm, PyPI and Rust CLIs share the cached answer.

The feed only supplies version numbers. The update commands are fixed in here.
"""
from __future__ import annotations

import json
import os
import re
import sys
import threading
import time
import urllib.request
from pathlib import Path
from typing import Any

from . import __version__

FEED_URL = "https://oneai.company/updates/ofch.json"
INTERVAL_MS = 24 * 60 * 60 * 1000
RETRY_MS = 60 * 60 * 1000
CHANNELS = ("npm", "pypi", "crates", "github")
_VERSION = re.compile(r"(\d{1,6})\.(\d{1,6})\.(\d{1,6})", re.ASCII)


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


def _write_cache(next_check_ms: int, latest: dict[str, str]) -> None:
    try:
        p = cache_path()
        p.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = p.with_name(f"{p.name}.{os.getpid()}.tmp")
        tmp.write_text(json.dumps({"next_check_ms": next_check_ms, "latest": latest}) + "\n", encoding="utf-8")
        os.chmod(tmp, 0o600)
        os.replace(tmp, p)
    except OSError:
        pass  # A read-only home only means we ask again next time.


def enabled() -> bool:
    off = any(os.environ.get(k) for k in ("CI", "OFCH_NO_UPDATE_CHECK", "NO_UPDATE_NOTIFIER"))
    return bool(sys.stderr and sys.stderr.isatty()) and not off


def _refresh(previous: dict[str, Any], now_ms: int) -> None:
    try:
        req = urllib.request.Request(
            os.environ.get("OFCH_UPDATE_FEED_URL") or FEED_URL,
            headers={"User-Agent": f"ofch-py/{__version__}"},
        )
        with urllib.request.urlopen(req, timeout=3) as resp:
            cli = json.loads(resp.read(65536))["cli"]
        latest = {c: cli[c] for c in CHANNELS if parse_version(cli.get(c))}
        _write_cache(now_ms + INTERVAL_MS, latest)
    except Exception:
        old = previous.get("latest")
        _write_cache(now_ms + RETRY_MS, old if isinstance(old, dict) else {})


def start() -> None:
    """Refresh the cache in the background when it is older than a day. Never delays the command."""
    if not enabled():
        return
    cache, now_ms = read_cache(), int(time.time() * 1000)
    due = cache.get("next_check_ms")
    if isinstance(due, (int, float)) and 0 < due - now_ms <= INTERVAL_MS:
        return
    threading.Thread(target=_refresh, args=(cache, now_ms), daemon=True).start()


def update_command(prefix: str | None = None) -> str:
    where = (prefix or sys.prefix).replace("\\", "/")
    if "/pipx/" in where:
        return "pipx upgrade ofch"
    if "/uv/tools/" in where:
        return "uv tool upgrade ofch"
    if "/uv/" in where:
        return "uvx ofch@latest"
    return "pip install -U ofch"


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
