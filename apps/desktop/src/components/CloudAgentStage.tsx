import { useState } from "react";
import { Cloud, ExternalLink, GitPullRequest, Pause, Play, RefreshCw, Zap } from "lucide-react";
import { openExternalUrl } from "../lib/api";
import type { AutopilotAgent, AutopilotPr } from "../lib/types";

interface CloudAgentStageProps {
  agent: AutopilotAgent;
  prs: AutopilotPr[];
  prError?: string;
  adminUrl: string;
  onReviewPr: (pr: AutopilotPr, action: "approve" | "request_changes" | "merge") => Promise<void>;
  onTriggerRun: (taskNote: string) => Promise<void>;
  onToggleStatus: () => Promise<void>;
  onRefresh: () => Promise<void>;
}

export function CloudAgentStage({
  agent,
  prs,
  prError,
  adminUrl,
  onReviewPr,
  onTriggerRun,
  onToggleStatus,
  onRefresh,
}: CloudAgentStageProps) {
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);

  const runs = agent.runs || agent.recent_runs || [];
  const isPaused = agent.status === "paused";

  async function handleTrigger() {
    setBusy(true);
    try {
      await onTriggerRun(note.trim());
      setNote("");
    } catch {
      // Already shown by the app; the directive stays so it can be sent again
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <div className="thread-header">
        <div className="thread-header-top">
          <div style={{ minWidth: 0 }}>
            <div className="thread-kicker">
              <span className="badge-pine" style={{ color: isPaused ? "var(--ink-soft)" : "var(--accent-pine)" }}>
                AUTOPILOT · {agent.status}
              </span>
              <span>{agent.repo}</span>
              <span>·</span>
              <span>{agent.default_branch || "main"}</span>
              <span>·</span>
              <span>{agent.model || "default"}</span>
            </div>
            <h1 className="thread-h1">{agent.name}</h1>
          </div>

          <div className="header-actions">
            <button type="button" className="ghost-btn" onClick={onRefresh} title="Refresh live cloud runs & PRs">
              <RefreshCw size={13} />
              <span>Refresh</span>
            </button>
            <button type="button" className="ghost-btn" onClick={onToggleStatus}>
              {isPaused ? <Play size={13} /> : <Pause size={13} />}
              <span>{isPaused ? "Resume" : "Pause"}</span>
            </button>
            <button type="button" className="ghost-btn" onClick={() => openExternalUrl(adminUrl)}>
              <ExternalLink size={13} />
              <span>Admin</span>
            </button>
          </div>
        </div>
      </div>

      <div className="stream-scroll">
        <div className="stream-inner" style={{ gap: 24 }}>
          {/* Mission & Caps Summary */}
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
              borderTop: "1px solid var(--border-secondary)",
              borderBottom: "1px solid var(--border-secondary)",
              padding: "14px 0",
            }}
          >
            <div>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 26, color: "var(--accent-pine)" }}>
                ${Number(agent.budget?.max_run_usd || 1.5).toFixed(2)}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
                PER-RUN CAP · ${Number(agent.budget?.max_daily_usd || 5).toFixed(0)}/DAY
              </div>
            </div>
            <div style={{ borderLeft: "1px solid var(--border-secondary)", paddingLeft: 16 }}>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 26, color: "var(--accent-pine)" }}>
                {prs.length}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
                OPEN DRAFT PRS
              </div>
            </div>
            <div style={{ borderLeft: "1px solid var(--border-secondary)", paddingLeft: 16 }}>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 26, color: "var(--accent-pine)" }}>
                {runs.length}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
                CLOUD CYCLES · {agent.sensors?.pr_feedback ? "15m CI" : "Manual"}
              </div>
            </div>
          </div>

          {agent.mission && (
            <div style={{ fontSize: 15, color: "var(--ink-secondary)", lineHeight: 1.58 }}>
              <strong style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)", display: "block", marginBottom: 4 }}>
                AUTOPILOT MISSION
              </strong>
              {agent.mission}
            </div>
          )}

          {/* Open Draft PRs */}
          <div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 10 }}>
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 12, fontWeight: 600, color: "var(--accent-pine)", letterSpacing: "0.05em" }}>
                OPEN DRAFT PRS
              </span>
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "var(--ink-soft)" }}>
                {agent.github_connected ? "GitHub Secret Manager connected" : "Public read-only (add PAT to approve/merge)"}
              </span>
            </div>

            {prError ? (
              <div style={{ fontSize: 13.5, color: "var(--ink-muted)", padding: "8px 0" }}>
                Could not fetch GitHub PRs: {prError}
              </div>
            ) : prs.length === 0 ? (
              <div style={{ fontSize: 14, color: "var(--ink-muted)", padding: "8px 0", borderTop: "1px solid var(--border-secondary)" }}>
                No open pull requests on <code>{agent.repo}</code> right now.
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", borderTop: "1px solid var(--border-secondary)" }}>
                {prs.map((pr) => (
                  <div
                    key={pr.number}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      padding: "11px 0",
                      borderBottom: "1px solid var(--border-secondary)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 9, minWidth: 0 }}>
                      <GitPullRequest size={15} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 14.5, fontWeight: 500, color: "var(--ink-primary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          #{pr.number} {pr.title}
                        </div>
                        <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "var(--ink-muted)" }}>
                          {pr.head_ref} → {pr.base_ref} · {pr.draft ? "DRAFT" : "READY"} · by {pr.user}
                        </div>
                      </div>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                      <button type="button" className="ghost-btn" onClick={() => openExternalUrl(pr.html_url)}>
                        GitHub ↗
                      </button>
                      {agent.github_connected && (
                        <>
                          <button type="button" className="ghost-btn" onClick={() => onReviewPr(pr, "approve")}>
                            Approve
                          </button>
                          <button type="button" className="send-btn" onClick={() => onReviewPr(pr, "merge")}>
                            Merge
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          {/* Unattended Cloud Run History */}
          <div>
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, fontWeight: 600, color: "var(--accent-pine)", letterSpacing: "0.05em", marginBottom: 10 }}>
              RECENT UNATTENDED CLOUD RUNS
            </div>
            {runs.length === 0 ? (
              <div style={{ fontSize: 14, color: "var(--ink-muted)", padding: "8px 0", borderTop: "1px solid var(--border-secondary)" }}>
                No cloud runs yet. Dispatch one below or let the 15-min PR sensor &amp; daily schedule take over.
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", borderTop: "1px solid var(--border-secondary)" }}>
                {runs.map((r) => (
                  <div
                    key={r.id}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      padding: "11px 0",
                      borderBottom: "1px solid var(--border-secondary)",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <Cloud size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                        <strong style={{ fontSize: 14.5 }}>{r.title || r.id}</strong>
                        <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)", textTransform: "uppercase" }}>
                          {r.status}
                        </span>
                      </div>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "var(--ink-muted)", marginTop: 3 }}>
                        {r.id} · {r.mode || "daily"} · {r.model || agent.model} · {r.turns || 0} turns
                      </div>
                    </div>
                    <div style={{ fontFamily: "var(--font-mono)", fontSize: 13, color: "var(--ink-secondary)", flexShrink: 0 }}>
                      ${Number(r.cost_usd || 0).toFixed(3)}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Dispatch Manual Unattended Cloud Cycle Bar */}
      <div className="composer-wrap">
        <div
          className="composer-box"
          style={{
            padding: "10px 14px",
            display: "flex",
            flexDirection: "row",
            alignItems: "center",
            gap: 10,
          }}
        >
          <Zap size={16} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
          <input
            style={{
              flex: 1,
              minWidth: 0,
              border: 0,
              outline: 0,
              background: "transparent",
              fontFamily: "var(--font-sans)",
              fontSize: 15,
              color: "var(--ink-primary)",
            }}
            value={note}
            disabled={isPaused || busy}
            onChange={(e) => setNote(e.target.value)}
            placeholder={
              isPaused
                ? "Agent is paused: click Resume above to dispatch a cloud cycle"
                : `Give ${agent.name} a directive and trigger an unattended Cloud Run cycle…`
            }
            onKeyDown={(e) => {
              if (e.key === "Enter" && !busy && !isPaused) handleTrigger();
            }}
          />
          <button type="button" className="send-btn" disabled={isPaused || busy} onClick={handleTrigger}>
            {busy ? "Dispatching…" : "Run in Cloud →"}
          </button>
        </div>
      </div>
    </>
  );
}
