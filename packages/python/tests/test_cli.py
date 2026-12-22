"""Runs the real client against a small server in this process that answers with fixed steps.

Start it with `python3 -m pytest packages/python/tests`.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

SRC = Path(__file__).resolve().parents[1] / "src"


def bash(command: str) -> dict:
    return {"name": "bash", "args": {"command": command}}


def step(calls: list[dict], allowed: list[dict] | None = None, **more) -> dict:
    """A step where the model makes `calls` and the server allows `allowed`."""
    parts = [{"functionCall": call} for call in calls]
    return {"text": "", "tool_calls": calls if allowed is None else allowed, "raw_model_content": {"role": "model", "parts": parts}, "cost_usd": 0.01, **more}


def answer(text: str, **more) -> dict:
    return {"text": text, "tool_calls": [], "raw_model_content": {"role": "model", "parts": [{"text": text}]}, "cost_usd": 0.01, **more}


class Setup:
    """A home folder of its own, a project folder, and the server. The last step repeats."""

    def __init__(self, path: Path) -> None:
        self.project = path / "project"
        self.project.mkdir()
        self.config = path / "config"
        (self.config / "ofch").mkdir(parents=True)
        self.steps: list[dict] = []
        self.requests: list[dict] = []
        setup = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                reply = json.dumps(setup.steps[min(len(setup.requests), len(setup.steps) - 1)]).encode()
                setup.requests.append(request)
                self.send_response(200)
                self.send_header("Content-Length", str(len(reply)))
                self.end_headers()
                self.wfile.write(reply)

            def log_message(self, *_: object) -> None:
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        api = f"http://127.0.0.1:{self.server.server_port}"
        session = {"api_url": api, "token": "t", "signing_key": "k", "user": {"org_id": "o"}}
        (self.config / "ofch" / "session.json").write_text(json.dumps(session))
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(path),
            "XDG_CONFIG_HOME": str(self.config),
            "PYTHONPATH": str(SRC),
            "PYTHONDONTWRITEBYTECODE": "1",
            "OFCH_API_URL": api,
            "OFCH_NO_UPDATE_CHECK": "1",
        }

    def start(self, *args: str) -> subprocess.Popen[str]:
        code = "import sys; from ofch.cli import main; sys.exit(main())"
        return subprocess.Popen(
            [sys.executable, "-c", code, *args], cwd=self.project, env=self.env, text=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )

    def run(self, *args: str) -> tuple[int, str, str]:
        process = self.start(*args)
        out, err = process.communicate(timeout=60)
        return process.returncode, out, err

    def in_terminal(self, *args: str, keys: list[tuple[str, str]]) -> tuple[int, str]:
        """Runs the client in a real terminal. `keys` are pairs: what has to show up, and what is typed then."""
        import pty

        ours, theirs = pty.openpty()
        code = "import sys; from ofch.cli import main; sys.exit(main())"
        command = [sys.executable, "-c", code, *args]
        process = subprocess.Popen(command, cwd=self.project, env=self.env, stdin=theirs, stdout=theirs, stderr=theirs)
        os.close(theirs)
        screen, start = "", 0

        def read() -> bool:
            nonlocal screen
            try:
                new = os.read(ours, 4096)
            except OSError:  # Linux: the other side is closed
                new = b""
            screen += new.decode()
            return bool(new)

        for shown, typed in keys:
            while shown not in screen[start:]:
                assert read(), f"no {shown!r} in {screen}"
            start = len(screen)
            os.write(ours, typed.encode())
        while read():
            pass
        os.close(ours)
        return process.wait(timeout=20), screen

    def answers(self, request: int) -> list[tuple[str, int, str]]:
        """`(name, exit code, output)` of every answer in the last entry of a request."""
        replies = [part["functionResponse"] for part in self.requests[request]["contents"][-1]["parts"]]
        return [(r["name"], r["response"]["exit_code"], r["response"]["output"]) for r in replies]


@pytest.fixture
def ofch(tmp_path: Path):
    setup = Setup(tmp_path.resolve())
    yield setup
    setup.server.shutdown()
    setup.server.server_close()


def test_every_call_gets_one_answer_in_order(ofch: Setup) -> None:
    steps = {"name": "update_steps", "args": {"steps": []}}
    first, second = bash("echo first"), bash("echo second")
    ofch.steps = [step([first, steps, second], [steps, second], safety_notice="Not in this project"), answer("Done.")]
    code, _, err = ofch.run("go")
    assert code == 0, err
    got = ofch.answers(1)
    assert [name for name, _, _ in got] == ["bash", "update_steps", "bash"]
    assert got[0][1:] == (126, "[Not run: blocked by a safety policy. Not in this project]")
    assert got[2][1] == 0 and got[2][2].startswith("second")
    assert "Not in this project" in err


def test_a_run_goes_on_when_every_call_was_blocked(ofch: Setup) -> None:
    ofch.steps = [step([bash("echo no")], [], safety_notice="Not in this project"), answer("Done another way.")]
    code, out, err = ofch.run("go")
    assert (code, out, len(ofch.requests)) == (0, "Done another way.\n", 2)
    assert ofch.answers(1)[0][1] == 126 and "Not in this project" in err


def test_a_call_left_out_without_a_notice_names_no_policy(ofch: Setup) -> None:
    ofch.steps = [step([bash("true"), bash("cut off")], [bash("true")]), answer("Done.")]
    assert ofch.run("go")[0] == 0
    assert ofch.answers(1)[1] == ("bash", 126, "[Not run]")


@pytest.mark.parametrize(
    ("steps", "args", "code", "shown"),
    [
        ([answer("Done.")], [], 0, "Done."),
        ([answer("")], [], 1, "The model sent an empty answer."),
        ([answer("It got too long.", stop_reason="output_limit")], [], 1, "It got too long."),
        ([answer("Not today.", stop_reason="a_new_reason")], [], 1, "Not today."),
        ([step([bash("true")])], ["--max-cost", "0.02"], 3, "stopped at cost cap"),
        ([step([bash("true")])], ["--max-turns=2"], 3, "reached max turns (2)"),
    ],
)
def test_the_exit_code_says_how_a_run_ended(ofch: Setup, steps: list[dict], args: list[str], code: int, shown: str) -> None:
    ofch.steps = steps
    got, out, err = ofch.run(*args, "go")
    assert got == code and shown in out + err, err


@pytest.mark.parametrize("args", [["--max-cost=-1"], ["--max-cost", "nan"], ["--max-cost=0,5"], ["--max-turns", "0"], ["--max-turns=1.5"], ["--maxcost", "1"]])
def test_wrong_flags_stop_before_anything_runs(ofch: Setup, args: list[str]) -> None:
    ofch.steps = [answer("Done.")]
    code, _, err = ofch.run(*args, "go")
    assert (code, ofch.requests) == (2, []), err


@pytest.mark.skipif(os.name == "nt", reason="needs process signals")
def test_ctrl_c_stops_the_command(ofch: Setup) -> None:
    ofch.steps = [step([bash("echo $$ > pid; sleep 40")])]
    process = ofch.start("go")
    pid_file = ofch.project / "pid"
    deadline = time.monotonic() + 20
    while not (pid_file.exists() and pid_file.read_text().endswith("\n")):
        assert time.monotonic() < deadline, "waited too long for the command"
        time.sleep(0.02)
    process.send_signal(signal.SIGINT)
    _, err = process.communicate(timeout=10)
    assert (process.returncode, len(ofch.requests)) == (130, 1)
    assert err.endswith("Cancelled.\n"), err
    with pytest.raises(ProcessLookupError):
        os.kill(int(pid_file.read_text()), 0)


@pytest.mark.skipif(os.name == "nt", reason="needs a Unix terminal")
def test_in_a_terminal_it_asks_before_each_command(ofch: Setup) -> None:
    hidden = "echo two\x1b[2K; echo more"
    calls = [bash("echo one > one"), bash(hidden), bash("echo three > three"), bash("echo four > four")]
    ofch.steps = [step(calls), answer("Done.")]
    question = "all others: "
    code, screen = ofch.in_terminal("go", keys=[(question, "maybe\n"), (question, "y\n"), (question, "n\n"), (question, "a\n")])
    assert code == 0, screen
    assert [(rc, out.splitlines()[0]) for _, rc, out in ofch.answers(1)] == [
        (0, "(no output)"),
        (1, "Command skipped by user confirmation."),
        (0, "(no output)"),
        (0, "(no output)"),
    ]
    assert (ofch.project / "four").exists()
    assert "$ echo two\\u{1b}[2K; echo more" in screen


@pytest.mark.skipif(os.name == "nt", reason="needs a Unix terminal")
@pytest.mark.parametrize("args", [["exec", "go"], ["--trust", "go"]])
def test_exec_and_trust_do_not_ask(ofch: Setup, args: list[str]) -> None:
    ofch.steps = [step([bash("echo one > one")]), answer("Done.")]
    code, screen = ofch.in_terminal(*args, keys=[])
    assert code == 0 and (ofch.project / "one").exists(), screen
    assert ofch.requests[0]["prompt"] == "go"


def test_confirm_without_a_terminal_runs_nothing(ofch: Setup) -> None:
    ofch.steps = [answer("Done.")]
    code, _, err = ofch.run("--confirm", "go")
    assert (code, ofch.requests) == (2, []) and "needs a terminal" in err
