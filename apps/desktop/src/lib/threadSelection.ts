import type { Thread } from "./types";

export interface ThreadSelectionState {
  selectedIds: string[];
  anchorId: string | null;
  focusId: string | null;
}

export interface ThreadSelectionModifiers {
  shiftKey: boolean;
  /** Command on macOS, Control on Windows/Linux. */
  toggleKey: boolean;
}

export interface ThreadClickResult {
  nextState: ThreadSelectionState;
  /** True for plain clicks that should open the thread in the center pane. */
  openThread: boolean;
}

export interface ThreadArrowResult {
  nextState: ThreadSelectionState;
  focusId: string | null;
}

export interface BulkThreadSummary {
  count: number;
  allIds: string[];
  activeIds: string[];
  archivedIds: string[];
  canPin: boolean;
  nextPinnedState: boolean;
  canArchive: boolean;
  canRestore: boolean;
  runningCount: number;
}

export const EMPTY_THREAD_SELECTION: ThreadSelectionState = {
  selectedIds: [],
  anchorId: null,
  focusId: null,
};

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const platform = (navigator.platform || navigator.userAgent || "").toLowerCase();
  return platform.includes("mac");
}

export function isToggleModifier(e: { metaKey: boolean; ctrlKey: boolean }, isMac = isMacPlatform()): boolean {
  return isMac ? e.metaKey : e.ctrlKey;
}

/** Returns the inclusive slice of visibleIds between anchorId and targetId in visual order. */
export function selectRange(visibleIds: string[], anchorId: string | null, targetId: string): string[] {
  const targetIdx = visibleIds.indexOf(targetId);
  if (targetIdx === -1) return [];
  const anchorIdx = anchorId ? visibleIds.indexOf(anchorId) : -1;
  if (anchorIdx === -1) return [targetId];
  const start = Math.min(anchorIdx, targetIdx);
  const end = Math.max(anchorIdx, targetIdx);
  return visibleIds.slice(start, end + 1);
}

/**
 * Standard desktop list selection semantics:
 * - Plain click: clears multi-selection, opens clicked thread, sets anchor & focus.
 * - Shift-click: selects inclusive range from anchor (falling back to activeThreadId) to clicked thread; keeps anchor fixed.
 * - Cmd/Ctrl+Shift-click: unions the range from anchor to clicked thread into existing selection.
 * - Cmd/Ctrl-click: toggles individual thread in selection (seeding with activeThreadId when starting multi-select).
 */
export function applyThreadClick(
  state: ThreadSelectionState,
  clickedId: string,
  visibleIds: string[],
  activeThreadId: string | null,
  mods: ThreadSelectionModifiers,
): ThreadClickResult {
  const visibleSet = new Set(visibleIds);

  if (!mods.shiftKey && !mods.toggleKey) {
    return {
      nextState: {
        selectedIds: [],
        anchorId: clickedId,
        focusId: clickedId,
      },
      openThread: true,
    };
  }

  if (mods.shiftKey) {
    const effectiveAnchor =
      state.anchorId && visibleSet.has(state.anchorId)
        ? state.anchorId
        : activeThreadId && visibleSet.has(activeThreadId)
          ? activeThreadId
          : clickedId;
    const range = selectRange(visibleIds, effectiveAnchor, clickedId);
    let nextSelected: string[];
    if (mods.toggleKey && state.selectedIds.length > 0) {
      const merged = new Set([...state.selectedIds, ...range]);
      nextSelected = visibleIds.filter((id) => merged.has(id));
    } else {
      nextSelected = range;
    }
    return {
      nextState: {
        selectedIds: nextSelected,
        anchorId: effectiveAnchor,
        focusId: clickedId,
      },
      openThread: false,
    };
  }

  // Toggle modifier (Cmd-click on macOS, Ctrl-click elsewhere)
  const base = new Set<string>(state.selectedIds.filter((id) => visibleSet.has(id)));
  if (base.size === 0 && activeThreadId && visibleSet.has(activeThreadId) && activeThreadId !== clickedId) {
    base.add(activeThreadId);
  }
  if (base.has(clickedId)) {
    base.delete(clickedId);
  } else if (visibleSet.has(clickedId)) {
    base.add(clickedId);
  }
  const nextSelected = visibleIds.filter((id) => base.has(id));
  return {
    nextState: {
      selectedIds: nextSelected,
      anchorId: clickedId,
      focusId: clickedId,
    },
    openThread: false,
  };
}

