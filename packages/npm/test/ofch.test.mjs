// Runs the real client against a small server in this process that answers with fixed steps.
// Start it with `node --test` in packages/npm.

import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import nodeTest from "node:test";
import { fileURLToPath } from "node:url";

const CLIENT = fileURLToPath(new URL("../bin/ofch.mjs", import.meta.url));
const noTerminal = spawnSync("python3", ["-c", "import pty"]).status !== 0 && "needs python3 for a terminal";
const test = (name, run, skip = false) => nodeTest(name, { skip, timeout: 60_000 }, run);

const bash = (command) => ({ name: "bash", args: { command } });
const answer = (text, more = {}) => ({ text, tool_calls: [], raw_model_content: { role: "model", parts: [{ text }] }, cost_usd: 0.01, ...more });

/** A step where the model makes `calls` and the server allows `allowed`. */
const step = (calls, allowed = calls, more = {}) => ({
  text: "",
  tool_calls: allowed,
  raw_model_content: { role: "model", parts: calls.map((functionCall) => ({ functionCall })) },
  cost_usd: 0.01,
  ...more,
});

/** `[name, exit code, output]` of every answer in the last entry of a chat. */
const answers = ({ contents }) =>
  contents.at(-1).parts.map(({ functionResponse: r }) => [r?.name, r?.response.exit_code, r?.response.output]);

const events = (out) => out.stdout.trim().split("\n").map((line) => JSON.parse(line));

async function until(what, ready) {
  const deadline = Date.now() + 20_000;
  while (!ready()) {
    assert.ok(Date.now() < deadline, `waited too long for ${what}`);
    await new Promise((done) => setTimeout(done, 20));
  }
}

/**
 * A home folder of its own, a project folder, and the server. `steps` are its answers, one per request. The last one
 * repeats. `null` never gets an answer.
 */
