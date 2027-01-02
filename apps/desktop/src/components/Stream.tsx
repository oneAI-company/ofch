import { memo, useEffect, useState } from "react";
import { Blocks, Clock, FileText, PanelRight, RefreshCw, Sparkles } from "lucide-react";
import type {
  HistoryItem,
  McpAppContextAttachment,
  McpAppView,
  Thread,
  ThreadTimer,
} from "../lib/types";
import { Markdown } from "./Markdown";
import { McpAppFrame } from "./McpAppFrame";

export interface LiveActivity {
  phase: string;
  summary: string;
  command: string;
  tail: string;
  startedAt: number;
}

interface StreamProps {
  thread: Thread;
  showReasoning: boolean;
  showToolTurns?: boolean;
  liveActivity: LiveActivity | null;
  mcpApps?: McpAppView[];
  onAbort: () => void;
  onContinue: () => void;
  signedIn: boolean;
  onSignIn: () => void;
  onRunCommand: (command: string) => void;
  onCopyCode: () => void;
  onOpenArtifact: (name: string) => void;
  onOpenMcpApp?: (viewId: string) => void;
  onMcpAppSendMessage?: (text: string) => Promise<boolean>;
  onMcpAppUpdateContext?: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  onNotify?: (msg: string) => void;
  onStarterPrompt: (text: string) => void;
  onWakeTimer: (timerId: string) => void;
  onCancelTimer: (timerId: string) => void;
}

/** Why a run ended without an answer. The other statuses need no explanation */
const STOP_NOTES: Record<string, string> = {
  interrupted: "Run interrupted. The previous step stopped before finishing.",
  aborted: "Run stopped by user.",
  cost_cap: "Run paused: per-run cost cap reached.",
  daily_cap: "Run paused: daily spend cap reached. You can change it in Settings.",
  step_limit: "Run paused: it reached the limit of steps for one run.",
  empty_reply: "Run stopped: the model sent an empty answer.",
  incomplete_reply: "Run stopped: the answer is not complete.",
};

const STARTERS = [
  {
    title: "Explore & map this workspace",
    desc: "Summarize project structure, tech stack, and entrypoints in one fast pass.",
    prompt: "Explore this workspace and give me a concise overview of its structure, stack, and key entrypoints.",
  },
  {
    title: "Run tests & fix failures",
    desc: "Detect the test runner, execute the suite, and diagnose any failing tests.",
    prompt: "Detect the project's test runner, run the test suite, and report or fix any failures.",
  },
  {
    title: "Audit repo health & edge cases",
    desc: "Scan recent work for bugs, missing tests, and security or config gaps.",
    prompt: "Audit the current workspace for bugs, edge cases, missing tests, or configuration issues and report the highest-priority findings.",
  },
  {
    title: "Automate a repetitive script",
    desc: "Write and verify a clean CLI or helper script inside this workspace.",
    prompt: "List the scripts or Makefile/package.json tasks here and suggest one high-value improvement.",
  },
];

function summarizeCommand(cmd: string): string {
  const c = (cmd || "").trim();
  if (!c) return "Working";
  if (/coverage|--cov\b/i.test(c)) return "Checking test coverage";
  if (/\b(pytest|vitest|jest|cargo\s+test|go\s+test|npm\s+test|pnpm\s+test)\b/i.test(c)) return "Running tests";
  if (/\b(pnpm\s+build|npm\s+run\s+build|vite\s+build|cargo\s+(build|check)|tsc\b)\b/i.test(c)) return "Building project";
  if (/\bgit\s+(diff|status|log|show|branch)\b/i.test(c)) return "Inspecting repository";
  if (/\b(rg|grep|ag|fd|find)\b/i.test(c)) return "Searching codebase";
  if (/^\s*(cat|head|tail|sed\s+-n|ls|tree|wc)\b/i.test(c)) return "Reading workspace files";
  if (/\b(pip|uv|pnpm|npm|brew|cargo)\s+(install|add)\b/i.test(c)) return "Installing dependencies";
  if (/\b(python3?|node|tsx|ruby)\b/i.test(c)) return "Running script";
  return "Running command";
}