/**
 * Keyboard Up/Down navigation in the visible thread list.
 * - With Shift: extends/shrinks the range selection from anchorId to the next row.
 * - Without Shift: moves focus and resets anchor to the next row, clearing multi-selection.
 */
export function applyThreadArrowKey(
  state: ThreadSelectionState,
  direction: -1 | 1,
  shiftKey: boolean,
  visibleIds: string[],
  activeThreadId: string | null,
): ThreadArrowResult {
  if (visibleIds.length === 0) {
    return { nextState: state, focusId: null };
  }

  const visibleSet = new Set(visibleIds);
  const currentId =
    (state.focusId && visibleSet.has(state.focusId) ? state.focusId : null) ??
    (activeThreadId && visibleSet.has(activeThreadId) ? activeThreadId : null) ??
    (state.anchorId && visibleSet.has(state.anchorId) ? state.anchorId : null);

  let nextIdx: number;
  if (currentId === null) {
    nextIdx = direction > 0 ? 0 : visibleIds.length - 1;
  } else {
    const curIdx = visibleIds.indexOf(currentId);
    nextIdx = Math.max(0, Math.min(visibleIds.length - 1, curIdx + direction));
  }
  const nextId = visibleIds[nextIdx];

  if (shiftKey) {
    const effectiveAnchor =
      (state.anchorId && visibleSet.has(state.anchorId) ? state.anchorId : null) ??
      currentId ??
      nextId;
    const range = selectRange(visibleIds, effectiveAnchor, nextId);
    return {
      nextState: {
        selectedIds: range,
        anchorId: effectiveAnchor,
        focusId: nextId,
      },
      focusId: nextId,
    };
  }

  return {
    nextState: {
      selectedIds: [],
      anchorId: nextId,
      focusId: nextId,
    },
    focusId: nextId,
  };
}

export function selectAllVisibleThreads(
  visibleIds: string[],
  activeThreadId: string | null,
): ThreadSelectionState {
  if (visibleIds.length === 0) return EMPTY_THREAD_SELECTION;
  const anchorId =
    activeThreadId && visibleIds.includes(activeThreadId) ? activeThreadId : visibleIds[0];
  return {
    selectedIds: [...visibleIds],
    anchorId,
    focusId: visibleIds[visibleIds.length - 1],
  };
}

/**
 * Drops any selected/anchor/focus IDs that are no longer visible (e.g., deleted, filtered out,
 * or collapsed). Returns the exact same object when unchanged to avoid redundant renders.
 */
export function pruneThreadSelection(
  state: ThreadSelectionState,
  visibleIds: string[],
): ThreadSelectionState {
  const visibleSet = new Set(visibleIds);
  const selectedSet = new Set(state.selectedIds);
  const nextSelected = visibleIds.filter((id) => selectedSet.has(id));
  const nextAnchor = state.anchorId && visibleSet.has(state.anchorId) ? state.anchorId : null;
  const nextFocus = state.focusId && visibleSet.has(state.focusId) ? state.focusId : null;

  const sameSelected =
    nextSelected.length === state.selectedIds.length &&
    nextSelected.every((id, i) => id === state.selectedIds[i]);

  if (sameSelected && nextAnchor === state.anchorId && nextFocus === state.focusId) {
    return state;
  }

  return {
    selectedIds: nextSelected,
    anchorId: nextAnchor,
    focusId: nextFocus,
  };
}

export function summarizeSelectedThreads(
  selectedIds: string[],
  threads: Pick<Thread, "id" | "archived" | "pinned" | "status">[],
): BulkThreadSummary {
  const byId = new Map(threads.map((t) => [t.id, t]));
  const allIds: string[] = [];
  const activeIds: string[] = [];
  const archivedIds: string[] = [];
  let allActivePinned = true;
  let runningCount = 0;

  for (const id of selectedIds) {
    const thr = byId.get(id);
    if (!thr) continue;
    allIds.push(thr.id);
    if (thr.status === "running") runningCount += 1;
    if (thr.archived) {
      archivedIds.push(thr.id);
    } else {
      activeIds.push(thr.id);
      if (!thr.pinned) allActivePinned = false;
    }
  }

  return {
    count: allIds.length,
    allIds,
    activeIds,
    archivedIds,
    canPin: activeIds.length > 0,
    nextPinnedState: activeIds.length > 0 ? !allActivePinned : true,
    canArchive: activeIds.length > 0,
    canRestore: archivedIds.length > 0,
    runningCount,
  };
}
