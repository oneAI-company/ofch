import test from "node:test";
import assert from "node:assert/strict";
import { ThreadLruCache, applyLoadedSkills, threadRenderSignature } from "../src/lib/threadCache.ts";

function makeThread(overrides = {}) {
  return {
    id: "thr-1",
    project_id: "proj-1",
    project_name: "demo",
    title: "Test thread",
    workspace_path: "/tmp/demo",
    repo_path: "/tmp/demo",
    workspace_mode: "local",
    branch: "main",
    base_sha: "abc123",
    model: "claude-sonnet-4-5",
    effort: "auto",
    max_cost_usd: 0,
    status: "idle",
    turns: 1,
    turn1_tokens: 1000,
    ctx_tokens: 2000,
    cache_pct: 80,
    cost_usd: 0.01,
    skills_loaded: [],
    pr_url: "",
    updated_at: "2026-12-28T20:00:00Z",
    history: [
      { kind: "user", text: "hi" },
      { kind: "turn", turn: 1, text: "hello" },
    ],
    ...overrides,
  };
}

test("ThreadLruCache evicts least-recently-used entry and refreshes recency on get", () => {
  const cache = new ThreadLruCache(2);
  cache.set("t1", { thread: makeThread({ id: "t1" }), artifacts: [], compact: true, includeThoughts: false, fetchedAt: 1 });
  cache.set("t2", { thread: makeThread({ id: "t2" }), artifacts: [], compact: true, includeThoughts: false, fetchedAt: 2 });

  // Touch t1 so t2 becomes least-recently-used
  assert.equal(cache.get("t1")?.thread.id, "t1");

  cache.set("t3", { thread: makeThread({ id: "t3" }), artifacts: [], compact: true, includeThoughts: false, fetchedAt: 3 });
  assert.equal(cache.has("t1"), true);
  assert.equal(cache.has("t2"), false);
  assert.equal(cache.has("t3"), true);
});

test("ThreadLruCache patchThread, setArtifacts, and invalidate update state cleanly", () => {
  const cache = new ThreadLruCache(4);
  cache.set("t1", { thread: makeThread({ id: "t1", title: "Old" }), artifacts: [], compact: true, includeThoughts: false, fetchedAt: 1 });
  cache.patchThread("t1", (t) => ({ ...t, title: "New" }));
  cache.setArtifacts("t1", [{ name: "report.md", kind: "markdown", current_version: 1, size: 12, versions: [], created_at: "", updated_at: "1" }]);

  const hit = cache.get("t1");
  assert.equal(hit?.thread.title, "New");
  assert.equal(hit?.artifacts.length, 1);

  cache.invalidate("t1");
  assert.equal(cache.has("t1"), false);
});

test("threadRenderSignature stays identical for equivalent snapshots and changes on meaningful updates", () => {
  const a = makeThread();
  const b = makeThread();
  const arts = [{ name: "report.md", kind: "markdown", current_version: 1, size: 12, versions: [], created_at: "", updated_at: "1" }];

  assert.equal(threadRenderSignature(a, arts), threadRenderSignature(b, arts));
  assert.notEqual(
    threadRenderSignature(a, arts),
    threadRenderSignature(makeThread({ status: "running" }), arts),
  );
  assert.notEqual(
    threadRenderSignature(a, arts),
    threadRenderSignature(makeThread({ running_client: "cli" }), arts),
  );
  assert.notEqual(
    threadRenderSignature(a, arts),
    threadRenderSignature(makeThread({ history_compact: true }), arts),
  );
  assert.notEqual(
    threadRenderSignature(a, arts),
    threadRenderSignature(a, [{ ...arts[0], current_version: 2 }]),
  );
});

test("applyLoadedSkills toggles loaded flags without cloning unchanged skill items", () => {
  const s1 = { name: "a", description: "", path: "/a", source: "project", loaded: false };
  const s2 = { name: "b", description: "", path: "/b", source: "project", loaded: true };
  const res = applyLoadedSkills([s1, s2], ["b"]);
  assert.equal(res[0], s1);
  assert.equal(res[1], s2);

  const res2 = applyLoadedSkills([s1, s2], ["a"]);
  assert.equal(res2[0].loaded, true);
  assert.equal(res2[1].loaded, false);
});
