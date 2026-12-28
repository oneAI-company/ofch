import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { FolderGit2, FolderPlus, Lock, Pencil, Plus, X } from "lucide-react";
import { api } from "../lib/api";
import type { Thread, ThreadFolderSuggestions } from "../lib/types";

interface ThreadFoldersChipsProps {
  thread: Thread;
  onToggleAccess: (path: string, nextAccess: "ro" | "rw") => Promise<void>;
  onRemoveFolder: (path: string) => Promise<void>;
}

export function ThreadFoldersChips({
  thread,
  onToggleAccess,
  onRemoveFolder,
}: ThreadFoldersChipsProps) {
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const extraFolders = thread.extra_folders || [];
  const inheritedRo = thread.project_readonly_folders || [];

  if (extraFolders.length === 0 && inheritedRo.length === 0) return null;

  async function handleFlip(path: string, nextAccess: "ro" | "rw") {
    setBusyPath(path);
    try {
      await onToggleAccess(path, nextAccess);
    } finally {
      setBusyPath(null);
    }
  }

  async function handleDetach(path: string) {
    setBusyPath(path);
    try {
      await onRemoveFolder(path);
    } finally {
      setBusyPath(null);
    }
  }

  return (
    <div className="composer-folder-strip">
      {extraFolders.map((f) => {
        const isRw = f.access === "rw";
        const isBusy = busyPath === f.path;
        const tip = isRw
          ? `Read + Write${f.workspace_mode === "worktree" ? " (isolated worktree)" : " (local)"}\n${f.workspace_path}`
          : `Read-only (kernel Seatbelt enforced)\n${f.path}`;
        return (
          <div key={f.path} className={`tf-chip ${isRw ? "is-rw" : "is-ro"}`} title={tip}>
            {isRw ? <Pencil size={10} /> : <Lock size={10} />}
            <span className="tf-chip-name">{f.name}</span>
            {isRw && f.branch && <span className="tf-chip-branch">{f.branch}</span>}
            <button
              type="button"
              className={`tf-mode-badge ${isRw ? "is-rw" : "is-ro"}`}
              disabled={isBusy}
              title={isRw ? "Click to switch to Read-only" : "Click to promote to Read + Write"}
              onClick={() => void handleFlip(f.path, isRw ? "ro" : "rw")}
            >
              {isBusy ? "…" : isRw ? "RW" : "RO"}
            </button>
            <button
              type="button"
              className="tf-chip-x"
              disabled={isBusy}
              title={`Detach ${f.name} from this thread`}
              onClick={() => void handleDetach(f.path)}
            >
              <X size={11} />
            </button>
          </div>
        );
      })}

      {inheritedRo.map((p) => {
        const base = p.split("/").filter(Boolean).pop() || p;
        const isBusy = busyPath === p;
        return (
          <div
            key={p}
            className="tf-chip is-inherited"
            title={`${p}\nInherited read-only folder from project. Click RO to promote to Read + Write on this thread.`}
          >
            <Lock size={10} />
            <span className="tf-chip-name">{base}</span>
            <button
              type="button"
              className="tf-mode-badge is-ro"
              disabled={isBusy}
              title="Promote to Read + Write for this thread"
              onClick={() => void handleFlip(p, "rw")}
            >
              {isBusy ? "…" : "RO · proj"}
            </button>
          </div>
        );
      })}
    </div>
  );
}

interface ThreadFoldersTriggerProps {
  thread: Thread;
  onAddFolder: (path?: string, access?: "ro" | "rw") => Promise<void>;
}

