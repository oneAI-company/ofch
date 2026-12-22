// Runs the real client against a small server in this process that answers with fixed steps.
// Start it with `node --test` in packages/npm.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import nodeTest from "node:test";
import { fileURLToPath } from "node:url";

const CLIENT = fileURLToPath(new URL("../bin/ofch.mjs", import.meta.url));
const test = (name, run) => nodeTest(name, { timeout: 60_000 }, run);

const answer = (text, more = {}) => ({ text, tool_calls: [], raw_model_content: { role: "model", parts: [{ text }] }, cost_usd: 0.01, ...more });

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
  const start = (args, input = "") => {
    const child = spawn(process.execPath, [CLIENT, ...args], { cwd: at("project"), env });
    children.push(child);
    const out = { stdout: "", stderr: "" };
    for (const name of ["stdout", "stderr"]) child[name].setEncoding("utf8").on("data", (text) => (out[name] += text));
    const ended = new Promise((done) => child.on("close", (code) => done({ code, ...out })));
    child.stdin.end(input);
    return { child, ended };
  };

  return {
    at,
    requests,
    start,
    run: (args, input) => start(args, input).ended,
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

test("-c stays in this folder", async (t) => {
  const s = await setup(t, [answer("Fine.")]);
  const history = (text) => [{ role: "user", parts: [{ text }] }, { role: "model", parts: [{ text: "ok" }] }];
  for (let i = 0; i < 25; i++) s.saveSession(`other-${i}`, "/somewhere/else", 10 + i, history("other project"));
  const out = await s.run(["exec", "-c", "go on"]);
  assert.deepEqual([out.code, s.requests.length], [2, 0], out.stderr);
  assert.match(out.stderr, /No saved session in this folder/);

  s.saveSession("old", s.at("project"), 900, history("older"));
  s.saveSession("mine", s.at("project"), 500, history("this project"));
  assert.equal((await s.run(["exec", "-c", "go on"])).code, 0);
  assert.deepEqual([s.requests[0].thread_id, s.requests[0].contents[0].parts[0].text], ["mine", "this project"]);

  // The folder counts, not how it was written
  fs.symlinkSync(s.at("project"), s.at("link"));
  assert.equal((await s.run(["exec", "-w", s.at("link"), "-c", "go on"])).code, 0);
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
    const out = await s.run(["exec", "go", ...flags]);
    assert.equal(out.code, 2, `${flags}: ${out.stderr}`);
    assert.match(out.stderr, /^[^\n]+ Nothing was run\.\n$/, String(flags));
  }
  assert.equal(s.requests.length, 0);

  fs.mkdirSync(s.at("project/sub"));
  assert.equal((await s.run(["exec", "--max-cost=0.5", "--model=m-1", "--workspace=sub", "--", "why", "does", "--json", "fail"])).code, 0);
  const [sent] = s.requests;
  assert.deepEqual([sent.max_cost_usd, sent.model, sent.prompt], [0.5, "m-1", "why does --json fail"]);
  assert.equal(sent.workspace_meta.workspace_dir, s.at("project/sub"));
  assert.equal((await s.run(["exec", "- one\n- two"])).code, 0);
  assert.equal(s.requests[1].prompt, "- one\n- two");
});

test("long piped input is saved to a file", async (t) => {
  const s = await setup(t, [answer("Done.")]);
  const old = s.at("tmp/ofch-stdin-old.txt");
  fs.writeFileSync(old, "");
  const twoDaysAgo = new Date(Date.now() - 48 * 3600 * 1000);
  fs.utimesSync(old, twoDaysAgo, twoDaysAgo);
  const input = Array.from({ length: 9000 }, (_, i) => `line ${i}\n`).join("");
  const out = await s.run(["exec", "find the error"], input);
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
