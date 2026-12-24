"""Starts the native `ofch` that ships in this package.

Computers without a native build get the simple Python client in `cli.py`.
"""
from __future__ import annotations

import os
import platform
import subprocess
import sys
from pathlib import Path

from . import cli

TARGETS = {
    ("darwin", "arm64"): "aarch64-apple-darwin",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("linux", "aarch64"): "aarch64-unknown-linux-gnu",
}


def native_binary() -> Path | None:
    target = TARGETS.get((sys.platform, platform.machine()))
    file = Path(__file__).parent / "vendor" / (target or "none") / "ofch"
    if not file.is_file():
        return None
    try:
        if not os.access(file, os.X_OK):
            file.chmod(0o755)
        # Alpine and older Linux systems lack the C library that the binary needs
        if sys.platform == "linux":
            subprocess.run([file, "--version"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    except (OSError, subprocess.CalledProcessError):
        return None
    return file


def installed_with() -> str:
    """The native client shows the update command that fits this."""
    where = sys.prefix + "/"
    if "/pipx/" in where:
        return "pipx"
    if "/uv/tools/" in where:
        return "uv"
    if "/uv/" in where:
        return "uvx"
    return "pip"


def main() -> int:
    native = native_binary()
    if native:
        os.environ["OFCH_INSTALLED_WITH"] = installed_with()
        os.environ["OFCH_PYTHON"] = sys.executable
        os.execv(native, [str(native), *sys.argv[1:]])
    if sys.stderr.isatty():
        print("There is no native ofch for this computer yet. This simple version has no sandbox, skills, MCP or undo.", file=sys.stderr)
    return cli.main()
