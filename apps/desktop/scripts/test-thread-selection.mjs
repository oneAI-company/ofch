import test from "node:test";
import assert from "node:assert/strict";
import {
  EMPTY_THREAD_SELECTION,
  applyThreadArrowKey,
  applyThreadClick,
  pruneThreadSelection,
  selectAllVisibleThreads,
  selectRange,
  summarizeSelectedThreads,
} from "../src/lib/threadSelection.ts";

const VISIBLE = ["t1", "t2", "t3", "t4", "t5"];

test("Shift-click selects inclusive range using activeThreadId as initial anchor", () => {
  const res = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t4",
    VISIBLE,
    "t2",
    { shiftKey: true, toggleKey: false },
  );
  assert.equal(res.openThread, false);
  assert.deepEqual(res.nextState.selectedIds, ["t2", "t3", "t4"]);
  assert.equal(res.nextState.anchorId, "t2");
  assert.equal(res.nextState.focusId, "t4");
});

test("Shift-click backwards and crossing over the anchor keeps the original anchor", () => {
  // Start from active t3, Shift-click t5 => [t3, t4, t5]
  const first = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t5",
    VISIBLE,
    "t3",
    { shiftKey: true, toggleKey: false },
  );
  assert.deepEqual(first.nextState.selectedIds, ["t3", "t4", "t5"]);
  assert.equal(first.nextState.anchorId, "t3");

  // Now Shift-click t1 => crosses over anchor t3 => [t1, t2, t3]
  const second = applyThreadClick(
    first.nextState,
    "t1",
    VISIBLE,
    "t3",
    { shiftKey: true, toggleKey: false },
  );
  assert.deepEqual(second.nextState.selectedIds, ["t1", "t2", "t3"]);
  assert.equal(second.nextState.anchorId, "t3");
  assert.equal(second.nextState.focusId, "t1");
});

test("Shift-click when no active thread exists selects just the clicked thread as anchor", () => {
  const res = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t3",
    VISIBLE,
    null,
    { shiftKey: true, toggleKey: false },
  );
  assert.deepEqual(res.nextState.selectedIds, ["t3"]);
  assert.equal(res.nextState.anchorId, "t3");
});

test("Cmd/Ctrl-click seeds selection with active thread and toggles individual threads", () => {
  // Active is t2; Cmd-click t4 => selects [t2, t4]
  const step1 = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t4",
    VISIBLE,
    "t2",
    { shiftKey: false, toggleKey: true },
  );
  assert.equal(step1.openThread, false);
  assert.deepEqual(step1.nextState.selectedIds, ["t2", "t4"]);
  assert.equal(step1.nextState.anchorId, "t4");

  // Cmd-click t1 => adds t1 in visual order [t1, t2, t4]
  const step2 = applyThreadClick(
    step1.nextState,
    "t1",
    VISIBLE,
    "t2",
    { shiftKey: false, toggleKey: true },
  );
  assert.deepEqual(step2.nextState.selectedIds, ["t1", "t2", "t4"]);

  // Cmd-click t2 => removes t2, leaving [t1, t4]
  const step3 = applyThreadClick(
    step2.nextState,
    "t2",
    VISIBLE,
    "t2",
    { shiftKey: false, toggleKey: true },
  );
  assert.deepEqual(step3.nextState.selectedIds, ["t1", "t4"]);

  // Cmd-click t1 and t4 => exits multi-select cleanly
  const step4 = applyThreadClick(
    step3.nextState,
    "t1",
    VISIBLE,
    "t2",
    { shiftKey: false, toggleKey: true },
  );
  const step5 = applyThreadClick(
    step4.nextState,
    "t4",
    VISIBLE,
    "t2",
    { shiftKey: false, toggleKey: true },
  );
  assert.deepEqual(step5.nextState.selectedIds, []);
});

test("Cmd+Shift-click adds a new range without clearing prior disjoint selection", () => {
  const s1 = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t1",
    VISIBLE,
    "t1",
    { shiftKey: false, toggleKey: true },
  );
  // Cmd-click t4 => [t1, t4], anchor=t4
  const s2 = applyThreadClick(
    s1.nextState,
    "t4",
    VISIBLE,
    "t1",
    { shiftKey: false, toggleKey: true },
  );
  assert.deepEqual(s2.nextState.selectedIds, ["t1", "t4"]);

  // Cmd+Shift-click t5 => keeps t1 and adds [t4, t5] => [t1, t4, t5]
  const s3 = applyThreadClick(
    s2.nextState,
    "t5",
    VISIBLE,
    "t1",
    { shiftKey: true, toggleKey: true },
  );
  assert.deepEqual(s3.nextState.selectedIds, ["t1", "t4", "t5"]);
});