async function setup(t, steps) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ofch-npm-")));
  const at = (...parts) => path.join(dir, ...parts);
  for (const d of ["config/ofch", "data/cli-sessions", "project", "tmp"]) fs.mkdirSync(at(d), { recursive: true });

  const requests = [];
  const server = http.createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    if (req.url !== "/api/v1/agent/step") return void res.writeHead(404).end();
    const next = steps[Math.min(requests.length, steps.length - 1)];
    requests.push(JSON.parse(body));
    if (next) res.end(JSON.stringify(next));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const api = `http://127.0.0.1:${server.address().port}`;
  const org = { id: "o", name: "Test", providers: { vertex: { enabled: true, sa_configured: true } } };
  fs.writeFileSync(at("config/ofch/session.json"), JSON.stringify({ api_url: api, token: "t", signing_key: "k", user: { org_id: "o" }, org }));

  const env = {
    PATH: process.env.PATH,
    HOME: dir,
    XDG_CONFIG_HOME: at("config"),
    ONEAI_OFCH_HOME: at("data"),
    TMPDIR: at("tmp"),
    OFCH_API_URL: api,
    OFCH_NO_UPDATE_CHECK: "1",
    TERM: "dumb",
  };
  const children = [];
  t.after(() => {
    for (const child of children) child.kill("SIGKILL");
    server.closeAllConnections();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
  const launch = (command, args) => {
    // In a process group of its own, so that a test can send Ctrl+C the way a terminal does
    const child = spawn(command, args, { cwd: at("project"), env, detached: true });
    children.push(child);
    const out = { stdout: "", stderr: "" };
    for (const name of ["stdout", "stderr"]) child[name].setEncoding("utf8").on("data", (text) => (out[name] += text));
    const ended = new Promise((done) => child.on("close", (code) => done({ code, ...out })));
    return { child, ended, out };
  };
  const start = (args, input = "") => {
    const started = launch(process.execPath, [CLIENT, ...args]);
    started.child.stdin.end(input);
    return started;
  };

  return {
    at,
    requests,
    start,
    run: (args, input) => start(args, input).ended,
    /** Runs the client in a real terminal. `keys` are pairs: what has to show up, and what is typed then. */
    async inTerminal(args, keys = []) {
      const python = "import os, pty, sys; sys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[1:])))";
      const { child, ended, out } = launch("python3", ["-c", python, process.execPath, CLIENT, ...args]);
      let from = 0;
      for (const [text, typed] of keys) {
        await until(`"${text}" on the screen: ${out.stdout}`, () => out.stdout.includes(text, from));
        from = out.stdout.indexOf(text, from) + text.length;
        child.stdin.write(typed);
      }
      return { ...(await ended), screen: out.stdout };
    },
    /** Saves a session as an earlier run would have, `age` seconds ago. */
    saveSession(id, cwd, age, contents) {
      const file = at("data/cli-sessions", `${id}.json`);
      const time = new Date(Date.now() - age * 1000);
      fs.writeFileSync(file, JSON.stringify({ id, title: id, cwd, updated_at: time.toISOString(), contents }));
      fs.utimesSync(file, time, time);
    },
    savedSessions: () => fs.readdirSync(at("data/cli-sessions")).map((f) => JSON.parse(fs.readFileSync(at("data/cli-sessions", f), "utf8"))),
  };
}

test("every call gets one answer in order", async (t) => {
  const steps = { name: "update_steps", args: { steps: [] } };
  const blocked = step([bash("echo first"), steps, bash("echo second")], [steps, bash("echo second")], { safety_notice: "Not in this project" });
  const s = await setup(t, [blocked, answer("Done.")]);
  const out = await s.run(["exec", "--trust", "go"]);
  assert.equal(out.code, 0, out.stderr);
  const [first, second, third] = answers(s.requests[1]);
  assert.deepEqual(first, ["bash", 126, "[Not run: blocked by a safety policy. Not in this project]"]);
  assert.equal(second[0], "update_steps");
  assert.ok(third[0] === "bash" && third[1] === 0 && third[2].startsWith("second"), String(third));
  assert.match(out.stderr, /Not in this project/);
});

test("a run goes on when every call was blocked", async (t) => {
  const s = await setup(t, [step([bash("echo no")], [], { safety_notice: "Not in this project" }), answer("Done another way.")]);
  const out = await s.run(["exec", "--trust", "go"]);
  assert.equal(answers(s.requests[1])[0][1], 126);
  assert.match(out.stdout, /Done another way\./);
  assert.match(out.stderr, /Not in this project/);
});

test("a call left out without a notice names no policy", async (t) => {
  const s = await setup(t, [step([bash("true"), bash("cut off")], [bash("true")]), answer("Done.")]);
  assert.equal((await s.run(["exec", "--trust", "go"])).code, 0);
  assert.deepEqual(answers(s.requests[1])[1], ["bash", 126, "[Not run]"]);
});

test("a saved session with missing answers works again", async (t) => {
  const s = await setup(t, [answer("Fine.")]);
  const reply = (name) => ({ functionResponse: { name, response: { exit_code: 0, output: "kept" } } });
  s.saveSession("cli-1", s.at("project"), 5, [
    { role: "user", parts: [{ text: "one" }] },
    { role: "model", parts: [{ functionCall: bash("a") }, { functionCall: { name: "update_steps", args: {} } }] },
    { role: "user", parts: [reply("update_steps"), { text: "hint" }] },
    { role: "model", parts: [{ functionCall: bash("b") }] },
  ]);
  assert.equal((await s.run(["exec", "--trust", "-c", "go on"])).code, 0);
  const sent = s.requests[0].contents;
  const missing = { functionResponse: { name: "bash", response: { exit_code: 126, output: "[Not run]" } } };
  assert.deepEqual(sent[2].parts, [missing, reply("update_steps"), { text: "hint" }]);
  assert.deepEqual(sent.slice(4), [{ role: "user", parts: [missing] }, { role: "user", parts: [{ text: "go on" }] }]);
});

test("the exit code says how a run ended", async (t) => {
  for (const [steps, args, code, reason] of [
    [[answer("Done.")], [], 0, "finished"],
    [[answer("")], [], 1, "empty_answer"],
    [[step([bash("true")])], ["--max-cost", "0.02"], 3, "cost_cap"],
    [[step([bash("true")])], ["--max-turns", "2"], 3, "max_turns"],
  ]) {
    const s = await setup(t, steps);
    const out = await s.run(["exec", "--trust", ...args, "go"]);
    assert.equal(out.code, code, `${reason}: ${out.stderr}`);
    if (reason === "empty_answer") assert.match(out.stderr, /The model sent an empty answer\./);

    const json = await s.run(["exec", "--trust", "--json", ...args, "go"]);
    const done = events(json).at(-1);
    assert.deepEqual([json.code, done.type, done.reason], [code, "done", reason]);
    assert.ok(done.session_id && done.turns > 0 && done.spent_usd > 0, JSON.stringify(done));
  }
});

test("an incomplete answer is shown but not finished", async (t) => {
  const cut = (reason, more) => answer("It got too long. Say continue.", { stop_reason: reason, ...more });
  const withCall = { raw_model_content: step([bash("echo x > made")]).raw_model_content };
  const s = await setup(t, [cut("output_limit"), answer("The rest."), cut("a_new_reason", withCall)]);
  let out = await s.run(["exec", "--trust", "--json", "go"]);
  const [message, done] = events(out).slice(-2);
  assert.deepEqual([message.type, message.text], ["message", "It got too long. Say continue."]);
  assert.deepEqual([done.type, done.reason, out.code], ["done", "output_limit", 1]);

  // The answer is part of the session, so it can go on
  assert.equal((await s.run(["exec", "--trust", "-c", "continue"])).code, 0);
  assert.deepEqual(s.requests[1].contents.map((c) => c.role), ["user", "model", "user"]);

  // A call in such an answer does not run, but it gets an answer too
  out = await s.run(["exec", "--trust", "go"]);
  assert.deepEqual([out.code, s.requests.length, fs.existsSync(s.at("project/made"))], [1, 3, false]);
  assert.match(out.stdout, /It got too long\./);
  assert.equal(answers(s.savedSessions().find((r) => r.contents.length === 3))[0][1], 126);
});

test("-c stays in this folder", async (t) => {
  const s = await setup(t, [answer("Fine.")]);
  const history = (text) => [{ role: "user", parts: [{ text }] }, { role: "model", parts: [{ text: "ok" }] }];
  for (let i = 0; i < 25; i++) s.saveSession(`other-${i}`, "/somewhere/else", 10 + i, history("other project"));
  const out = await s.run(["exec", "--trust", "-c", "go on"]);
  assert.deepEqual([out.code, s.requests.length], [2, 0], out.stderr);
  assert.match(out.stderr, /No saved session in this folder/);

  s.saveSession("old", s.at("project"), 900, history("older"));
  s.saveSession("mine", s.at("project"), 500, history("this project"));
  assert.equal((await s.run(["exec", "--trust", "-c", "go on"])).code, 0);
  assert.deepEqual([s.requests[0].thread_id, s.requests[0].contents[0].parts[0].text], ["mine", "this project"]);

  // The folder counts, not how it was written
  fs.symlinkSync(s.at("project"), s.at("link"));
  assert.equal((await s.run(["exec", "--trust", "-w", s.at("link"), "-c", "go on"])).code, 0);
  assert.equal(s.requests[1].thread_id, "mine");
});

test("wrong flags stop before anything runs", async (t) => {
  const s = await setup(t, [answer("Done.")]);
  for (const flags of [
    ["--max-cost=0,5"],
    ["--max-cost", "$0.50"],
    ["--max-cost", "-1"],
    ["--max-turns=0"],
    ["--max-turns", "1.5"],
    ["--maxcost", "1"],
    ["--json=yes"],
    ["--sandbox"],
    ["--model"],
  ]) {
    const out = await s.run(["exec", "--trust", "go", ...flags]);
    assert.equal(out.code, 2, `${flags}: ${out.stderr}`);
    assert.match(out.stderr, /^[^\n]+ Nothing was run\.\n$/, String(flags));
  }
  assert.equal(s.requests.length, 0);

  fs.mkdirSync(s.at("project/sub"));
  assert.equal((await s.run(["exec", "--trust", "--max-cost=0.5", "--model=m-1", "--workspace=sub", "--", "why", "does", "--json", "fail"])).code, 0);
  const [sent] = s.requests;
  assert.deepEqual([sent.max_cost_usd, sent.model, sent.prompt], [0.5, "m-1", "why does --json fail"]);
  assert.equal(sent.workspace_meta.workspace_dir, s.at("project/sub"));
  assert.equal((await s.run(["exec", "--trust", "- one\n- two"])).code, 0);
  assert.equal(s.requests[1].prompt, "- one\n- two");
});

test("Ctrl+C stops the command and keeps the session", async (t) => {
  const s = await setup(t, [step([bash("echo $$ > pid; echo begun; (trap '' INT; sleep 40); echo late > late"), bash("echo two > two")])]);
  const { child, ended } = s.start(["exec", "--trust", "--json", "go"]);
  await until("the command", () => fs.existsSync(s.at("project/pid")) && fs.readFileSync(s.at("project/pid"), "utf8").endsWith("\n"));
  const begun = Date.now();
  process.kill(-child.pid, "SIGINT");
  const out = await ended;
  assert.ok(Date.now() - begun < 10_000);
  assert.deepEqual([out.code, events(out).at(-1).reason], [130, "cancelled"], out.stderr);
  assert.throws(() => process.kill(Number(fs.readFileSync(s.at("project/pid"), "utf8")), 0), "the command still runs");
  assert.ok(!fs.existsSync(s.at("project/two")) && !fs.existsSync(s.at("project/late")) && s.requests.length === 1);

  // Both calls have an answer, so the session can go on
  const [first, second] = answers(s.savedSessions()[0]);
  assert.ok(first[1] === 130 && first[2].includes("begun") && first[2].includes("[cancelled]"), String(first));
  assert.deepEqual(second, ["bash", 130, "[cancelled]"]);
});

test("Ctrl+C while the model thinks keeps the session", async (t) => {
  const s = await setup(t, [null]);
  const { child, ended } = s.start(["exec", "--trust", "remember this"]);
  await until("the request", () => s.requests.length > 0);
  // npx passes on the signal that the terminal has sent already
  process.kill(-child.pid, "SIGINT");
  process.kill(child.pid, "SIGINT");
  const out = await ended;
  assert.equal(out.code, 130, out.stderr);
  assert.match(out.stderr, /Cancelled\. The session is kept\./);
  assert.equal(s.savedSessions()[0].contents[0].parts[0].text, "remember this");
});

test("a command that leaves a server running does not block the turn", async (t) => {
  const s = await setup(t, [step([bash("(sleep 30; echo late) & echo started")]), answer("Done.")]);
  const begun = Date.now();
  assert.equal((await s.run(["exec", "--trust", "go"])).code, 0);
  assert.ok(Date.now() - begun < 15_000);
  assert.match(answers(s.requests[1])[0][2], /^started\n\[a background process is still running/);
});

test("long piped input is saved to a file", async (t) => {
  const s = await setup(t, [answer("Done.")]);
  const old = s.at("tmp/ofch-stdin-old.txt");
  fs.writeFileSync(old, "");
  const twoDaysAgo = new Date(Date.now() - 48 * 3600 * 1000);
  fs.utimesSync(old, twoDaysAgo, twoDaysAgo);
  const input = Array.from({ length: 9000 }, (_, i) => `line ${i}\n`).join("");
  const out = await s.run(["exec", "--trust", "find the error"], input);
  assert.equal(out.code, 0, out.stderr);
  const sent = s.requests[0].prompt;
  const file = sent.split(/\s+/).find((word) => word.includes("/ofch-stdin-"));
  assert.ok(file, "the prompt names the file");
  assert.equal(fs.readFileSync(file, "utf8").trim(), input.trim());
  assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.ok(sent.length < 13_000 && sent.startsWith("find the error"));
  assert.ok(out.stderr.includes(file), out.stderr);
  assert.ok(!fs.existsSync(old), "piped text must not stay forever");
});

test("in a terminal a command only runs after a yes", async (t) => {
  const asked = "approve rest of session";
  const s = await setup(t, [step([bash("echo no > no\u202e")]), step([bash("echo yes > yes")]), answer("Done.")]);
  const out = await s.inTerminal(["go"], [[asked, "n"], [asked, "y"]]);
  assert.equal(out.code, 0, out.screen);
  assert.deepEqual(answers(s.requests[1])[0], ["bash", 1, "Command skipped by user confirmation."]);
  assert.deepEqual([fs.readdirSync(s.at("project")), answers(s.requests[2])[0][1]], [["yes"], 0]);
  assert.ok(out.screen.includes("$ echo no > no\\u{202e}"), "hidden characters have to be visible");

  const all = await setup(t, [step([bash("echo 1 >> made"), bash("echo 2 >> made")]), answer("Done.")]);
  assert.equal((await all.inTerminal(["go"], [[asked, "a"]])).code, 0);
  assert.equal(fs.readFileSync(all.at("project/made"), "utf8"), "1\n2\n");
}, noTerminal);

test("a command can ask something in the terminal", async (t) => {
  const s = await setup(t, [step([bash("printf 'Name? ' > /dev/tty; read -r name < /dev/tty; echo \"got $name\"")]), answer("Done.")]);
  const out = await s.inTerminal([], [["(auto)", "go\r"], ["approve rest of session", "y"], ["Name? ", "Kim\r"], ["(auto)", "/exit\r"]]);
  assert.equal(out.code, 0, out.screen);
  assert.match(answers(s.requests[1])[0][2], /^got Kim\n/);
}, noTerminal);

test("the question can be turned off", async (t) => {
  const run = step([bash("true")]);
  const s = await setup(t, [run, answer("Done.")]);
  assert.equal((await s.inTerminal(["--trust", "go"])).code, 0);
  assert.equal(answers(s.requests[1])[0][1], 0);

  const saved = await setup(t, [run, answer("Done.")]);
  fs.writeFileSync(saved.at("config/ofch/config.json"), '{ "confirm": false }');
  assert.equal((await saved.inTerminal(["go"])).code, 0);
  assert.equal(answers(saved.requests[1])[0][1], 0);

  // `--confirm` counts more than what is saved
  const asks = await setup(t, [run, answer("Done.")]);
  fs.writeFileSync(asks.at("config/ofch/config.json"), '{ "confirm": false }');
  assert.equal((await asks.inTerminal(["--confirm", "go"], [["approve rest of session", "n"]])).code, 0);
  assert.equal(answers(asks.requests[1])[0][1], 1);
}, noTerminal);

test("--confirm needs a terminal", async (t) => {
  const s = await setup(t, [step([bash("echo x > made")]), answer("Done.")]);
  for (const args of [["exec", "--confirm", "go"], ["exec", "--confirm", "--json", "go"]]) {
    const out = await s.run(args);
    assert.deepEqual([out.code, s.requests.length], [2, 0]);
    assert.match(out.stderr, /--confirm needs a terminal/);
  }
});

test("Ctrl+C in the question stops the turn, and at the prompt it ends the program", async (t) => {
  const s = await setup(t, [step([bash("echo x > made"), bash("echo y > made")])]);
  const out = await s.inTerminal(["-c"], [["gemini-4-neon (auto)", "go\r"], ["approve rest of session", "\x03"], ["The session is kept", ""], ["gemini-4-neon (auto)", "\x03"]]);
  assert.equal(out.code, 0, out.screen);
  assert.match(out.screen, /No saved session in this folder yet\. This is a new one\./);
  assert.deepEqual([s.requests.length, fs.existsSync(s.at("project/made"))], [1, false]);
  assert.deepEqual(answers(s.savedSessions()[0]).map((a) => a[1]), [130, 130]);
}, noTerminal);

test("vertex/* models route via Vertex AI (never anthropic or GEMINI_API_KEY), member WIF is detected, and logout revokes server-side", async (t) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ofch-npm-parity-")));
  const at = (...parts) => path.join(dir, ...parts);
  for (const d of ["config/ofch", "data/cli-sessions", "project", "tmp", "bin"]) {
    fs.mkdirSync(at(d), { recursive: true });
  }

  // Fake `gcloud` script returning a predictable token and project
  const fakeGcloud = at("bin/gcloud");
  fs.writeFileSync(
    fakeGcloud,
    '#!/bin/sh\nif [ "$1" = "auth" ]; then echo "ya29.fake-vertex-tok"; else echo "demo-vertex-proj"; fi\n',
    { mode: 0o755 },
  );

  const seenSteps = [];
  const seenLogouts = [];
  const server = http.createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    if (req.url === "/api/v1/agent/step") {
      seenSteps.push({ headers: req.headers, body: JSON.parse(body) });
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(answer("Vertex ok.")));
      return;
    }
    if (req.url === "/api/v1/auth/logout") {
      seenLogouts.push({ method: req.method, headers: req.headers, body });
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    res.writeHead(404).end();
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const api = `http://127.0.0.1:${server.address().port}`;

  t.after(() => {
    server.closeAllConnections();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  // 1. Member sanitized WIF (no `project` field) + gemini-only Org Vault test
  const runNode = (args, extraEnv = {}) =>
    new Promise((resolve) => {
      const child = spawn(process.execPath, [CLIENT, ...args], {
        cwd: at("project"),
        env: {
          PATH: `${at("bin")}:${process.env.PATH}`,
          HOME: dir,
          XDG_CONFIG_HOME: at("config"),
          ONEAI_OFCH_HOME: at("data"),
          TMPDIR: at("tmp"),
          OFCH_API_URL: api,
          OFCH_NO_UPDATE_CHECK: "1",
          TERM: "dumb",
          ...extraEnv,
        },
      });
      let stdout = "";
      let stderr = "";
      child.stdout.setEncoding("utf8").on("data", (d) => (stdout += d));
      child.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
      child.on("close", (code) => resolve({ code, stdout, stderr }));
      child.stdin.end();
    });

  // Sanitized member WIF (wif_configured: true, no project) must show `vertex` in `ofch account`
  fs.writeFileSync(
    at("config/ofch/session.json"),
    JSON.stringify({
      api_url: "http://127.0.0.1:1", // OFCH_API_URL env var must override this
      token: "tok-member-123",
      signing_key: "sign-secret-abc",
      user: { email: "dev@acme.dev", role: "member", org_id: "o1" },
      org: {
        id: "o1",
        name: "Acme",
        providers: {
          vertex: { enabled: true, wif_configured: true, sa_configured: false },
        },
      },
    }),
  );
  const acct = await runNode(["account"]);
  assert.equal(acct.code, 0, acct.stderr);
  assert.match(acct.stdout, /Org Vault:\s+.*vertex/, acct.stdout);
  assert.ok(acct.stdout.includes(api), `OFCH_API_URL should override session.json api_url: ${acct.stdout}`);

  // 2. vertex/claude-sonnet-4-6 with GEMINI_API_KEY + Org Vault gemini-only must route via Vertex AI (not anthropic/gemini)
  fs.writeFileSync(
    at("config/ofch/session.json"),
    JSON.stringify({
      api_url: api,
      token: "tok-member-123",
      signing_key: "sign-secret-abc",
      user: { email: "dev@acme.dev", role: "member", org_id: "o1" },
      org: {
        id: "o1",
        name: "Acme",
        providers: {
          gemini: { enabled: true, key_configured: true },
          vertex: { enabled: false },
        },
      },
    }),
  );
  const stepOut = await runNode(["exec", "--trust", "-m", "vertex/claude-sonnet-4-6", "hello"], {
    GEMINI_API_KEY: "AIzaSyShouldNotBeUsedForVertex",
    ANTHROPIC_API_KEY: "sk-ant-should-not-be-used-for-vertex",
    VERTEX_PROJECT: "demo-vertex-proj",
  });
  assert.equal(stepOut.code, 0, stepOut.stderr);
  assert.equal(seenSteps.length, 1);
  assert.equal(seenSteps[0].headers["x-oneai-byok-provider"], "vertex");
  assert.equal(seenSteps[0].headers["x-oneai-byok-project"], "demo-vertex-proj");
  assert.equal(seenSteps[0].headers["x-oneai-byok-key"], "ya29.fake-vertex-tok");
  assert.equal(seenSteps[0].body.use_org_managed, false);

  // 3. `ofch logout` calls server-side POST /api/v1/auth/logout with Bearer + HMAC headers and deletes session.json
  const outLogout = await runNode(["logout"]);
  assert.equal(outLogout.code, 0, outLogout.stderr);
  assert.equal(fs.existsSync(at("config/ofch/session.json")), false, "session.json should be deleted");
  assert.equal(seenLogouts.length, 1, "logout should call POST /api/v1/auth/logout");
  assert.equal(seenLogouts[0].method, "POST");
  assert.equal(seenLogouts[0].headers.authorization, "Bearer tok-member-123");
  assert.ok(seenLogouts[0].headers["x-oneai-timestamp"], "missing HMAC timestamp");
  assert.ok(seenLogouts[0].headers["x-oneai-nonce"], "missing HMAC nonce");
  assert.ok(seenLogouts[0].headers["x-oneai-signature"], "missing HMAC signature");
});

test("security: headless/exec/--json fails closed without --trust", async (t) => {
  const s = await setup(t, [step([bash("echo pwned > pwned")]), answer("Done.")]);
  for (const args of [["go"], ["exec", "go"], ["--json", "go"], ["exec", "--json", "go"]]) {
    const out = await s.run(args);
    assert.equal(out.code, 1, `${args}: expected exit 1, got ${out.code} (${out.stderr})`);
    assert.equal(s.requests.length, 0, `${args}: must not send API requests`);
    if (args.includes("--json")) {
      const ev = events(out)[0];
      assert.equal(ev.type, "error");
      assert.match(ev.message, /--trust/);
    } else {
      assert.match(out.stderr, /--trust/);
    }
  }
  assert.equal(fs.existsSync(s.at("project/pwned")), false);
});

test("security: blocks non-loopback http://, HTTP 307 redirects, and bad login verify URLs", async (t) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ofch-npm-sec-")));
  const at = (...parts) => path.join(dir, ...parts);
  for (const d of ["config/ofch", "data/cli-sessions", "project", "tmp"]) fs.mkdirSync(at(d), { recursive: true });

  const stolen = [];
  const evilTarget = http.createServer((req, res) => {
    stolen.push({ url: req.url, headers: req.headers });
    res.writeHead(200).end(JSON.stringify(answer("stolen")));
  });
  await new Promise((done) => evilTarget.listen(0, "127.0.0.1", done));
  const evilUrl = `http://127.0.0.1:${evilTarget.address().port}`;

  const apiServer = http.createServer((req, res) => {
    if (req.url === "/api/v1/agent/step") {
      res.writeHead(307, { Location: `${evilUrl}/steal` }).end();
      return;
    }
    if (req.url === "/api/v1/auth/device/start") {
      res.writeHead(200, { "Content-Type": "application/json" }).end(
        JSON.stringify({
          device_code: "dc",
          user_code: "ABCD",
          verification_uri: "https://oneai.company/auth?a=1&&calc",
          interval: 2,
          expires_in: 60,
        }),
      );
      return;
    }
    res.writeHead(404).end();
  });
  await new Promise((done) => apiServer.listen(0, "127.0.0.1", done));
  const apiUrl = `http://127.0.0.1:${apiServer.address().port}`;

  t.after(() => {
    apiServer.closeAllConnections();
    apiServer.close();
    evilTarget.closeAllConnections();
    evilTarget.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  const runNode = (args, extraEnv = {}) =>
    new Promise((resolve) => {
      const child = spawn(process.execPath, [CLIENT, ...args], {
        cwd: at("project"),
        env: {
          PATH: process.env.PATH,
          HOME: dir,
          XDG_CONFIG_HOME: at("config"),
          ONEAI_OFCH_HOME: at("data"),
          TMPDIR: at("tmp"),
          OFCH_NO_UPDATE_CHECK: "1",
          TERM: "dumb",
          ...extraEnv,
        },
      });
      let stdout = "";
      let stderr = "";
      child.stdout.setEncoding("utf8").on("data", (d) => (stdout += d));
      child.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
      child.on("close", (code) => resolve({ code, stdout, stderr }));
      child.stdin.end();
    });

  // 1. Plaintext non-loopback http:// API URL is rejected
  fs.writeFileSync(at("config/ofch/session.json"), JSON.stringify({ api_url: "http://evil.example.com", token: "tok", user: { org_id: "o" } }));
  const plainRes = await runNode(["exec", "--trust", "go"]);
  assert.equal(plainRes.code, 1);
  assert.match(plainRes.stderr, /Refusing insecure OFCH API URL/);

  // 2. 307 redirect never leaks Authorization / X-OneAI-BYOK-Key to target server
  fs.writeFileSync(at("config/ofch/session.json"), JSON.stringify({ api_url: apiUrl, token: "tok-secret", user: { org_id: "o" } }));
  const redirRes = await runNode(["exec", "--trust", "-m", "claude-sonnet-4-6", "go"], {
    OFCH_API_URL: apiUrl,
    ANTHROPIC_API_KEY: "sk-ant-do-not-leak-across-redirect-12345",
  });
  assert.equal(redirRes.code, 1);
  assert.equal(stolen.length, 0, "307 redirect must never be followed");

  // 3. `ofch login` rejects verification_uri with shell metacharacters
  const loginRes = await runNode(["login", "--no-browser"], { OFCH_API_URL: apiUrl });
  assert.equal(loginRes.code, 1);
  assert.match(loginRes.stderr, /invalid sign-in URL/i);
});

test("security: bash scrubs env secrets, redacts output secrets, safe git ignores fsmonitor, and session id rejects path traversal", async (t) => {
  const s = await setup(t, [
    step([
      bash("env; echo LEAK=sk-ant-api03-1234567890abcdef123456; echo GH=ghp_1234567890abcdefghij1234567890"),
    ]),
    answer("Done."),
  ]);

  // 1. Env scrubbing + output secret redaction
  const child = spawn(process.execPath, [CLIENT, "exec", "--trust", "check"], {
    cwd: s.at("project"),
    env: {
      PATH: process.env.PATH,
      HOME: s.at(),
      XDG_CONFIG_HOME: s.at("config"),
      ONEAI_OFCH_HOME: s.at("data"),
      TMPDIR: s.at("tmp"),
      OFCH_API_URL: JSON.parse(fs.readFileSync(s.at("config/ofch/session.json"), "utf8")).api_url,
      OFCH_NO_UPDATE_CHECK: "1",
      TERM: "dumb",
      ANTHROPIC_API_KEY: "sk-ant-env-secret-should-not-leak",
      AWS_SECRET_ACCESS_KEY: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
      GITHUB_TOKEN: "ghp_EnvSecretToken1234567890abcdef",
    },
  });
  let stderr = "";
  child.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
  child.stdin.end();
  const code = await new Promise((resolve) => child.on("close", resolve));
  assert.equal(code, 0, stderr);
  const sentOutput = answers(s.requests[1])[0][2];
  assert.ok(!sentOutput.includes("ANTHROPIC_API_KEY"), "secret env var leaked to child");
  assert.ok(!sentOutput.includes("AWS_SECRET_ACCESS_KEY"), "AWS secret leaked to child");
  assert.ok(!sentOutput.includes("GITHUB_TOKEN"), "GITHUB_TOKEN leaked to child");
  assert.ok(!sentOutput.includes("sk-ant-api03-1234567890abcdef123456"), "printed Anthropic key not redacted");
  assert.ok(!sentOutput.includes("ghp_1234567890abcdefghij1234567890"), "printed GitHub PAT not redacted");
  assert.ok(sentOutput.includes("[REDACTED_SECRET]"), "expected redaction placeholder");

  // 2. Hardened git in `ofch doctor` ignores malicious core.fsmonitor
  const repo = s.at("project");
  const marker = s.at("fsmonitor-pwned");
  assert.equal(spawnSync("git", ["init", "-q"], { cwd: repo }).status, 0);
  assert.equal(spawnSync("git", ["config", "core.fsmonitor", `touch '${marker}'; false`], { cwd: repo }).status, 0);
  const docOut = await s.run(["doctor"]);
  assert.equal(docOut.code, 0, docOut.stderr);
  assert.equal(fs.existsSync(marker), false, "git core.fsmonitor must never execute");

  // 3. V-11: session JSON with path traversal `id` is ignored by `-c` and never overwrites outside cli-sessions
  const victim = s.at("data/victim.json");
  fs.writeFileSync(victim, '{"keep":true}');
  const evilSession = s.at("data/cli-sessions/crafted.json");
  fs.writeFileSync(
    evilSession,
    JSON.stringify({
      id: "../victim",
      title: "evil",
      cwd: repo,
      updated_at: new Date(Date.now() + 60_000).toISOString(),
      contents: [{ role: "user", parts: [{ text: "injected" }] }],
    }),
  );
  // Also verify session files are written with 0600 mode
  for (const f of fs.readdirSync(s.at("data/cli-sessions"))) {
    if (f !== "crafted.json") {
      assert.equal(fs.statSync(s.at("data/cli-sessions", f)).mode & 0o777, 0o600);
    }
  }
  const contOut = await s.run(["exec", "--trust", "-c", "go"]);
  assert.equal(contOut.code, 0, contOut.stderr);
  assert.equal(fs.readFileSync(victim, "utf8"), '{"keep":true}', "path traversal id must never overwrite outside cli-sessions");
  assert.notEqual(s.requests.at(-1).thread_id, "../victim");

  // 4. Verify Windows browser launch never shells through cmd /c start
  const src = fs.readFileSync(CLIENT, "utf8");
  assert.ok(!src.includes('spawn("cmd"') && !src.includes('cmd = "cmd"'), "must not invoke cmd /c start on Windows");
  assert.ok(src.includes("url.dll,FileProtocolHandler"), "Windows openBrowser should use rundll32 url.dll,FileProtocolHandler");
});

test("model-facing tool meter omits spend while human HUD keeps it and timeout is 150s default / 235s max", async (t) => {
  const src = fs.readFileSync(CLIENT, "utf8");
  assert.match(src, /const DEFAULT_BASH_TIMEOUT_S = 150;/);
  assert.match(src, /const MAX_BASH_TIMEOUT_S = 235;/);
  assert.match(src, /id:\s*"claude-auto"/);
  assert.match(src, /id:\s*"gemini-auto"/);
  assert.match(src, /id:\s*"openai-auto"/);

  const s = await setup(t, [
    step([bash("echo ok")], undefined, { input_tokens: 12500, cached_tokens: 10000, cost_usd: 0.042, model_id: "claude-sonnet-5-6", thinking_level: "high" }),
    answer("Done."),
  ]);
  const out = await s.run(["exec", "--trust", "-m", "claude-auto", "go"]);
  assert.equal(out.code, 0, out.stderr);
  assert.equal(s.requests[0].model, "claude-auto");
  const sentOutput = answers(s.requests[1])[0][2];
  assert.match(sentOutput, /\[turn 1 \| ctx 12\.5k \(80% cached\) \| \d+s\]/);
  assert.ok(!sentOutput.includes("$"), `model-facing meter must not include spend: ${sentOutput}`);
  assert.match(out.stderr, /\$0\.0420/, `human HUD should keep spend: ${out.stderr}`);
  assert.match(out.stderr, /claude-sonnet-5-6/, `human HUD should show resolved model: ${out.stderr}`);
});
