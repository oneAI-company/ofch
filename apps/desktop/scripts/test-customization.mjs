import test from "node:test";
import assert from "node:assert/strict";
import {
  buildEffectiveKeybindings,
  evaluateWhenClause,
  normalizeStoredCombo,
} from "../src/lib/keybindings.ts";
import {
  DEFAULT_SIDEBAR_ROW_LAYOUT,
  addSpacerToLine,
  moveSidebarItem,
  normalizeSidebarRowLayout,
  reorderSidebarItem,
  toggleSidebarItemForm,
} from "../src/lib/sidebarRowLayout.ts";
import { tokenizeCode } from "../src/lib/syntaxHighlight.ts";
import {
  filterDiffFilesByQuery,
  filterUnifiedDiffLines,
  isWhitespaceOnlyChange,
  pairSplitDiffLines,
} from "../src/lib/diffView.ts";

test("evaluateWhenClause handles &&, ||, !, and parentheses", () => {
  const ctx = {
    composerFocus: true,
    composerEmpty: true,
    editableFocus: true,
    terminalOpen: false,
    inspectorOpen: true,
    sidebarOpen: true,
    turnRunning: true,
    modalOpen: false,
    isMac: true,
  };
  assert.equal(evaluateWhenClause("turnRunning && !modalOpen && (!editableFocus || composerEmpty)", ctx), true);
  assert.equal(evaluateWhenClause("turnRunning && !modalOpen && (!editableFocus || composerEmpty)", { ...ctx, composerEmpty: false }), false);
  assert.equal(evaluateWhenClause("terminalOpen || inspectorOpen", ctx), true);
  assert.equal(evaluateWhenClause("terminalOpen && inspectorOpen", ctx), false);
});

test("buildEffectiveKeybindings merges custom overrides, unassigns, and script rules", () => {
  const eff = buildEffectiveKeybindings([
    { command: "toggle_terminal", key: "mod+g" },
    { command: "toggle_voice", key: "", disabled: true },
    { command: "script.test.run", key: "mod+shift+t", when: "!modalOpen" },
  ]);
  const term = eff.find((b) => b.command === "toggle_terminal");
  assert.equal(term?.key, "mod+g");
  assert.equal(term?.isCustom, true);

  const voice = eff.find((b) => b.command === "toggle_voice");
  assert.equal(voice?.disabled, true);
  assert.equal(voice?.key, "");

  const scriptRule = eff.find((b) => b.command === "script.test.run");
  assert.equal(scriptRule?.key, "mod+shift+t");
  assert.equal(scriptRule?.when, "!modalOpen");

  assert.equal(normalizeStoredCombo("Shift+Option+Cmd+A"), "mod+alt+shift+a");
});

test("sidebar row layout preserves title visibility, toggles forms, and caps spacers", () => {
  const base = normalizeSidebarRowLayout(DEFAULT_SIDEBAR_ROW_LAYOUT);
  // Cannot hide title
  const titleIdx = base.top.findIndex((x) => x.startsWith("title"));
  const triedHide = moveSidebarItem(base, "top", titleIdx, "hidden");
  assert.equal(triedHide.top.some((x) => x.startsWith("title")), true);

  // Toggle title truncate -> wrap
  const wrapped = toggleSidebarItemForm(base, "top", titleIdx);
  assert.equal(wrapped.top[titleIdx], "title:wrap");

  // Reorder inside top
  const moved = reorderSidebarItem(wrapped, "top", titleIdx, -1);
  assert.equal(moved.top[0], "title:wrap");

  // Cap spacers at 6
  let spaced = moved;
  for (let i = 0; i < 10; i++) spaced = addSpacerToLine(spaced, "middle");
  assert.equal(spaced.middle.filter((x) => x === "spacer").length, 6);
});

test("tokenizeCode highlights Rust, JSON, and Diff blocks accurately", () => {
  const rs = tokenizeCode('pub fn add(a: i32) -> i32 { // hi\n  return a + 1;\n}', "rust");
  assert.ok(rs.some((t) => t.kind === "keyword" && t.text === "fn"));
  assert.ok(rs.some((t) => t.kind === "function" && t.text === "add"));
  assert.ok(rs.some((t) => t.kind === "comment" && t.text.includes("// hi")));
  assert.ok(rs.some((t) => t.kind === "number" && t.text === "1"));

  const js = tokenizeCode('{"theme": "dracula", "size": 14}', "json");
  assert.ok(js.some((t) => t.kind === "property" && t.text === '"theme"'));
  assert.ok(js.some((t) => t.kind === "string" && t.text === '"dracula"'));
  assert.ok(js.some((t) => t.kind === "number" && t.text === "14"));

  const diff = tokenizeCode("@@ -1,2 +1,2 @@\n-old\n+new", "diff");
  assert.ok(diff.some((t) => t.kind === "heading"));
  assert.ok(diff.some((t) => t.kind === "deleted"));
  assert.ok(diff.some((t) => t.kind === "inserted"));
});

test("diffView pairs split rows, ignores whitespace-only edits, and searches across files", () => {
  assert.equal(isWhitespaceOnlyChange("  const x = 1;", "const   x = 1;"), true);
  assert.equal(isWhitespaceOnlyChange("const x = 1;", "const x = 2;"), false);

  const lines = [
    { t: "hunk", n: "", s: "@@", text: "@@ -1,3 +1,3 @@" },
    { t: "del", n: 1, s: "-", text: "  const a = 1;" },
    { t: "del", n: 2, s: "-", text: "return oldVal;" },
    { t: "add", n: 1, s: "+", text: "const a = 1;" },
    { t: "add", n: 2, s: "+", text: "return newVal;" },
    { t: "ctx", n: 3, s: " ", text: "}" },
  ];

  const unifiedWs = filterUnifiedDiffLines(lines, true);
  assert.equal(unifiedWs.hiddenCount, 1);
  assert.equal(unifiedWs.lines.filter((l) => l.t === "del").length, 1);

  const splitRaw = pairSplitDiffLines(lines, false);
  assert.equal(splitRaw.rows[0].kind, "hunk");
  assert.equal(splitRaw.rows[1].left?.t, "del");
  assert.equal(splitRaw.rows[1].right?.t, "add");

  const splitWs = pairSplitDiffLines(lines, true);
  assert.equal(splitWs.hiddenCount, 1);
  assert.equal(splitWs.rows[1].left?.t, "ctx");
  assert.equal(splitWs.rows[1].right?.t, "ctx");
  assert.equal(splitWs.rows[2].left?.t, "del");
  assert.equal(splitWs.rows[2].right?.t, "add");

  const files = [
    { path: "src/app.ts", status: "M", add: 2, del: 2, lines },
    { path: "README.md", status: "M", add: 1, del: 0, lines: [{ t: "add", n: 1, s: "+", text: "docs" }] },
  ];
  const hits = filterDiffFilesByQuery(files, "newVal");
  assert.equal(hits.length, 1);
  assert.equal(hits[0].file.path, "src/app.ts");
  assert.equal(hits[0].matchingLines, 1);
});