export function ThreadFoldersTrigger({
  thread,
  onAddFolder,
}: ThreadFoldersTriggerProps) {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<"rw" | "ro">("rw");
  const [loading, setLoading] = useState(false);
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const [suggestions, setSuggestions] = useState<ThreadFolderSuggestions>({ projects: [], siblings: [] });
  const [popPos, setPopPos] = useState<{ bottom: number; left: number; width: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLDivElement>(null);

  const extraCount = (thread.extra_folders || []).length;
  const inheritedCount = (thread.project_readonly_folders || []).length;
  const totalExtra = extraCount + inheritedCount;

  async function refreshSuggestions() {
    setLoading(true);
    try {
      const res = await api.getThreadFolderSuggestions(thread.id);
      setSuggestions({
        projects: res.projects || [],
        siblings: res.siblings || [],
      });
    } catch {
      setSuggestions({ projects: [], siblings: [] });
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    setOpen(false);
  }, [thread.id]);

  useLayoutEffect(() => {
    if (!open) {
      setPopPos(null);
      return;
    }
    const updatePos = () => {
      const btn = triggerRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      const width = Math.min(320, window.innerWidth - 24);
      const left = Math.max(12, Math.min(rect.left, window.innerWidth - width - 12));
      const bottom = Math.max(12, window.innerHeight - rect.top + 8);
      setPopPos({ bottom, left, width });
    };
    updatePos();
    window.addEventListener("resize", updatePos);
    window.addEventListener("scroll", updatePos, true);
    return () => {
      window.removeEventListener("resize", updatePos);
      window.removeEventListener("scroll", updatePos, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    void refreshSuggestions();
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        (!triggerRef.current || !triggerRef.current.contains(target)) &&
        (!popRef.current || !popRef.current.contains(target))
      ) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, thread.id, extraCount, inheritedCount]);

  async function handleAttach(path?: string) {
    setBusyPath(path || "__browse__");
    try {
      await onAddFolder(path, mode);
      await refreshSuggestions();
    } finally {
      setBusyPath(null);
    }
  }

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`capsule-chip ${open ? "is-open" : ""} ${totalExtra > 0 ? "is-folders-active" : ""}`}
        onClick={() => setOpen((v) => !v)}
        title={
          totalExtra > 0
            ? `${totalExtra} additional ${totalExtra === 1 ? "folder" : "folders"} attached — attach more read-only or read-write folders`
            : "Attach additional read-only or read-write folders to this thread"
        }
      >
        <FolderPlus size={12} />
        <span>{totalExtra > 0 ? `Folders ${totalExtra}` : "Folder"}</span>
      </button>

      {open &&
        popPos &&
        createPortal(
          <div
            ref={popRef}
            className="tf-popover is-portal"
            role="dialog"
            aria-label="Attach folder to thread"
            style={{ bottom: popPos.bottom, left: popPos.left, width: popPos.width }}
          >
            <div className="tf-pop-head">
              <span className="tf-pop-kicker">ATTACH FOLDER TO THREAD</span>
              <button type="button" className="tf-pop-close" onClick={() => setOpen(false)} aria-label="Close">
                <X size={13} />
              </button>
            </div>

            <div className="tf-mode-row">
              <button
                type="button"
                className={`tf-mode-opt ${mode === "rw" ? "is-active" : ""}`}
                onClick={() => setMode("rw")}
              >
                <Pencil size={11} />
                <span>Read + Write</span>
              </button>
              <button
                type="button"
                className={`tf-mode-opt ${mode === "ro" ? "is-active" : ""}`}
                onClick={() => setMode("ro")}
              >
                <Lock size={11} />
                <span>Read-only</span>
              </button>
            </div>
            <div className="tf-mode-hint">
              {mode === "rw"
                ? thread.workspace_mode === "worktree"
                  ? "Git repos open in an isolated worktree so the agent can edit multiple repos safely."
                  : "Agent can inspect, edit, and test directly inside this folder."
                : "Kernel-enforced read-only via macOS Seatbelt: safe for reference repos."}
            </div>

            {suggestions.projects.length > 0 && (
              <div className="tf-pop-group">
                <div className="tf-pop-sub">Workspace folders</div>
                <div className="tf-pop-list">
                  {suggestions.projects.map((s) => (
                    <button
                      key={s.path}
                      type="button"
                      className="tf-pop-item"
                      disabled={busyPath !== null}
                      title={s.path}
                      onClick={() => void handleAttach(s.path)}
                    >
                      <Plus size={11} />
                      {s.is_git && <FolderGit2 size={11} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />}
                      <span className="tf-pop-item-name">{s.name}</span>
                      <span className="tf-pop-item-tag">{mode.toUpperCase()}</span>
                    </button>
                  ))}
                </div>
              </div>
            )}

            {suggestions.siblings.length > 0 && (
              <div className="tf-pop-group">
                <div className="tf-pop-sub">Sibling folders</div>
                <div className="tf-pop-list">
                  {suggestions.siblings.slice(0, 8).map((s) => (
                    <button
                      key={s.path}
                      type="button"
                      className="tf-pop-item"
                      disabled={busyPath !== null}
                      title={s.path}
                      onClick={() => void handleAttach(s.path)}
                    >
                      <Plus size={11} />
                      {s.is_git && <FolderGit2 size={11} style={{ color: "var(--ink-soft)", flexShrink: 0 }} />}
                      <span className="tf-pop-item-name">{s.name}</span>
                      <span className="tf-pop-item-tag">{mode.toUpperCase()}</span>
                    </button>
                  ))}
                </div>
              </div>
            )}

            {loading && suggestions.projects.length === 0 && suggestions.siblings.length === 0 && (
              <div className="tf-mode-hint">Scanning nearby folders…</div>
            )}

            <button
              type="button"
              className="tf-browse-btn"
              disabled={busyPath !== null}
              onClick={() => void handleAttach()}
            >
              <FolderPlus size={13} />
              <span>{busyPath === "__browse__" ? "Attaching…" : "Browse folder on Mac…"}</span>
            </button>
          </div>,
          document.body
        )}
    </>
  );
}