test("Plain click clears multi-selection, opens thread, and updates anchor", () => {
  const seeded = applyThreadClick(
    EMPTY_THREAD_SELECTION,
    "t4",
    VISIBLE,
    "t1",
    { shiftKey: true, toggleKey: false },
  ).nextState;

  const plain = applyThreadClick(
    seeded,
    "t3",
    VISIBLE,
    "t1",
    { shiftKey: false, toggleKey: false },
  );
  assert.equal(plain.openThread, true);
  assert.deepEqual(plain.nextState.selectedIds, []);
  assert.equal(plain.nextState.anchorId, "t3");
  assert.equal(plain.nextState.focusId, "t3");
});

test("Shift+ArrowDown and Shift+ArrowUp extend and shrink range selection", () => {
  const down1 = applyThreadArrowKey(EMPTY_THREAD_SELECTION, 1, true, VISIBLE, "t2");
  assert.equal(down1.focusId, "t3");
  assert.deepEqual(down1.nextState.selectedIds, ["t2", "t3"]);
  assert.equal(down1.nextState.anchorId, "t2");

  const down2 = applyThreadArrowKey(down1.nextState, 1, true, VISIBLE, "t2");
  assert.equal(down2.focusId, "t4");
  assert.deepEqual(down2.nextState.selectedIds, ["t2", "t3", "t4"]);

  // Shrink back toward anchor
  const up1 = applyThreadArrowKey(down2.nextState, -1, true, VISIBLE, "t2");
  assert.equal(up1.focusId, "t3");
  assert.deepEqual(up1.nextState.selectedIds, ["t2", "t3"]);

  // Plain arrow clears selection and moves focus
  const plainUp = applyThreadArrowKey(up1.nextState, -1, false, VISIBLE, "t2");
  assert.equal(plainUp.focusId, "t2");
  assert.deepEqual(plainUp.nextState.selectedIds, []);
  assert.equal(plainUp.nextState.anchorId, "t2");
});

test("selectAllVisibleThreads and pruneThreadSelection keep state clean", () => {
  const all = selectAllVisibleThreads(VISIBLE, "t2");
  assert.deepEqual(all.selectedIds, VISIBLE);
  assert.equal(all.anchorId, "t2");

  // Unchanged visible list preserves referential identity
  assert.equal(pruneThreadSelection(all, VISIBLE), all);

  // Removing t2 and t5 prunes selection and anchor/focus cleanly
  const pruned = pruneThreadSelection(all, ["t1", "t3", "t4"]);
  assert.deepEqual(pruned.selectedIds, ["t1", "t3", "t4"]);
  assert.equal(pruned.anchorId, null);
  assert.equal(pruned.focusId, null);
});

test("selectRange handles missing target or anchor safely", () => {
  assert.deepEqual(selectRange(VISIBLE, "t2", "missing"), []);
  assert.deepEqual(selectRange(VISIBLE, "missing", "t3"), ["t3"]);
});

test("summarizeSelectedThreads handles active, pinned, archived, and mixed sets", () => {
  const threads = [
    { id: "t1", archived: false, pinned: true, status: "idle" },
    { id: "t2", archived: false, pinned: true, status: "running" },
    { id: "t3", archived: false, pinned: false, status: "idle" },
    { id: "t4", archived: true, pinned: false, status: "idle" },
  ];

  // All pinned active => nextPinnedState should be false (Unpin)
  const pinnedOnly = summarizeSelectedThreads(["t1", "t2"], threads);
  assert.equal(pinnedOnly.count, 2);
  assert.equal(pinnedOnly.canPin, true);
  assert.equal(pinnedOnly.nextPinnedState, false);
  assert.equal(pinnedOnly.canArchive, true);
  assert.equal(pinnedOnly.canRestore, false);
  assert.equal(pinnedOnly.runningCount, 1);

  // Mixed pinned + unpinned => nextPinnedState should be true (Pin to top)
  const mixedPin = summarizeSelectedThreads(["t1", "t3"], threads);
  assert.equal(mixedPin.nextPinnedState, true);

  // Archived only => cannot pin, cannot archive, can restore
  const archivedOnly = summarizeSelectedThreads(["t4"], threads);
  assert.equal(archivedOnly.canPin, false);
  assert.equal(archivedOnly.canArchive, false);
  assert.equal(archivedOnly.canRestore, true);

  // Mixed active + archived => both archive and restore available
  const mixedArch = summarizeSelectedThreads(["t3", "t4"], threads);
  assert.equal(mixedArch.canArchive, true);
  assert.equal(mixedArch.canRestore, true);
  assert.deepEqual(mixedArch.activeIds, ["t3"]);
  assert.deepEqual(mixedArch.archivedIds, ["t4"]);
});
