import { useEffect, useState } from "react";
import {
  CheckCircle2,
  FlaskConical,
  Globe,
  Hammer,
  Play,
  ShieldAlert,
  Sparkles,
  Trash2,
  Wrench,
} from "lucide-react";
import { api } from "../lib/api";
import type { ProjectConfigResponse, ProjectScript, Thread } from "../lib/types";

interface ProjectScriptsBarProps {
  thread: Thread;
  onRunScript: (script: ProjectScript, approveFirst?: boolean) => Promise<void>;
  onOpenPreviewUrl: (url: string) => void;
  onConfigLoaded?: (cfg: ProjectConfigResponse | null) => void;
  onNotify: (msg: string) => void;
}

function ScriptIcon({ icon }: { icon: ProjectScript["icon"] }) {
  switch (icon) {
    case "test":
      return <FlaskConical size={11} />;
    case "lint":
      return <Sparkles size={11} />;
    case "build":
      return <Hammer size={11} />;
    case "configure":
      return <Wrench size={11} />;
    case "clean":
      return <Trash2 size={11} />;
    default:
      return <Play size={11} />;
  }
}

export function ProjectScriptsBar({
  thread,
  onRunScript,
  onOpenPreviewUrl,
  onConfigLoaded,
  onNotify,
}: ProjectScriptsBarProps) {
  const [cfgRes, setCfgRes] = useState<ProjectConfigResponse | null>(null);
  const [reviewOpen, setReviewOpen] = useState(false);
  const [runningId, setRunningId] = useState<string | null>(null);
  const [approving, setApproving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setReviewOpen(false);
    api
      .getProjectConfig(thread.project_id)
      .then((res) => {
        if (!cancelled) {
          setCfgRes(res);
          onConfigLoaded?.(res);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setCfgRes(null);
          onConfigLoaded?.(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [thread.project_id]);

  if (!cfgRes || !cfgRes.exists || !cfgRes.config) return null;
  const scripts = cfgRes.config.scripts || [];
  if (scripts.length === 0) return null;

  async function handleApprove(approve: boolean) {
    setApproving(true);
    try {
      const res = await api.approveProjectConfig(thread.project_id, approve);
      const fresh = await api.getProjectConfig(thread.project_id);
      setCfgRes(fresh);
      onConfigLoaded?.(fresh);
      setReviewOpen(false);
      onNotify(res.approved ? "Approved ofch.json scripts & worktree hooks for this repo" : "Revoked ofch.json approval");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed updating ofch.json approval");
    } finally {
      setApproving(false);
    }
  }

  if (!cfgRes.approved) {
    return (
      <div className="ofch-scripts-unapproved">
        <div className="ofch-scripts-unapproved-row">
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--ink-secondary)" }}>
            <ShieldAlert size={13} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
            <span>
              <code>ofch.json</code> defines {scripts.length} project {scripts.length === 1 ? "script" : "scripts"} (review before enabling worktree hooks)
            </span>
          </span>
          <button
            type="button"
            className="ghost-btn"
            style={{ height: 24, fontSize: 11.5 }}
            onClick={() => setReviewOpen((v) => !v)}
          >
            {reviewOpen ? "Hide" : "Review & Approve"}
          </button>
        </div>

        {reviewOpen && (
          <div className="ofch-scripts-review">
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--ink-muted)" }}>
              SHA-256: {cfgRes.config.sha256.slice(0, 16)}… · Re-approval required if ofch.json changes
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              {scripts.map((s) => (
                <div key={s.id} className="ofch-script-review-row">
                  <strong>{s.name}</strong>
                  {s.run_on_worktree_create && <span className="theme-file-badge">on worktree create</span>}
                  {s.run_on_settle && <span className="theme-file-badge">on settle</span>}
                  <code>{s.command}</code>
                </div>
              ))}
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="ghost-btn" style={{ height: 26, fontSize: 12 }} onClick={() => setReviewOpen(false)}>
                Cancel
              </button>
              <button
                type="button"
                className="send-btn"
                style={{ height: 28, padding: "0 12px", fontSize: 12 }}
                disabled={approving}
                onClick={() => void handleApprove(true)}
              >
                <CheckCircle2 size={12} />
                {approving ? "Approving…" : "Trust & Enable ofch.json"}
              </button>
            </div>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="ofch-scripts-bar">
      {scripts.map((s) => {
        const busy = runningId === s.id;
        return (
          <div key={s.id} className="ofch-script-chip-wrap">
            <button
              type="button"
              className={`ofch-script-chip ${busy ? "is-busy" : ""}`}
              disabled={busy}
              title={`Run "${s.name}": ${s.command}${s.run_on_worktree_create ? " (runs on worktree create)" : ""}${s.run_on_settle ? " (runs on settle)" : ""}`}
              onClick={async () => {
                setRunningId(s.id);
                try {
                  await onRunScript(s, false);
                } finally {
                  setRunningId(null);
                }
              }}
            >
              <ScriptIcon icon={s.icon} />
              <span>{busy ? `${s.name}…` : s.name}</span>
            </button>
            {s.preview_url && (
              <button
                type="button"
                className="ofch-script-preview-btn"
                title={`Open ${s.preview_url} in embedded Browser`}
                onClick={() => onOpenPreviewUrl(s.preview_url!)}
              >
                <Globe size={10} />
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}