function fmtFileSize(n?: number): string {
  if (!n) return "";
  if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

const UserHistoryRow = memo(function UserHistoryRow({
  item,
  idx,
}: {
  item: HistoryItem;
  idx: number;
}) {
  return (
    <div data-hist-idx={idx} data-message-role="user" className="msg-user">
      {item.images && item.images.length > 0 && (
        <div className="msg-user-images">
          {item.images.map((img, iIdx) => (
            <img
              key={`${img.name}-${iIdx}`}
              src={img.data_url}
              alt={img.display_name || img.name}
              title={img.display_name || img.name}
              className="msg-user-img"
            />
          ))}
        </div>
      )}
      {item.files && item.files.length > 0 && (
        <div className="msg-user-files">
          {item.files.map((f, fIdx) => (
            <span key={`${f.name}-${fIdx}`} className="msg-user-file-chip" title={f.mime_type}>
              <FileText size={12} />
              <span>{f.display_name || f.name}</span>
              {f.size_bytes ? <span className="msg-user-file-sz">{fmtFileSize(f.size_bytes)}</span> : null}
            </span>
          ))}
        </div>
      )}
      {item.invoked_skills && item.invoked_skills.length > 0 && (
        <div className="msg-user-skills">
          {item.invoked_skills.map((skillName) => (
            <span key={skillName} className="msg-user-skill-chip" title={`Invoked skill: ${skillName}`}>
              <Sparkles size={11} />
              <span>/{skillName}</span>
            </span>
          ))}
        </div>
      )}
      {item.text ? <div className="msg-text">{item.text}</div> : null}
    </div>
  );
});

const TurnHistoryRow = memo(function TurnHistoryRow({
  threadId,
  item,
  idx,
  fallbackModel,
  showReasoning,
  showToolTurns,
  mcpApps,
  onRunCommand,
  onCopyCode,
  onOpenArtifact,
  onOpenMcpApp,
  onMcpAppSendMessage,
  onMcpAppUpdateContext,
  onNotify,
}: {
  threadId: string;
  item: HistoryItem;
  idx: number;
  fallbackModel: string;
  showReasoning: boolean;
  showToolTurns: boolean;
  mcpApps: McpAppView[];
  onRunCommand: (command: string) => void;
  onCopyCode: () => void;
  onOpenArtifact: (name: string) => void;
  onOpenMcpApp?: (viewId: string) => void;
  onMcpAppSendMessage?: (text: string) => Promise<boolean>;
  onMcpAppUpdateContext?: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  onNotify?: (msg: string) => void;
}) {
  const [openTools, setOpenTools] = useState<Record<number, boolean>>({});
  const [thoughtsOpen, setThoughtsOpen] = useState(false);
  const [inlineReloads, setInlineReloads] = useState<Record<string, number>>({});

  const turnNo = item.turn || idx;
  const hasVisibleContent = Boolean(
    (item.text && item.text.trim()) ||
    (item.artifacts && item.artifacts.length > 0) ||
    (item.mcp_apps && item.mcp_apps.length > 0) ||
    (showReasoning && item.thoughts),
  );
  // Hide pure intermediate tool-only turns by default (enable via Settings -> Show intermediate tool & turn logs)
  if (!showToolTurns && !hasVisibleContent) {
    return null;
  }

  return (
    <article id={`turn-${turnNo}`} data-hist-idx={idx} data-message-role="assistant" className="turn-block">
      {showToolTurns && (
        <div className="turn-head">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
            <span className="arch-emblem" aria-hidden="true">
              <svg viewBox="0 0 24 24" width="13" height="13" fill="none">
                <path d="M7.5 18.5V11a4.5 4.5 0 0 1 9 0v7.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
                <line x1="5" y1="18.5" x2="19" y2="18.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
                <circle cx="12" cy="11.2" r="1.8" fill="currentColor" />
              </svg>
            </span>
            <strong>T{turnNo}</strong>
            <span>
              {item.resolved_model && item.resolved_model !== (item.model || fallbackModel)
                ? `${item.model || fallbackModel} → ${item.resolved_model}`
                : item.model || fallbackModel}
            </span>
            {item.thinking_level ? (
              <span style={{ color: "var(--ink-soft)" }}>· {item.thinking_level}</span>
            ) : null}
          </div>
          {item.meter ? <span className="turn-meter">{item.meter.replace(/^\[|\]$/g, "")}</span> : null}
        </div>
      )}

      {showReasoning && item.thoughts ? (
        <div style={{ borderLeft: "2px solid var(--border-primary)", paddingLeft: 14, marginLeft: 10 }}>
          <button
            type="button"
            onClick={() => setThoughtsOpen((v) => !v)}
            style={{ fontSize: 13.5, fontWeight: 500, color: "var(--ink-muted)" }}
          >
            {thoughtsOpen ? "▾ Hide reasoning" : "▸ Reasoning"}
          </button>
          {thoughtsOpen && (
            <div style={{ marginTop: 6, fontSize: 14, color: "var(--ink-secondary)", whiteSpace: "pre-wrap" }}>
              {item.thoughts}
            </div>
          )}
        </div>
      ) : null}

      {showToolTurns && (item.tools || []).map((tool, tIdx) => {
        const isOpen = !!openTools[tIdx] || tool.kind === "view_image";
        return (
          <div key={tIdx} className="tool-card">
            <button
              type="button"
              className="tool-head"
              onClick={() => setOpenTools((p) => ({ ...p, [tIdx]: !isOpen }))}
            >
              <div className="tool-head-left">
                <span className="tool-kind">{tool.kind}</span>
                <span className="tool-cmd" title={tool.cmd}>
                  {tool.summary || tool.cmd}
                </span>
              </div>
              <div className="tool-head-right">
                <span style={{ color: tool.exit === 0 ? "var(--accent-pine)" : "var(--accent-error)", fontWeight: 600 }}>
                  exit {tool.exit}
                </span>
                <span>{tool.duration}</span>
              </div>
            </button>

            {isOpen && tool.kind === "view_image" && tool.image_data_url ? (
              <div style={{ padding: 12, borderTop: "1px solid var(--border-faint)", background: "var(--bg-white)" }}>
                <img
                  src={tool.image_data_url}
                  alt={tool.cmd}
                  style={{ maxHeight: 240, maxWidth: "100%", borderRadius: 6, border: "1px solid var(--border-secondary)" }}
                />
              </div>
            ) : null}

            {isOpen && tool.output ? (
              <div className="tool-out">
                {tool.summary ? `$ ${tool.cmd}\n\n${tool.output}` : tool.output}
              </div>
            ) : null}
          </div>
        );
      })}

      {(item.artifacts || []).length > 0 && (
        <div className="stream-artifacts">
          {(item.artifacts || []).map((art) => (
            <button
              key={`${art.name}-${art.version}`}
              type="button"
              className="stream-artifact-row"
              onClick={() => onOpenArtifact(art.name)}
            >
              <span className="stream-artifact-left">
                <FileText size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                <span className="stream-artifact-name">{art.name}</span>
                <span className="stream-artifact-meta">
                  {art.kind} · v{art.version}
                </span>
              </span>
              <span className="stream-artifact-cta">Open →</span>
            </button>
          ))}
        </div>
      )}

      {(item.mcp_apps || []).length > 0 && (
        <div className="stream-mcp-apps">
          {(item.mcp_apps || []).map((ref) => {
            const liveView = mcpApps.find((v) => v.id === ref.id);
            const renderInline = !ref.prefers_pane && Boolean(liveView);
            if (renderInline && liveView) {
              return (
                <div key={`${ref.id}-${ref.revision}`} className="mcp-inline-card">
                  <div className="mcp-inline-head">
                    <span className="mcp-inline-title">
                      <Blocks size={13} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                      <span>{liveView.tool_title}</span>
                      <span className="stream-artifact-meta">
                        {liveView.server} · {liveView.tool_name}
                      </span>
                    </span>
                    <span className="mcp-inline-actions">
                      <button
                        type="button"
                        className="art-icon-btn"
                        title="Reload MCP App"
                        onClick={() =>
                          setInlineReloads((prev) => ({
                            ...prev,
                            [liveView.id]: (prev[liveView.id] || 0) + 1,
                          }))
                        }
                      >
                        <RefreshCw size={12} />
                      </button>
                      {onOpenMcpApp && (
                        <button
                          type="button"
                          className="art-icon-btn"
                          title="Open in Apps pane"
                          onClick={() => onOpenMcpApp(liveView.id)}
                        >
                          <PanelRight size={12} />
                        </button>
                      )}
                    </span>
                  </div>
                  <McpAppFrame
                    threadId={threadId}
                    view={liveView}
                    surface="inline"
                    reloadKey={inlineReloads[liveView.id] || 0}
                    onRequestDisplayMode={(mode) => {
                      if (mode === "fullscreen" && onOpenMcpApp) {
                        onOpenMcpApp(liveView.id);
                      }
                      return "inline";
                    }}
                    onSendMessage={onMcpAppSendMessage}
                    onUpdateModelContext={onMcpAppUpdateContext}
                    onNotify={onNotify}
                  />
                </div>
              );
            }
            return (
              <button
                key={`${ref.id}-${ref.revision}`}
                type="button"
                className="stream-artifact-row"
                onClick={() => onOpenMcpApp?.(ref.id)}
              >
                <span className="stream-artifact-left">
                  <Blocks size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                  <span className="stream-artifact-name">{ref.tool_title}</span>
                  <span className="stream-artifact-meta">
                    {ref.server} · {ref.tool_name}
                  </span>
                </span>
                <span className="stream-artifact-cta">Open in Apps →</span>
              </button>
            );
          })}
        </div>
      )}

      {item.text ? (
        <div>
          <Markdown text={item.text} onRunCommand={onRunCommand} onCopyCode={onCopyCode} />
          <div style={{ display: "flex", justifyContent: "flex-end", marginTop: 6 }}>
            <button
              type="button"
              className="ghost-btn"
              style={{ height: 24, fontSize: 11.5, padding: "0 8px", opacity: 0.72 }}
              title="Copy this response"
              onClick={async () => {
                await navigator.clipboard.writeText(item.text || "");
                onCopyCode();
              }}
            >
              Copy response
            </button>
          </div>
        </div>
      ) : null}
    </article>
  );
});

export const Stream = memo(function Stream({
  thread,
  showReasoning,
  showToolTurns = false,
  liveActivity,
  mcpApps = [],
  onAbort,
  onContinue,
  signedIn,
  onSignIn,
  onRunCommand,
  onCopyCode,
  onOpenArtifact,
  onOpenMcpApp,
  onMcpAppSendMessage,
  onMcpAppUpdateContext,
  onNotify,
  onStarterPrompt,
  onWakeTimer,
  onCancelTimer,
}: StreamProps) {
  const [liveExpanded, setLiveExpanded] = useState(false);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const armedTimers: ThreadTimer[] = thread.timers || [];

  useEffect(() => {
    if (armedTimers.length === 0) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [armedTimers.length]);

  const fmtCountdown = (targetMs: number) => {
    const secs = Math.max(0, Math.ceil((targetMs - nowMs) / 1000));
    if (secs <= 0) return "firing now";
    const h = Math.floor(secs / 3600);
    const m = Math.floor((secs % 3600) / 60);
    const s = secs % 60;
    if (h > 0) return `${h}h ${m}m left`;
    if (m >= 10) return `${m}m left`;
    if (m > 0) return `${m}m ${s}s left`;
    return `${s}s left`;
  };

  const fmtAgo = (pastMs: number) => {
    if (!pastMs) return "";
    const secs = Math.max(0, Math.floor((nowMs - pastMs) / 1000));
    if (secs < 60) return `checked ${secs}s ago`;
    return `checked ${Math.floor(secs / 60)}m ago`;
  };

  useEffect(() => {
    if (thread.status !== "running") {
      setElapsedSec(0);
      setLiveExpanded(false);
      return;
    }
    const base = liveActivity?.startedAt || Date.now();
    setElapsedSec(Math.max(0, Math.floor((Date.now() - base) / 1000)));
    const id = window.setInterval(() => {
      setElapsedSec(Math.max(0, Math.floor((Date.now() - base) / 1000)));
    }, 500);
    return () => window.clearInterval(id);
  }, [thread.status, liveActivity?.startedAt]);

  let stopNote = STOP_NOTES[thread.status] || "";
  if (thread.status === "error_401") {
    stopNote = signedIn
      ? "Run stopped because you were not signed in."
      : "Sign in to One AI Company to run agents in this workspace.";
  } else if (thread.status.startsWith("error")) {
    stopNote = `Run ended with ${thread.status}.`;
  }

  if (thread.history === undefined && (thread.turns > 0 || thread.status === "running")) {
    return (
      <div className="stream-inner" data-slot="stream">
        <div className="stream-loading-skel" aria-busy="true" aria-label="Loading thread">
          <div className="boot-skel-bar boot-skel-kicker" />
          <div className="boot-skel-bar boot-skel-line-lg" />
          <div className="boot-skel-bar boot-skel-line-md" />
          <div className="boot-skel-bar boot-skel-line-sm" />
        </div>
      </div>
    );
  }

  const history: HistoryItem[] = thread.history || [];

  if (history.length === 0 && thread.status !== "running") {
    return (
      <div className="stream-inner" data-slot="stream">
        <div className="empty-hero">
          <span
            style={{
              fontFamily: "var(--font-mono)",
              fontSize: 12.5,
              fontWeight: 600,
              letterSpacing: "0.05em",
              textTransform: "uppercase",
              color: "var(--accent-pine)",
            }}
          >
            {thread.project_name} · {thread.workspace_mode === "worktree" ? `isolated worktree (${thread.branch})` : "local checkout"}
          </span>
          <h1>Ready when you are.</h1>
          <p>
            Give OFCH any task in this workspace. It stays lean, keeps Turn-1 overhead
            tiny, and shows live steps, token, and cost telemetry after every turn.
          </p>

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "1fr 1fr",
              borderTop: "1px solid var(--border-secondary)",
              borderBottom: "1px solid var(--border-secondary)",
              marginTop: 8,
            }}
          >
            {STARTERS.map((s, idx) => (
              <button
                key={s.title}
                type="button"
                onClick={() => onStarterPrompt(s.prompt)}
                style={{
                  textAlign: "left",
                  padding: idx % 2 === 1 ? "18px 0 18px 22px" : "18px 22px 18px 0",
                  borderLeft: idx % 2 === 1 ? "1px solid var(--border-secondary)" : "none",
                  borderTop: idx >= 2 ? "1px solid var(--border-secondary)" : "none",
                  display: "flex",
                  flexDirection: "column",
                  gap: 5,
                }}
              >
                <strong style={{ fontSize: 15.5, color: "var(--ink-primary)" }}>{s.title}</strong>
                <span style={{ fontSize: 14, color: "var(--ink-muted)", lineHeight: 1.48 }}>{s.desc}</span>
              </button>
            ))}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="stream-inner" data-slot="stream">
      {history.map((item, idx) =>
        item.kind === "user" ? (
          <UserHistoryRow key={`${thread.id}-u-${idx}`} item={item} idx={idx} />
        ) : (
          <TurnHistoryRow
            key={`${thread.id}-t-${idx}`}
            threadId={thread.id}
            item={item}
            idx={idx}
            fallbackModel={thread.model}
            showReasoning={showReasoning}
            showToolTurns={showToolTurns}
            mcpApps={mcpApps}
            onRunCommand={onRunCommand}
            onCopyCode={onCopyCode}
            onOpenArtifact={onOpenArtifact}
            onOpenMcpApp={onOpenMcpApp}
            onMcpAppSendMessage={onMcpAppSendMessage}
            onMcpAppUpdateContext={onMcpAppUpdateContext}
            onNotify={onNotify}
          />
        ),
      )}

      {thread.status === "running" && (() => {
        const activeStep = (thread.steps || []).find((s) => s.status === "in_progress");
        const statusText =
          liveActivity?.summary ||
          (liveActivity?.command ? summarizeCommand(liveActivity.command) : "") ||
          (activeStep?.title ? activeStep.title : "") ||
          liveActivity?.phase ||
          (thread.model ? `Thinking with ${thread.model}` : "Thinking");
        return (
        <div className="live-indicator">
          <div className="live-row">
            <button
              type="button"
              className="live-toggle"
              onClick={() => setLiveExpanded((v) => !v)}
              title="Click to inspect command & live output"
            >
              <span className="orbit-dots" aria-hidden="true">
                <i /><i /><i />
              </span>
              <span className="shimmer-text">{statusText}</span>
              <span className="live-meta">
                {liveActivity?.phase && !statusText.includes(liveActivity.phase) ? `${liveActivity.phase} · ` : ""}
                {elapsedSec}s
                {thread.ctx_tokens > 0 ? ` · ${thread.ctx_tokens.toLocaleString()} tokens` : ""}
              </span>
              {(liveActivity?.command || liveActivity?.tail) && (
                <span className={`live-chev ${liveExpanded ? "is-open" : ""}`}>›</span>
              )}
            </button>

            <button type="button" className="ghost-btn" onClick={onAbort}>
              Stop
            </button>
          </div>

          {liveExpanded && liveActivity?.command && (
            <div className="live-detail">
              <div className="live-cmd">$ {liveActivity.command}</div>
              {liveActivity.tail && (
                <pre className="live-tail">
                  {liveActivity.tail.trim().split("\n").slice(-8).join("\n")}
                </pre>
              )}
            </div>
          )}
        </div>
        );
      })()}
      {thread.status !== "running" && armedTimers.length > 0 && (
        <div className="timer-stack">
          {armedTimers.map((tmr) => (
            <div key={tmr.id} className="timer-banner">
              <div className="timer-banner-main">
                <div className="timer-banner-line">
                  <Clock size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                  <span className="timer-banner-title">
                    {tmr.kind === "watch"
                      ? `Watching ${tmr.label}`
                      : tmr.kind === "every"
                        ? `Recurring ${tmr.label} (run ${tmr.runs + 1}/${tmr.max_runs})`
                        : `Waiting for ${tmr.label}`}
                  </span>
                  <span className="timer-banner-rem">{fmtCountdown(tmr.wake_at_ms)}</span>
                  {tmr.kind === "watch" && tmr.last_check_at_ms > 0 && (
                    <span className="timer-banner-meta">
                      · {fmtAgo(tmr.last_check_at_ms)}
                      {tmr.last_check_exit !== null ? ` (exit ${tmr.last_check_exit})` : ""}
                    </span>
                  )}
                </div>
                {tmr.kind === "watch" && tmr.gate_cmd && (
                  <div className="timer-banner-cmd" title={tmr.gate_cmd}>
                    $ {tmr.gate_cmd} · zero-LLM poll every {tmr.interval_secs}s
                  </div>
                )}
              </div>
              <div className="timer-banner-actions">
                <button type="button" className="ghost-btn" onClick={() => onWakeTimer(tmr.id)}>
                  Wake now
                </button>
                <button type="button" className="ghost-btn" onClick={() => onCancelTimer(tmr.id)}>
                  Cancel
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
      {thread.status !== "running" && stopNote && (
        <div className="status-notice">
          <span className="status-notice-text">{stopNote}</span>
          {thread.status === "error_401" && !signedIn ? (
            <button type="button" className="send-btn" style={{ height: 30, padding: "0 14px", fontSize: 12.5, whiteSpace: "nowrap" }} onClick={onSignIn}>
              Sign in →
            </button>
          ) : (
            <button type="button" className="ghost-btn" onClick={onContinue}>
              Continue
            </button>
          )}
        </div>
      )}
    </div>
  );
});
