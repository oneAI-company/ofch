import { useEffect, useRef, useState } from "react";
import { FolderGit2, FolderPlus, Lock, Pencil, Plus, X } from "lucide-react";
import { api } from "../lib/api";
import type { Thread, ThreadFolderSuggestions } from "../lib/types";

interface ThreadFoldersBarProps {
  thread: Thread;
  onAddFolder: (path?: string, access?: "ro" | "rw") => Promise<void>;
  onToggleAccess: (path: string, nextAccess: "ro" | "rw") => Promise<void>;
  onRemoveFolder: (path: string) => Promise<void>;
}

export function ThreadFoldersBar({
  thread,
  onAddFolder,
  onToggleAccess,
  onRemoveFolder,
}: ThreadFoldersBarProps) {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<"rw" | "ro">("rw");
  const [loading, setLoading] = useState(false);
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const [suggestions, setSuggestions] = useState<ThreadFolderSuggestions>({ projects: [], siblings: [] });
  const popRef = useRef<HTMLDivElement>(null);

  const extraFolders = thread.extra_folders || [];
  const inheritedRo = thread.project_readonly_folders || [];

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

  useEffect(() => {
    if (!open) return;
    void refreshSuggestions();
    const onDown = (e: MouseEvent) => {
      if (popRef.current && !popRef.current.contains(e.target as Node)) setOpen(false);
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
  }, [open, thread.id]);

  async function handleAttach(path?: string) {
    setBusyPath(path || "__browse__");
    try {
      await onAddFolder(path, mode);
      await refreshSuggestions();
    } finally {
      setBusyPath(null);
    }
  }

  async function handleFlip(path: string, nextAccess: "ro" | "rw") {
    setBusyPath(path);
    try {
      await onToggleAccess(path, nextAccess);
      if (open) await refreshSuggestions();
    } finally {
      setBusyPath(null);
    }
  }

  async function handleDetach(path: string) {
    setBusyPath(path);
    try {
      await onRemoveFolder(path);
      if (open) await refreshSuggestions();
    } finally {
      setBusyPath(null);
    }
  }

  const totalExtra = extraFolders.length + inheritedRo.length;

  return (
    <div className="tf-bar" ref={popRef}>
      <div className="tf-chips">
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
                onClick={() => handleFlip(f.path, isRw ? "ro" : "rw")}
              >
                {isBusy ? "…" : isRw ? "RW" : "RO"}
              </button>
              <button
                type="button"
                className="tf-chip-x"
                disabled={isBusy}
                title={`Detach ${f.name} from this thread`}
                onClick={() => handleDetach(f.path)}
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
                onClick={() => handleFlip(p, "rw")}
              >
                {isBusy ? "…" : "RO · proj"}
              </button>
            </div>
          );
        })}

        <div className="tf-trigger-wrap">
          <button
            type="button"
            className={`tf-add-btn ${open ? "is-open" : ""}`}
            onClick={() => setOpen((v) => !v)}
            title="Attach additional read-only or read-write folders to this thread"
          >
            <FolderPlus size={12} />
            <span>{totalExtra > 0 ? "Add folder" : "+ Add folder"}</span>
          </button>

          {open && (
            <div className="tf-popover" role="dialog" aria-label="Attach folder to thread">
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
                        onClick={() => handleAttach(s.path)}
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
                        onClick={() => handleAttach(s.path)}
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
                onClick={() => handleAttach()}
              >
                <FolderPlus size={13} />
                <span>{busyPath === "__browse__" ? "Attaching…" : "Browse folder on Mac…"}</span>
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
