import { memo, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent } from "react";
import { Archive, ArchiveRestore, Check, ChevronDown, ChevronRight, Cloud, Copy, ExternalLink, FolderPlus, FolderSymlink, Lock, Pencil, Pin, PinOff, Plus, Search, Trash2, X } from "lucide-react";
import { api, openExternalUrl } from "../lib/api";
import { computeSavings, fmtUsdShort, formatSavingsTooltip, type SavingsConfig } from "../lib/savings";
import { normalizeSidebarRowLayout, parseSidebarItem } from "../lib/sidebarRowLayout";
import {
  applyThreadArrowKey,
  applyThreadClick,
  isMacPlatform,
  isToggleModifier,
  pruneThreadSelection,
  selectAllVisibleThreads,
  summarizeSelectedThreads,
  type ThreadSelectionState,
} from "../lib/threadSelection";
import type { AutopilotAgent, CloudStatus, Project, SiblingSuggestion, SidebarRowLayout, Thread } from "../lib/types";

function fmtRelativeShort(iso?: string): string {
  if (!iso) return "";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 60) return "now";
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)}h`;
  return `${Math.floor(diffSec / 86400)}d`;
}

function shortModelName(model?: string): string {
  const m = (model || "").trim();
  if (!m) return "";
  return m
    .replace(/^anthropic\./, "")
    .replace(/^claude-/, "")
    .replace(/^gemini-/, "gem-")
    .replace(/^gpt-/, "gpt")
    .slice(0, 14);
}

interface SidebarProps {
  projects: Project[];
  threads: Thread[];
  loading?: boolean;
  activeThreadId: string | null;
  cloudStatus: CloudStatus | null;
  cloudAgents: AutopilotAgent[];
  activeAgentSlug: string | null;
  search: string;
  todaySpend: number;
  dailyCap: number;
  savingsConfig: SavingsConfig;
  rowLayout?: SidebarRowLayout;
  onSearchChange: (v: string) => void;
  onAddProject: () => void;
  onDeleteProject: (project: Project, threadCount: number) => void;
  onAddReadonlyFolder: (projectId: string, path?: string) => Promise<void>;
  onRemoveReadonlyFolder: (projectId: string, path: string) => Promise<void>;
  onNewThread: (projectId: string) => void;
  onSelectThread: (threadId: string) => void;
  onHoverThread?: (threadId: string) => void;
  onRenameThread: (threadId: string, title: string) => Promise<void>;
  onTogglePinThread: (threadId: string, pinned: boolean) => Promise<void>;
  onToggleArchiveThread: (threadId: string, archived: boolean) => Promise<void>;
  onDeleteThread: (threadId: string) => void;
  onBulkPinThreads: (threadIds: string[], pinned: boolean) => Promise<void>;
  onBulkArchiveThreads: (threadIds: string[], archived: boolean) => Promise<void>;
  onBulkDeleteThreads: (threads: Thread[]) => void;
  onCopyText: (text: string, label: string) => void;
  onOpenCloudLogin: () => void;
  onPromoteProject: (project: Project | null) => void;
  onSelectCloudAgent: (slug: string) => void;
}

type ContextMenuState =
  | {
      kind: "single";
      thread: Thread;
      x: number;
      y: number;
    }
  | {
      kind: "multi";
      x: number;
      y: number;
    };

interface ProjectMenuState {
  project: Project;
  threadCount: number;
  x: number;
  y: number;
}

const DEFAULT_VISIBLE_THREADS = 3;

export const Sidebar = memo(function Sidebar({
  projects,
  threads,
  loading = false,
  activeThreadId,
  cloudStatus,
  cloudAgents,
  activeAgentSlug,
  search,
  todaySpend,
  dailyCap,
  savingsConfig,
  rowLayout,
  onSearchChange,
  onAddProject,
  onDeleteProject,
  onAddReadonlyFolder,
  onRemoveReadonlyFolder,
  onNewThread,
  onSelectThread,
  onHoverThread,
  onRenameThread,
  onTogglePinThread,
  onToggleArchiveThread,
  onDeleteThread,
  onBulkPinThreads,
  onBulkArchiveThreads,
  onBulkDeleteThreads,
  onCopyText,
  onOpenCloudLogin,
  onPromoteProject: _onPromoteProject,
  onSelectCloudAgent,
}: SidebarProps) {
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [projMenu, setProjMenu] = useState<ProjectMenuState | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draftTitle, setDraftTitle] = useState("");
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [expandedProjects, setExpandedProjects] = useState<Record<string, boolean>>({});
  const [roPanelProjId, setRoPanelProjId] = useState<string | null>(null);
  const [roSuggestions, setRoSuggestions] = useState<Record<string, SiblingSuggestion[]>>({});
  const [archivedOpen, setArchivedOpen] = useState(false);
  const [filterOpen, setFilterOpen] = useState(false);
  const [selection, setSelection] = useState<ThreadSelectionState>(() => ({
    selectedIds: [],
    anchorId: activeThreadId,
    focusId: activeThreadId,
  }));
  const [bulkBusy, setBulkBusy] = useState(false);
  const isMac = useMemo(() => isMacPlatform(), []);
  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const prevActiveThreadIdRef = useRef(activeThreadId);
  const hoverTimerRef = useRef<number | null>(null);
  const mouseDownOpenedRef = useRef<{ id: string; at: number } | null>(null);
  const effLayout = useMemo(() => normalizeSidebarRowLayout(rowLayout), [rowLayout]);

  const cancelHoverPrefetch = useCallback(() => {
    if (hoverTimerRef.current !== null) {
      window.clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = null;
    }
  }, []);

  const scheduleHoverPrefetch = useCallback(
    (threadId: string) => {
      cancelHoverPrefetch();
      if (!onHoverThread || threadId === activeThreadId) return;
      hoverTimerRef.current = window.setTimeout(() => {
        hoverTimerRef.current = null;
        onHoverThread(threadId);
      }, 55);
    },
    [activeThreadId, cancelHoverPrefetch, onHoverThread],
  );

  useEffect(() => cancelHoverPrefetch, [cancelHoverPrefetch]);

  async function toggleRoPanel(projId: string) {
    if (roPanelProjId === projId) {
      setRoPanelProjId(null);
      return;
    }
    setRoPanelProjId(projId);
    try {
      const res = await api.getSiblingSuggestions(projId);
      setRoSuggestions((prev) => ({ ...prev, [projId]: res.suggestions || [] }));
    } catch {
      setRoSuggestions((prev) => ({ ...prev, [projId]: [] }));
    }
  }

  async function attachRoFolder(projId: string, path?: string) {
    await onAddReadonlyFolder(projId, path);
    try {
      const res = await api.getSiblingSuggestions(projId);
      setRoSuggestions((prev) => ({ ...prev, [projId]: res.suggestions || [] }));
    } catch {
      /* ignore */
    }
  }

  async function detachRoFolder(projId: string, path: string) {
    await onRemoveReadonlyFolder(projId, path);
    try {
      const res = await api.getSiblingSuggestions(projId);
      setRoSuggestions((prev) => ({ ...prev, [projId]: res.suggestions || [] }));
    } catch {
      /* ignore */
    }
  }
  const menuRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!menu && !projMenu) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenu(null);
        setProjMenu(null);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMenu(null);
        setProjMenu(null);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menu, projMenu]);

  useEffect(() => {
    if (filterOpen) {
      requestAnimationFrame(() => searchInputRef.current?.focus());
    }
  }, [filterOpen]);

  function startRename(t: Thread) {
    setMenu(null);
    setSelection({ selectedIds: [], anchorId: t.id, focusId: t.id });
    setEditingId(t.id);
    setDraftTitle(t.title);
  }

  async function commitRename(threadId: string) {
    const clean = draftTitle.trim();
    setEditingId(null);
    if (!clean) return;
    await onRenameThread(threadId, clean);
  }

  const clearSelection = useCallback(() => {
    setSelection((prev) =>
      prev.selectedIds.length === 0
        ? prev
        : { selectedIds: [], anchorId: activeThreadId, focusId: activeThreadId },
    );
  }, [activeThreadId]);

  const q = search.trim().toLowerCase();
  const isFilterVisible = filterOpen || q.length > 0;

  const { projectGroups, archivedThreads, showArchivedList, visibleThreadIds } = useMemo(() => {
    const groups = projects.map((proj) => {
      const projThreads = threads
        .filter((t) => {
          if (t.project_id !== proj.id || t.archived) return false;
          if (!q) return true;
          return (
            t.title.toLowerCase().includes(q) ||
            (t.branch || "").toLowerCase().includes(q) ||
            proj.name.toLowerCase().includes(q)
          );
        })
        .sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)));

      const isCollapsed = !q && !!collapsedProjects[proj.id];
      const pinnedCount = projThreads.filter((t) => t.pinned).length;
      const defaultCap = Math.max(DEFAULT_VISIBLE_THREADS, pinnedCount);
      const activeIdx = projThreads.findIndex((t) => t.id === activeThreadId);
      const showAll = !!q || !!expandedProjects[proj.id] || activeIdx >= defaultCap;
      const visibleThreads = isCollapsed ? [] : showAll ? projThreads : projThreads.slice(0, defaultCap);
      const hiddenCount = isCollapsed ? 0 : projThreads.length - visibleThreads.length;

      return {
        proj,
        projThreads,
        isCollapsed,
        defaultCap,
        visibleThreads,
        hiddenCount,
      };
    });

    const archived = threads.filter((t) => {
      if (!t.archived) return false;
      if (!q) return true;
      return (
        t.title.toLowerCase().includes(q) ||
        (t.branch || "").toLowerCase().includes(q) ||
        (t.project_name || "").toLowerCase().includes(q)
      );
    });

    const activeArchivedSelected = archived.some((t) => t.id === activeThreadId);
    const showArchived = archivedOpen || (!!q && archived.length > 0) || activeArchivedSelected;

    const ids: string[] = [];
    for (const g of groups) {
      for (const t of g.visibleThreads) ids.push(t.id);
    }
    if (showArchived) {
      for (const t of archived) ids.push(t.id);
    }

    return {
      projectGroups: groups,
      archivedThreads: archived,
      showArchivedList: showArchived,
      visibleThreadIds: ids,
    };
  }, [projects, threads, q, collapsedProjects, expandedProjects, activeThreadId, archivedOpen]);

  const selectedIdSet = useMemo(() => new Set(selection.selectedIds), [selection.selectedIds]);
  const bulkSummary = useMemo(
    () => summarizeSelectedThreads(selection.selectedIds, threads),
    [selection.selectedIds, threads],
  );
  const selectedThreads = useMemo(() => {
    const byId = new Map(threads.map((t) => [t.id, t]));
    return selection.selectedIds
      .map((id) => byId.get(id))
      .filter((t): t is Thread => Boolean(t));
  }, [selection.selectedIds, threads]);
  const isMultiSelect = bulkSummary.count > 0;

  useEffect(() => {
    if (prevActiveThreadIdRef.current !== activeThreadId) {
      prevActiveThreadIdRef.current = activeThreadId;
      setSelection({
        selectedIds: [],
        anchorId: activeThreadId,
        focusId: activeThreadId,
      });
    }
  }, [activeThreadId]);

  useEffect(() => {
    setSelection((prev) => pruneThreadSelection(prev, visibleThreadIds));
  }, [visibleThreadIds]);

  useEffect(() => {
    if (menu?.kind === "multi" && bulkSummary.count === 0) {
      setMenu(null);
    }
  }, [menu, bulkSummary.count]);

  useEffect(() => {
    if (!isMultiSelect) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (menu || projMenu || editingId) return;
      if (document.querySelector(".modal-backdrop")) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)
      ) {
        return;
      }
      clearSelection();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [isMultiSelect, menu, projMenu, editingId, clearSelection]);

  const setRowRef = useCallback((threadId: string) => {
    return (node: HTMLDivElement | null) => {
      if (node) {
        rowRefs.current.set(threadId, node);
      } else {
        rowRefs.current.delete(threadId);
      }
    };
  }, []);

  async function runBulkPin() {
    if (!bulkSummary.canPin || bulkBusy) return;
    const ids = [...bulkSummary.activeIds];
    const nextPinned = bulkSummary.nextPinnedState;
    setMenu(null);
    setBulkBusy(true);
    try {
      await onBulkPinThreads(ids, nextPinned);
      clearSelection();
    } finally {
      setBulkBusy(false);
    }
  }

  async function runBulkArchive(archived: boolean) {
    const ids = archived ? [...bulkSummary.activeIds] : [...bulkSummary.archivedIds];
    if (ids.length === 0 || bulkBusy) return;
    setMenu(null);
    setBulkBusy(true);
    try {
      await onBulkArchiveThreads(ids, archived);
      clearSelection();
    } finally {
      setBulkBusy(false);
    }
  }

  function requestBulkDelete() {
    if (selectedThreads.length === 0 || bulkBusy) return;
    setMenu(null);
    onBulkDeleteThreads(selectedThreads);
  }

  function handleThreadMouseDown(t: Thread, e: ReactMouseEvent<HTMLDivElement>, isEditing: boolean) {
    if (isEditing) return;
    if (e.shiftKey || e.metaKey || e.ctrlKey) {
      e.preventDefault();
      mouseDownOpenedRef.current = null;
      return;
    }
    // Select on pointerdown for plain primary single-click (~60-120ms faster than waiting for mouseup/click)
    if (e.button === 0 && e.detail === 1 && !e.altKey) {
      cancelHoverPrefetch();
      setMenu(null);
      setProjMenu(null);
      const { nextState, openThread } = applyThreadClick(
        selection,
        t.id,
        visibleThreadIds,
        activeThreadId,
        { shiftKey: false, toggleKey: false },
      );
      setSelection(nextState);
      if (openThread) {
        mouseDownOpenedRef.current = { id: t.id, at: performance.now() };
        onSelectThread(t.id);
      }
    }
  }

  function handleThreadClick(t: Thread, e: ReactMouseEvent<HTMLDivElement>, isEditing: boolean) {
    if (isEditing) return;
    const toggleKey = isToggleModifier(e, isMac);
    if (
      !e.shiftKey &&
      !toggleKey &&
      !e.altKey &&
      mouseDownOpenedRef.current &&
      mouseDownOpenedRef.current.id === t.id &&
      performance.now() - mouseDownOpenedRef.current.at < 800
    ) {
      mouseDownOpenedRef.current = null;
      return;
    }
    mouseDownOpenedRef.current = null;
    if (e.detail >= 2 && !e.shiftKey && !toggleKey && t.id === activeThreadId) {
      return;
    }
    setMenu(null);
    setProjMenu(null);
    const { nextState, openThread } = applyThreadClick(
      selection,
      t.id,
      visibleThreadIds,
      activeThreadId,
      { shiftKey: e.shiftKey, toggleKey },
    );
    setSelection(nextState);
    if (e.shiftKey || toggleKey) {
      e.currentTarget.dataset.pointerFocus = "true";
      e.currentTarget.focus({ preventScroll: true });
    }
    if (openThread) {
      onSelectThread(t.id);
    }
  }

  function handleThreadContextMenu(t: Thread, e: ReactMouseEvent<HTMLDivElement>) {
    e.preventDefault();
    e.stopPropagation();
    setProjMenu(null);
    if (selectedIdSet.has(t.id) && bulkSummary.count > 1) {
      setMenu({ kind: "multi", x: e.clientX, y: e.clientY });
      return;
    }
    if (isMultiSelect) {
      setSelection({ selectedIds: [], anchorId: t.id, focusId: t.id });
    }
    setMenu({ kind: "single", thread: t, x: e.clientX, y: e.clientY });
  }

  function handleThreadKeyDown(t: Thread, e: ReactKeyboardEvent<HTMLDivElement>, isEditing: boolean) {
    if (isEditing) return;
    delete e.currentTarget.dataset.pointerFocus;
    const toggleKey = isToggleModifier(e, isMac);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const baseState =
        selection.focusId === t.id
          ? selection
          : {
              ...selection,
              focusId: t.id,
              anchorId: selection.selectedIds.length > 0 ? selection.anchorId : t.id,
            };
      const { nextState, focusId } = applyThreadArrowKey(
        baseState,
        e.key === "ArrowDown" ? 1 : -1,
        e.shiftKey,
        visibleThreadIds,
        activeThreadId,
      );
      setSelection(nextState);
      if (focusId) {
        const el = rowRefs.current.get(focusId);
        el?.focus();
        el?.scrollIntoView({ block: "nearest" });
      }
      return;
    }
    if (toggleKey && e.key.toLowerCase() === "a") {
      e.preventDefault();
      setSelection(selectAllVisibleThreads(visibleThreadIds, activeThreadId));
      return;
    }
    if ((e.key === "Backspace" || e.key === "Delete") && isMultiSelect) {
      e.preventDefault();
      requestBulkDelete();
      return;
    }
    if (e.key === "Escape" && isMultiSelect) {
      e.preventDefault();
      clearSelection();
      return;
    }
    if (e.key === " " && (e.shiftKey || toggleKey)) {
      e.preventDefault();
      const { nextState } = applyThreadClick(
        selection,
        t.id,
        visibleThreadIds,
        activeThreadId,
        { shiftKey: e.shiftKey, toggleKey },
      );
      setSelection(nextState);
      return;
    }
    if (e.key === "Enter") {
      setSelection({ selectedIds: [], anchorId: t.id, focusId: t.id });
      onSelectThread(t.id);
    }
  }
  const activeDailySpend = cloudStatus?.signed_in
    ? Number(cloudStatus.org?.spend?.org_daily_usd ?? todaySpend)
    : todaySpend;
  const activeDailyCap = cloudStatus?.signed_in
    ? Number(cloudStatus.org?.budget?.max_daily_usd ?? dailyCap)
    : dailyCap;
  const spendPct = activeDailyCap > 0 ? Math.min(100, Math.round((activeDailySpend / activeDailyCap) * 100)) : 0;

  const compactSaved = (() => {
    if (!savingsConfig.enabled || activeDailySpend <= 0) return "";
    const sav = computeSavings(activeDailySpend, savingsConfig);
    const val =
      savingsConfig.baseline === "claude_code"
        ? sav.vsClaudeCode.savedUsd
        : sav.vsAntigravity.savedUsd;
    return val > 0 ? `−${fmtUsdShort(val)}` : "";
  })();

  return (
    <aside
      className={`sidebar ${isMultiSelect ? "is-multi-select" : ""}`}
      data-slot="sidebar"
      onContextMenu={(e) => {
        if ((e.target as HTMLElement).tagName !== "INPUT") e.preventDefault();
      }}
    >
      {/* Quiet 1-row top bar */}
      <div className="sidebar-top">
        <div className="sidebar-top-row">
          <button
            type="button"
            className="sb-new-btn"
            disabled={loading && projects.length === 0}
            onClick={() => (projects[0] ? onNewThread(projects[0].id) : onAddProject())}
            title={projects.length ? "New thread (⌘⇧O)" : loading ? "Loading workspaces…" : "Add project folder"}
          >
            <Plus size={15} />
            <span>{projects.length || loading ? "New thread" : "Add folder"}</span>
          </button>

          {projects.length > 0 && (
            <button
              type="button"
              className={`sb-filter-toggle ${isFilterVisible ? "is-open" : ""}`}
              onClick={() => {
                if (isFilterVisible) {
                  onSearchChange("");
                  setFilterOpen(false);
                } else {
                  setFilterOpen(true);
                }
              }}
              title={isFilterVisible ? "Close filter" : "Filter threads"}
            >
              {isFilterVisible ? <X size={13} /> : <Search size={13} />}
              <span>{isFilterVisible ? "Clear" : "Filter"}</span>
            </button>
          )}
        </div>

        {isFilterVisible && (
          <div className="search-box">
            <Search size={14} style={{ color: "var(--ink-soft)", flexShrink: 0 }} />
            <input
              ref={searchInputRef}
              type="text"
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  onSearchChange("");
                  setFilterOpen(false);
                }
              }}
              placeholder="Filter threads…"
            />
          </div>
        )}
      </div>

      {isMultiSelect && (
        <div className="sb-select-bar" role="toolbar" aria-label="Selected threads actions">
          <span className="sb-select-count">{bulkSummary.count} selected</span>
          <div className="sb-select-actions">
            {bulkSummary.canPin && (
              <button
                type="button"
                className="sb-select-btn"
                disabled={bulkBusy}
                onClick={() => void runBulkPin()}
                title={
                  bulkSummary.nextPinnedState
                    ? `Pin ${bulkSummary.activeIds.length} ${bulkSummary.activeIds.length === 1 ? "thread" : "threads"} to top`
                    : `Unpin ${bulkSummary.activeIds.length} ${bulkSummary.activeIds.length === 1 ? "thread" : "threads"}`
                }
                aria-label={bulkSummary.nextPinnedState ? "Pin selected threads" : "Unpin selected threads"}
              >
                {bulkSummary.nextPinnedState ? <Pin size={13} /> : <PinOff size={13} />}
              </button>
            )}
            {bulkSummary.canArchive && (
              <button
                type="button"
                className="sb-select-btn"
                disabled={bulkBusy}
                onClick={() => void runBulkArchive(true)}
                title={`Archive ${bulkSummary.activeIds.length} ${bulkSummary.activeIds.length === 1 ? "thread" : "threads"}`}
                aria-label="Archive selected threads"
              >
                <Archive size={13} />
              </button>
            )}
            {bulkSummary.canRestore && (
              <button
                type="button"
                className="sb-select-btn"
                disabled={bulkBusy}
                onClick={() => void runBulkArchive(false)}
                title={`Restore ${bulkSummary.archivedIds.length} ${bulkSummary.archivedIds.length === 1 ? "thread" : "threads"} from archive`}
                aria-label="Restore selected threads from archive"
              >
                <ArchiveRestore size={13} />
              </button>
            )}
            <button
              type="button"
              className="sb-select-btn is-danger"
              disabled={bulkBusy}
              onClick={requestBulkDelete}
              title={`Delete ${bulkSummary.count} ${bulkSummary.count === 1 ? "thread" : "threads"} permanently`}
              aria-label="Delete selected threads permanently"
            >
              <Trash2 size={13} />
            </button>
            <span className="sb-select-sep" aria-hidden="true" />
            <button
              type="button"
              className="sb-select-btn"
              disabled={bulkBusy}
              onClick={clearSelection}
              title="Clear selection (Esc)"
              aria-label="Clear selection"
            >
              <X size={13} />
            </button>
          </div>
        </div>
      )}

      <div
        className="sidebar-scroll"
        onClick={(e) => {
          if (e.target === e.currentTarget && isMultiSelect && !e.shiftKey && !e.metaKey && !e.ctrlKey) {
            clearSelection();
          }
        }}
      >
        {projects.length === 0 && loading ? (
          <div className="sb-skeleton" aria-busy="true" aria-label="Loading sessions">
            <div className="boot-skel-bar sb-skel-head" />
            <div className="boot-skel-bar sb-skel-row" />
            <div className="boot-skel-bar sb-skel-row is-short" />
            <div className="boot-skel-bar sb-skel-head" style={{ marginTop: 12 }} />
            <div className="boot-skel-bar sb-skel-row" />
          </div>
        ) : projects.length === 0 ? (
          <div style={{ padding: "12px 10px", display: "flex", flexDirection: "column", gap: 10 }}>
            <div style={{ fontSize: 13.5, color: "var(--ink-muted)", lineHeight: 1.5 }}>
              Add any local folder or Git repository to start running tasks with OFCH.
            </div>
            <button type="button" className="ghost-btn" onClick={onAddProject}>
              <FolderPlus size={15} />
              <span>Choose folder</span>
            </button>
          </div>
        ) : (
          <>
            {projectGroups.map(({ proj, projThreads, isCollapsed, defaultCap, visibleThreads, hiddenCount }) => {
              const roFolders = proj.readonly_folders || [];
              const roOpen = roPanelProjId === proj.id;
              const behind = proj.behind || 0;
              const suggestions = (roSuggestions[proj.id] || []).slice(0, 8);

              return (
                <div key={proj.id} className="sb-proj-group">
                  <div
                    className="proj-head"
                    onContextMenu={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                      setMenu(null);
                      setProjMenu({ project: proj, threadCount: projThreads.length, x: e.clientX, y: e.clientY });
                    }}
                  >
                    <button
                      type="button"
                      className="proj-fold-btn"
                      onClick={() =>
                        setCollapsedProjects((prev) => ({ ...prev, [proj.id]: !prev[proj.id] }))
                      }
                      title={`${proj.path}${behind > 0 ? `\n${behind} commits behind ${proj.remote_ref || "origin/main"}` : ""} (click to ${isCollapsed ? "expand" : "collapse"})`}
                    >
                      {isCollapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                      <span className="proj-name">{proj.name}</span>
                      {behind > 0 && (
                        <span
                          className="proj-behind-pill"
                          title={`Local HEAD is ${behind} commits behind ${proj.remote_ref || "origin/main"}${proj.remote_date ? ` (${proj.remote_date})` : ""}. Agent is warned on Turn 1.`}
                        >
                          ↓{behind}
                        </span>
                      )}
                    </button>
                    <div className="proj-head-actions">
                      <button
                        type="button"
                        className={`proj-ro-btn ${roOpen || roFolders.length > 0 ? "is-active" : ""}`}
                        title={
                          roFolders.length > 0
                            ? `${roFolders.length} read-only sibling folder${roFolders.length === 1 ? "" : "s"} attached (kernel-enforced)`
                            : "Attach read-only sibling folders"
                        }
                        onClick={() => toggleRoPanel(proj.id)}
                      >
                        <FolderSymlink size={13} />
                        {roFolders.length > 0 && <span className="proj-ro-count">{roFolders.length}</span>}
                      </button>
                      <button
                        type="button"
                        className="proj-add-thread"
                        title={`New thread in ${proj.name}`}
                        onClick={() => onNewThread(proj.id)}
                      >
                        <Plus size={14} />
                      </button>
                      <button
                        type="button"
                        className="proj-del-btn"
                        title={`Remove ${proj.name} from sidebar (local files are never deleted)`}
                        onClick={(e) => {
                          e.stopPropagation();
                          onDeleteProject(proj, projThreads.length);
                        }}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  </div>

                  {roOpen && (
                    <div className="sb-ro-panel">
                      <div className="sb-ro-header">
                        <Lock size={11} />
                        <span>Read-only context folders</span>
                      </div>
                      {roFolders.length > 0 && (
                        <div className="sb-ro-attached">
                          {roFolders.map((p) => {
                            const base = p.split("/").filter(Boolean).pop() || p;
                            return (
                              <div key={p} className="sb-ro-chip is-attached" title={`${p} (read-only)`}>
                                <span className="sb-ro-chip-name">{base}</span>
                                <button
                                  type="button"
                                  className="sb-ro-chip-x"
                                  title={`Remove ${base}`}
                                  onClick={() => detachRoFolder(proj.id, p)}
                                >
                                  <X size={11} />
                                </button>
                              </div>
                            );
                          })}
                        </div>
                      )}
                      {suggestions.length > 0 && (
                        <div className="sb-ro-suggestions">
                          <span className="sb-ro-sub">Siblings</span>
                          <div className="sb-ro-chips">
                            {suggestions.map((s) => (
                              <button
                                key={s.path}
                                type="button"
                                className="sb-ro-chip"
                                title={`Attach ${s.path} as read-only`}
                                onClick={() => attachRoFolder(proj.id, s.path)}
                              >
                                <Plus size={10} />
                                <span>{s.name}</span>
                              </button>
                            ))}
                          </div>
                        </div>
                      )}
                      <button
                        type="button"
                        className="sb-ro-browse"
                        onClick={() => attachRoFolder(proj.id)}
                      >
                        <FolderPlus size={12} />
                        <span>Browse folder…</span>
                      </button>
                    </div>
                  )}

                  {!isCollapsed && (
                    <div className="thread-list">
                      {projThreads.length === 0 ? (
                        <div className="sb-empty-proj">
                          {q ? "No matching threads" : "No threads yet"}
                        </div>
                      ) : (
                        <>
                          {visibleThreads.map((t) => {
                            const dotCls =
                              t.status === "running"
                                ? "is-running"
                                : t.status === "waiting"
                                  ? "is-waiting"
                                  : t.status.startsWith("error") || ["step_limit", "empty_reply", "incomplete_reply", "daily_cap"].includes(t.status)
                                    ? "is-error"
                                    : "is-quiet";
                            const nextTimer = (t.timers || [])[0];
                            const remMins = nextTimer
                              ? Math.max(0, Math.ceil((nextTimer.wake_at_ms - Date.now()) / 60000))
                              : 0;
                            const isEditing = editingId === t.id;
                            const isActive = t.id === activeThreadId;
                            const isSelected = selectedIdSet.has(t.id);
                            const costVal = t.cost_usd || 0;
                            const rowTip = `${t.title}\n${t.branch || "local"} · $${costVal.toFixed(3)}`;

                            const keepUniform = Boolean(effLayout.keep && effLayout.keep.length > 0);
                            const extraFoldersCount = (t.extra_folders || []).length;

                            const renderItem = (raw: string, idx: number, isSingleLine: boolean) => {
                              const parsed = parseSidebarItem(raw);
                              if (!parsed) return null;
                              switch (parsed.id) {
                                case "status":
                                  return <span key={idx} className={`status-dot ${dotCls}`} />;
                                case "title":
                                  return isEditing ? (
                                    <input
                                      key={idx}
                                      className="thread-rename-input"
                                      value={draftTitle}
                                      autoFocus
                                      onFocus={(e) => e.currentTarget.select()}
                                      onChange={(e) => setDraftTitle(e.target.value)}
                                      onClick={(e) => e.stopPropagation()}
                                      onBlur={() => commitRename(t.id)}
                                      onKeyDown={(e) => {
                                        e.stopPropagation();
                                        if (e.key === "Enter") commitRename(t.id);
                                        if (e.key === "Escape") setEditingId(null);
                                      }}
                                    />
                                  ) : (
                                    <span
                                      key={idx}
                                      className={`thread-title ${parsed.form === "wrap" ? "is-wrap" : ""}`}
                                      onDoubleClick={(e) => {
                                        if (e.shiftKey || e.metaKey || e.ctrlKey) return;
                                        e.stopPropagation();
                                        startRename(t);
                                      }}
                                    >
                                      {t.title}
                                    </span>
                                  );
                                case "pin":
                                  return !isEditing && t.pinned ? (
                                    <Pin key={idx} size={11} className="thread-pin-icon" aria-label="Pinned" />
                                  ) : null;
                                case "timer":
                                  return !isEditing && t.status === "waiting" && nextTimer ? (
                                    <span key={idx} className="thread-trailing is-timer">
                                      {remMins <= 1 ? "<1m" : `${remMins}m`}
                                    </span>
                                  ) : null;
                                case "cost":
                                  if (isEditing || costVal <= 0) return null;
                                  if (isSingleLine && (isSelected || (t.status === "waiting" && nextTimer))) return null;
                                  return (
                                    <span
                                      key={idx}
                                      className={isSingleLine ? "thread-trailing is-hover" : "sb-meta-pill is-mono"}
                                    >
                                      ${costVal < 0.01 ? costVal.toFixed(3) : costVal.toFixed(2)}
                                    </span>
                                  );
                                case "branch":
                                  if (!t.branch) return null;
                                  return (
                                    <span key={idx} className="sb-meta-pill is-branch" title={t.branch}>
                                      {parsed.form === "compact" ? "⎇" : `⎇ ${t.branch}`}
                                    </span>
                                  );
                                case "worktree":
                                  return t.workspace_mode === "worktree" ? (
                                    <span key={idx} className="sb-meta-pill is-wt" title="Isolated Git worktree">
                                      wt
                                    </span>
                                  ) : null;
                                case "model": {
                                  const m = shortModelName(t.model);
                                  return m ? (
                                    <span key={idx} className="sb-meta-pill" title={t.model}>
                                      {m}
                                    </span>
                                  ) : null;
                                }
                                case "turns":
                                  return t.turns > 0 ? (
                                    <span key={idx} className="sb-meta-pill is-mono">
                                      {t.turns}t
                                    </span>
                                  ) : null;
                                case "time": {
                                  const rel = fmtRelativeShort(t.updated_at);
                                  return rel ? (
                                    <span key={idx} className="sb-meta-pill is-muted">
                                      {rel}
                                    </span>
                                  ) : null;
                                }
                                case "folders":
                                  return extraFoldersCount > 0 ? (
                                    <span key={idx} className="sb-meta-pill is-muted">
                                      +{extraFoldersCount} dir
                                    </span>
                                  ) : null;
                                case "spacer":
                                  return <span key={idx} className="sb-row-spacer" />;
                                default:
                                  return null;
                              }
                            };

                            const hasMultiLine =
                              effLayout.middle.length > 0 || effLayout.bottom.length > 0 || keepUniform;

                            const lineKeys = (["top", "middle", "bottom"] as const).filter((lk) => {
                              if (lk === "top") return effLayout.top.length > 0;
                              if (effLayout[lk].length === 0) return false;
                              if (keepUniform) return true;
                              return effLayout[lk].some((raw, idx) => {
                                const p = parseSidebarItem(raw);
                                if (!p || p.id === "spacer") return false;
                                return renderItem(raw, idx, false) !== null;
                              });
                            });

                            return (
                              <div
                                key={t.id}
                                data-thread-item=""
                                ref={setRowRef(t.id)}
                                className={`thread-row ${hasMultiLine ? "is-multiline" : ""} ${isActive ? "is-active" : ""} ${isSelected ? "is-selected" : ""}`}
                                title={rowTip}
                                onMouseEnter={() => scheduleHoverPrefetch(t.id)}
                                onMouseLeave={cancelHoverPrefetch}
                                onMouseDown={(e) => handleThreadMouseDown(t, e, isEditing)}
                                onClick={(e) => handleThreadClick(t, e, isEditing)}
                                onBlur={(e) => {
                                  delete e.currentTarget.dataset.pointerFocus;
                                }}
                                onContextMenu={(e) => handleThreadContextMenu(t, e)}
                                role="button"
                                tabIndex={0}
                                aria-selected={isSelected || (!isMultiSelect && isActive)}
                                onKeyDown={(e) => handleThreadKeyDown(t, e, isEditing)}
                              >
                                {hasMultiLine ? (
                                  <div className="thread-row-lines">
                                    {lineKeys.map((lk) => (
                                      <div key={lk} className={`thread-row-line is-${lk}`}>
                                        {effLayout[lk].map((raw, idx) => renderItem(raw, idx, false))}
                                        {lk === "top" && !isEditing && isSelected && (
                                          <Check size={12} className="thread-select-check" aria-hidden="true" />
                                        )}
                                      </div>
                                    ))}
                                  </div>
                                ) : (
                                  <>
                                    {effLayout.top.map((raw, idx) => renderItem(raw, idx, true))}
                                    {!isEditing && isSelected && (
                                      <Check size={12} className="thread-select-check" aria-hidden="true" />
                                    )}
                                  </>
                                )}
                              </div>
                            );
                          })}

                          {hiddenCount > 0 && (
                            <button
                              type="button"
                              className="sb-more-btn"
                              onClick={() =>
                                setExpandedProjects((prev) => ({ ...prev, [proj.id]: true }))
                              }
                            >
                              + {hiddenCount} more…
                            </button>
                          )}

                          {!q && expandedProjects[proj.id] && projThreads.length > defaultCap && (
                            <button
                              type="button"
                              className="sb-more-btn"
                              onClick={() =>
                                setExpandedProjects((prev) => ({ ...prev, [proj.id]: false }))
                              }
                            >
                              Show less
                            </button>
                          )}
                        </>
                      )}
                    </div>
                  )}
                </div>
              );
            })}

            <button type="button" className="sb-add-folder-btn" onClick={onAddProject}>
              <FolderPlus size={14} />
              <span>Add folder</span>
            </button>

            {archivedThreads.length > 0 && (
              <div className="sb-archived-section">
                <div className="proj-head">
                  <button
                    type="button"
                    className="proj-fold-btn"
                    onClick={() => setArchivedOpen((v) => !v)}
                    title={showArchivedList ? "Collapse archived threads" : "Show archived threads"}
                  >
                    {showArchivedList ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    <Archive size={12} />
                    <span className="proj-name">Archived</span>
                    <span className="sb-archived-count">{archivedThreads.length}</span>
                  </button>
                </div>
                {showArchivedList && (
                  <div className="thread-list">
                    {archivedThreads.map((t) => {
                      const isActive = t.id === activeThreadId;
                      const isSelected = selectedIdSet.has(t.id);
                      return (
                        <div
                          key={t.id}
                          ref={setRowRef(t.id)}
                          className={`thread-row is-archived ${isActive ? "is-active" : ""} ${isSelected ? "is-selected" : ""}`}
                          title={`${t.title}\n${t.project_name} · Archived`}
                          role="button"
                          tabIndex={0}
                          aria-selected={isSelected || (!isMultiSelect && isActive)}
                          onMouseEnter={() => scheduleHoverPrefetch(t.id)}
                          onMouseLeave={cancelHoverPrefetch}
                          onMouseDown={(e) => handleThreadMouseDown(t, e, false)}
                          onClick={(e) => handleThreadClick(t, e, false)}
                          onBlur={(e) => {
                            delete e.currentTarget.dataset.pointerFocus;
                          }}
                          onContextMenu={(e) => handleThreadContextMenu(t, e)}
                          onKeyDown={(e) => handleThreadKeyDown(t, e, false)}
                        >
                          <Archive size={12} className="thread-arch-icon" />
                          <span className="thread-title">{t.title}</span>
                          {isSelected ? (
                            <Check size={12} className="thread-select-check" aria-hidden="true" />
                          ) : (
                            <span className="thread-trailing is-hover">{t.project_name}</span>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </>
        )}

        {/* AI CEOs: shown only when the user actually has AI CEOs */}
        {cloudAgents.length > 0 && (
          <div className="sb-ceos-section">
            <div className="proj-head">
              <span className="proj-fold-btn" style={{ cursor: "default" }}>
                <Cloud size={13} />
                <span className="proj-name">AI CEOs</span>
              </span>
            </div>
            <div className="thread-list">
              {cloudAgents.map((agent) => {
                const isActive = agent.slug === activeAgentSlug;
                const dotCls =
                  agent.last_run?.status === "running"
                    ? "is-running"
                    : agent.status === "paused"
                      ? "is-quiet"
                      : "is-done";
                return (
                  <div
                    key={agent.slug}
                    className={`thread-row ${isActive ? "is-active" : ""}`}
                    title={`${agent.name} · ${agent.repo} (${agent.status})`}
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      clearSelection();
                      onSelectCloudAgent(agent.slug);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        clearSelection();
                        onSelectCloudAgent(agent.slug);
                      }
                    }}
                  >
                    <span className={`status-dot ${dotCls}`} />
                    <span className="thread-title">{agent.name}</span>
                    <span className="thread-trailing is-hover" style={{ textTransform: "uppercase" }}>
                      {agent.status}
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>

      {/* Quiet 1-line editorial footer */}
      <div
        className="sidebar-foot"
        title={
          [
            cloudStatus?.signed_in
              ? `${cloudStatus.org?.name || "One AI Cloud"} · ${cloudStatus.user?.email || ""}`
              : "Local · zero telemetry",
            activeDailyCap > 0
              ? `Today: $${activeDailySpend.toFixed(2)} / $${activeDailyCap.toFixed(2)}`
              : `Today: $${activeDailySpend.toFixed(2)}`,
            savingsConfig.enabled && activeDailySpend > 0
              ? formatSavingsTooltip(activeDailySpend, savingsConfig)
              : "",
          ]
            .filter(Boolean)
            .join("\n")
        }
      >
        <div className="foot-row">
          <span className="foot-spend">
            ${activeDailySpend.toFixed(2)}
            {activeDailyCap > 0 ? ` / $${activeDailyCap.toFixed(0)}` : " today"}
            {compactSaved && <span className="foot-saved"> · {compactSaved}</span>}
          </span>
          {cloudStatus?.signed_in ? (() => {
            const isOrgAdmin = cloudStatus.user?.role === "owner" || cloudStatus.user?.role === "admin";
            return (
              <button
                type="button"
                className="foot-action"
                onClick={() => openExternalUrl(cloudStatus.admin_url)}
                title={isOrgAdmin ? "Open Company Admin & SSO Console" : "Open Gateway Portal"}
              >
                <span>{isOrgAdmin ? "Admin" : "Portal"}</span>
                <ExternalLink size={11} />
              </button>
            );
          })() : (
            <button type="button" className="foot-action" onClick={onOpenCloudLogin}>
              <span>Sign in</span>
            </button>
          )}
        </div>
        {activeDailyCap > 0 && (
          <div className="cap-track">
            <div className="cap-fill" style={{ width: `${Math.max(spendPct, activeDailySpend > 0 ? 3 : 0)}%` }} />
          </div>
        )}
      </div>

      {menu && menu.kind === "single" && (
        <div
          ref={menuRef}
          className="ctx-menu"
          style={{
            left: Math.min(menu.x, window.innerWidth - 220),
            top: Math.min(menu.y, window.innerHeight - 210),
          }}
          role="menu"
        >
          {!menu.thread.archived && (
            <button
              type="button"
              className="ctx-menu-item"
              onClick={() => {
                const { id, pinned } = menu.thread;
                setMenu(null);
                void onTogglePinThread(id, !pinned);
              }}
            >
              {menu.thread.pinned ? <PinOff size={14} /> : <Pin size={14} />}
              <span>{menu.thread.pinned ? "Unpin" : "Pin to top"}</span>
            </button>
          )}
          <button type="button" className="ctx-menu-item" onClick={() => startRename(menu.thread)}>
            <Pencil size={14} />
            <span>Rename</span>
          </button>
          {menu.thread.branch && (
            <button
              type="button"
              className="ctx-menu-item"
              onClick={() => {
                onCopyText(menu.thread.branch, "Branch copied");
                setMenu(null);
              }}
            >
              <Copy size={14} />
              <span>Copy branch</span>
            </button>
          )}
          <button
            type="button"
            className="ctx-menu-item"
            onClick={() => {
              const { id, archived } = menu.thread;
              setMenu(null);
              void onToggleArchiveThread(id, !archived);
            }}
          >
            {menu.thread.archived ? <ArchiveRestore size={14} /> : <Archive size={14} />}
            <span>{menu.thread.archived ? "Restore from archive" : "Archive"}</span>
          </button>
          <div className="ctx-menu-sep" />
          <button
            type="button"
            className="ctx-menu-item is-danger"
            onClick={() => {
              const id = menu.thread.id;
              setMenu(null);
              onDeleteThread(id);
            }}
          >
            <Trash2 size={14} />
            <span>Delete permanently</span>
          </button>
        </div>
      )}

      {menu && menu.kind === "multi" && bulkSummary.count > 0 && (
        <div
          ref={menuRef}
          className="ctx-menu"
          style={{
            left: Math.min(menu.x, window.innerWidth - 230),
            top: Math.min(menu.y, window.innerHeight - 250),
          }}
          role="menu"
        >
          <div className="ctx-menu-head">
            {bulkSummary.count} {bulkSummary.count === 1 ? "thread" : "threads"} selected
          </div>
          {bulkSummary.canPin && (
            <button
              type="button"
              className="ctx-menu-item"
              disabled={bulkBusy}
              onClick={() => void runBulkPin()}
            >
              {bulkSummary.nextPinnedState ? <Pin size={14} /> : <PinOff size={14} />}
              <span>
                {bulkSummary.nextPinnedState
                  ? `Pin ${bulkSummary.activeIds.length} to top`
                  : `Unpin ${bulkSummary.activeIds.length}`}
              </span>
            </button>
          )}
          {bulkSummary.canArchive && (
            <button
              type="button"
              className="ctx-menu-item"
              disabled={bulkBusy}
              onClick={() => void runBulkArchive(true)}
            >
              <Archive size={14} />
              <span>
                Archive {bulkSummary.activeIds.length}{" "}
                {bulkSummary.activeIds.length === 1 ? "thread" : "threads"}
              </span>
            </button>
          )}
          {bulkSummary.canRestore && (
            <button
              type="button"
              className="ctx-menu-item"
              disabled={bulkBusy}
              onClick={() => void runBulkArchive(false)}
            >
              <ArchiveRestore size={14} />
              <span>
                Restore {bulkSummary.archivedIds.length} from archive
              </span>
            </button>
          )}
          <div className="ctx-menu-sep" />
          <button
            type="button"
            className="ctx-menu-item is-danger"
            disabled={bulkBusy}
            onClick={requestBulkDelete}
          >
            <Trash2 size={14} />
            <span>
              Delete {bulkSummary.count}{" "}
              {bulkSummary.count === 1 ? "thread" : "threads"} permanently
            </span>
          </button>
          <div className="ctx-menu-sep" />
          <button
            type="button"
            className="ctx-menu-item"
            onClick={() => {
              setMenu(null);
              clearSelection();
            }}
          >
            <X size={14} />
            <span>Clear selection</span>
          </button>
        </div>
      )}

      {projMenu && (
        <div
          ref={menuRef}
          className="ctx-menu"
          style={{
            left: Math.min(projMenu.x, window.innerWidth - 220),
            top: Math.min(projMenu.y, window.innerHeight - 180),
          }}
          role="menu"
        >
          <button
            type="button"
            className="ctx-menu-item"
            onClick={() => {
              const pid = projMenu.project.id;
              setProjMenu(null);
              onNewThread(pid);
            }}
          >
            <Plus size={14} />
            <span>New thread</span>
          </button>
          <button
            type="button"
            className="ctx-menu-item"
            onClick={() => {
              const pid = projMenu.project.id;
              setProjMenu(null);
              void toggleRoPanel(pid);
            }}
          >
            <FolderSymlink size={14} />
            <span>Attach read-only folders…</span>
          </button>
          <button
            type="button"
            className="ctx-menu-item"
            onClick={() => {
              onCopyText(projMenu.project.path, "Folder path copied");
              setProjMenu(null);
            }}
          >
            <Copy size={14} />
            <span>Copy folder path</span>
          </button>
          <div className="ctx-menu-sep" />
          <button
            type="button"
            className="ctx-menu-item is-danger"
            onClick={() => {
              const { project, threadCount } = projMenu;
              setProjMenu(null);
              onDeleteProject(project, threadCount);
            }}
          >
            <Trash2 size={14} />
            <span>Remove folder</span>
          </button>
        </div>
      )}
    </aside>
  );
});
