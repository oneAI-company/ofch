import { memo, useState } from "react";
import { GitBranch } from "lucide-react";
import { openExternalUrl } from "../lib/api";
import { BENCHMARK_URL, computeSavings, fmtUsdShort, type SavingsConfig } from "../lib/savings";
import type {
  ArtifactMeta,
  DeskSettings,
  DiffColorScheme,
  DiffLayout,
  DiffPayload,
  McpAppContextAttachment,
  McpAppView,
  Thread,
  TranscriptEntry,
} from "../lib/types";
import { ArtifactsPane } from "./ArtifactsPane";
import { BrowserPane } from "./BrowserPane";
import { DiffPane } from "./DiffPane";
import { McpAppsPane } from "./McpAppsPane";
import { TurnPicker } from "./TurnPicker";

export type InspectorTab = "diff" | "artifacts" | "apps" | "browser" | "context";

interface InspectorProps {
  thread: Thread;
  transcript: TranscriptEntry[];
  artifacts: ArtifactMeta[];
  diff: DiffPayload | null;
  diffLoading: boolean;
  onRefreshDiff: () => void;
  diffLayout: DiffLayout;
  diffColorScheme: DiffColorScheme;
  diffIgnoreWhitespace: boolean;
  diffDefaultExpanded: boolean;
  onPatchSettings: (patch: Partial<DeskSettings>) => void;
  selectedArtifact: string | null;
  onSelectArtifact: (name: string) => void;
  onRefreshArtifacts: () => void;
  mcpApps: McpAppView[];
  selectedMcpAppId: string | null;
  onSelectMcpApp: (viewId: string) => void;
  onMcpAppsChanged: (nextViews?: McpAppView[]) => void;
  onMcpAppSendMessage: (text: string) => Promise<boolean>;
  onMcpAppUpdateContext: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  activeTab: InspectorTab;
  onTabChange: (tab: InspectorTab) => void;
  onAddNote: (note: string) => void;
  onOpenEditor: () => void;
  onCommit: (message: string) => void;
  onOpenPr: () => void;
  onPrune: (index: number) => void;
  onRollback: () => void;
  onNotify: (msg: string) => void;
  savingsConfig: SavingsConfig;
  selectedTurn: number | null;
  targetForkTurn: number;
  turnPickerOpenSignal?: number;
  onTurnPickerSignalConsumed?: () => void;
  onSelectTurn: (turn: number) => void;
  onCopyConversation: () => void;
  onForkThread: () => void;
  onSwitchWorkspaceMode: (mode: "local" | "worktree") => Promise<void>;
  onRestoreArchived: () => Promise<void>;
}

export const Inspector = memo(function Inspector({
  thread,
  transcript,
  artifacts,
  diff,
  diffLoading,
  onRefreshDiff,
  diffLayout,
  diffColorScheme,
  diffIgnoreWhitespace,
  diffDefaultExpanded,
  onPatchSettings,
  selectedArtifact,
  onSelectArtifact,
  onRefreshArtifacts,
  mcpApps,
  selectedMcpAppId,
  onSelectMcpApp,
  onMcpAppsChanged,
  onMcpAppSendMessage,
  onMcpAppUpdateContext,
  activeTab,
  onTabChange,
  onAddNote,
  onOpenEditor,
  onCommit,
  onOpenPr,
  onPrune,
  onRollback,
  onNotify,
  savingsConfig,
  selectedTurn,
  targetForkTurn,
  turnPickerOpenSignal,
  onTurnPickerSignalConsumed,
  onSelectTurn,
  onCopyConversation,
  onForkThread,
  onSwitchWorkspaceMode,
  onRestoreArchived,
}: InspectorProps) {
  const [commitMsg, setCommitMsg] = useState("");
  const [showCommitInput, setShowCommitInput] = useState(false);
  const [browserLive, setBrowserLive] = useState(false);
  const [browserErrs, setBrowserErrs] = useState(0);

  const totalBytes = transcript.reduce((a, b) => a + b.bytes, 0);
  const diffFilesCount = diff?.files?.length || 0;

  return (
    <aside className="inspector" data-slot="inspector">
      <div className="insp-tabs">
        <button
          type="button"
          className={`insp-tab ${activeTab === "diff" ? "is-active" : ""}`}
          onClick={() => onTabChange("diff")}
        >
          <span>Diff</span>
          {diffFilesCount > 0 && (
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)" }}>
              {diffFilesCount}
            </span>
          )}
        </button>

        <button
          type="button"
          className={`insp-tab ${activeTab === "artifacts" ? "is-active" : ""}`}
          onClick={() => onTabChange("artifacts")}
        >
          <span>Artifacts</span>
          {artifacts.length > 0 && (
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)" }}>
              {artifacts.length}
            </span>
          )}
        </button>

        <button
          type="button"
          className={`insp-tab ${activeTab === "apps" ? "is-active" : ""}`}
          onClick={() => onTabChange("apps")}
        >
          <span>Apps</span>
          {mcpApps.length > 0 && (
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)" }}>
              {mcpApps.length}
            </span>
          )}
        </button>

        <button
          type="button"
          className={`insp-tab ${activeTab === "browser" ? "is-active" : ""}`}
          onClick={() => onTabChange("browser")}
        >
          <span>Browser</span>
          {browserLive && (
            <span
              className="insp-live-dot"
              style={{ background: browserErrs > 0 ? "var(--accent-error)" : "var(--accent-pine)" }}
              title={browserErrs > 0 ? `${browserErrs} browser errors` : "Chrome CDP active"}
            />
          )}
        </button>

        <button
          type="button"
          className={`insp-tab ${activeTab === "context" ? "is-active" : ""}`}
          onClick={() => onTabChange("context")}
        >
          <span>Context</span>
        </button>
      </div>

      {activeTab === "diff" ? (
        <DiffPane
          diff={diff}
          loading={diffLoading}
          layout={diffLayout}
          colorScheme={diffColorScheme}
          ignoreWhitespace={diffIgnoreWhitespace}
          defaultExpanded={diffDefaultExpanded}
          onRefresh={onRefreshDiff}
          onChangeLayout={(next) => onPatchSettings({ diff_layout: next })}
          onChangeColorScheme={(next) => onPatchSettings({ diff_color_scheme: next })}
          onToggleIgnoreWhitespace={(next) => onPatchSettings({ diff_ignore_whitespace: next })}
        />
      ) : activeTab === "artifacts" ? (
        <ArtifactsPane
          threadId={thread.id}
          artifacts={artifacts}
          selectedName={selectedArtifact}
          onSelectName={onSelectArtifact}
          onDeleted={onRefreshArtifacts}
          onNotify={onNotify}
        />
      ) : activeTab === "apps" ? (
        <McpAppsPane
          threadId={thread.id}
          views={mcpApps}
          selectedViewId={selectedMcpAppId}
          onSelectView={onSelectMcpApp}
          onViewsChanged={onMcpAppsChanged}
          onSendMessage={onMcpAppSendMessage}
          onUpdateModelContext={onMcpAppUpdateContext}
          onNotify={onNotify}
        />
      ) : activeTab === "browser" ? (
        <BrowserPane
          threadId={thread.id}
          onAttachErrors={onAddNote}
          onNotify={onNotify}
          onStatusChange={(running, errs) => {
            setBrowserLive(running);
            setBrowserErrs(errs);
          }}
        />
      ) : (
        <div className="insp-scroll">
          <div className="insp-thread-meta">
            <div className="insp-thread-meta-top">
              <div className="insp-thread-kicker">
                <span className="badge-pine">{thread.status.replace(/_/g, " ")}</span>
                <span className="insp-thread-project" title={thread.project_name}>
                  {thread.project_name}
                </span>
                {thread.archived && (
                  <button
                    type="button"
                    className="thread-archived-pill"
                    title="Restore this archived thread to the sidebar"
                    onClick={() => void onRestoreArchived()}
                  >
                    ARCHIVED · Restore
                  </button>
                )}
              </div>

              <div className="seg" title="Local checkout vs isolated Git worktree">
                <button
                  type="button"
                  className={thread.workspace_mode === "local" ? "is-active" : ""}
                  onClick={() => void onSwitchWorkspaceMode("local")}
                >
                  Local
                </button>
                <button
                  type="button"
                  className={thread.workspace_mode === "worktree" ? "is-active" : ""}
                  onClick={() => void onSwitchWorkspaceMode("worktree")}
                >
                  Worktree
                </button>
              </div>
            </div>

            {thread.branch && (
              <div className="insp-thread-branch" title={thread.branch}>
                <GitBranch size={12} style={{ flexShrink: 0 }} />
                <span>{thread.branch}</span>
              </div>
            )}

            {thread.turns > 0 && (
              <div className="insp-thread-actions">
                <TurnPicker
                  turns={thread.turns}
                  history={thread.history || []}
                  selectedTurn={selectedTurn}
                  openSignal={turnPickerOpenSignal}
                  onOpenSignalConsumed={onTurnPickerSignalConsumed}
                  onSelectTurn={onSelectTurn}
                />
                <div className="insp-thread-action-btns">
                  <button
                    type="button"
                    className="ghost-btn"
                    style={{ height: 26, fontSize: 12 }}
                    title="Copy full conversation (prompts + responses) as Markdown"
                    onClick={onCopyConversation}
                  >
                    Copy
                  </button>
                  <button
                    type="button"
                    className="ghost-btn"
                    style={{ height: 26, fontSize: 12 }}
                    title={`Fork this thread at Turn ${targetForkTurn}`}
                    onClick={onForkThread}
                  >
                    ⑂ Fork
                  </button>
                </div>
              </div>
            )}
          </div>

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(3, 1fr)",
              borderTop: "1px solid var(--border-secondary)",
              borderBottom: "1px solid var(--border-secondary)",
              padding: "14px 0",
            }}
          >
            <div>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 28, color: "var(--accent-pine)" }}>
                {thread.ctx_tokens ? `${(thread.ctx_tokens / 1000).toFixed(1)}k` : "0"}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>CONTEXT TOK</div>
            </div>
            <div style={{ borderLeft: "1px solid var(--border-secondary)", paddingLeft: 14 }}>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 28, color: "var(--accent-pine)" }}>
                {Math.round(thread.cache_pct || 0)}%
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>CACHED</div>
            </div>
            <div style={{ borderLeft: "1px solid var(--border-secondary)", paddingLeft: 14 }}>
              <div style={{ fontFamily: "var(--font-serif)", fontSize: 28, color: "var(--accent-pine)" }}>
                {(totalBytes / 1000).toFixed(1)} KB
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>TRANSCRIPT</div>
            </div>
          </div>

          {savingsConfig.enabled && (thread.cost_usd || 0) > 0 && (() => {
            const sav = computeSavings(thread.cost_usd || 0, savingsConfig);
            const showCc = savingsConfig.baseline === "both" || savingsConfig.baseline === "claude_code";
            const showAg = savingsConfig.baseline === "both" || savingsConfig.baseline === "antigravity";
            return (
              <div
                style={{
                  borderBottom: "1px solid var(--border-secondary)",
                  paddingBottom: 14,
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <span
                    style={{
                      fontFamily: "var(--font-mono)",
                      fontSize: 11.5,
                      fontWeight: 600,
                      textTransform: "uppercase",
                      letterSpacing: "0.05em",
                      color: "var(--accent-pine)",
                    }}
                  >
                    Est. Harness Cost Saved
                  </span>
                  <button
                    type="button"
                    onClick={() => openExternalUrl(BENCHMARK_URL)}
                    style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}
                  >
                    TB2 basis ↗
                  </button>
                </div>
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: showCc && showAg ? "repeat(2, minmax(0, 1fr))" : "1fr",
                    gap: 12,
                  }}
                >
                  {showCc && (
                    <div>
                      <div style={{ fontFamily: "var(--font-serif)", fontSize: 22, color: "var(--accent-pine)" }}>
                        +{fmtUsdShort(sav.vsClaudeCode.savedUsd)}
                      </div>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-muted)" }}>
                        VS CLAUDE CODE ({sav.vsClaudeCode.multiplier.toFixed(2)}×)
                      </div>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-soft)" }}>
                        Est. {fmtUsdShort(sav.vsClaudeCode.baselineUsd)} vs {fmtUsdShort(sav.actualUsd)} paid
                      </div>
                    </div>
                  )}
                  {showAg && (
                    <div style={showCc ? { borderLeft: "1px solid var(--border-secondary)", paddingLeft: 12 } : undefined}>
                      <div style={{ fontFamily: "var(--font-serif)", fontSize: 22, color: "var(--accent-pine)" }}>
                        +{fmtUsdShort(sav.vsAntigravity.savedUsd)}
                      </div>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-muted)" }}>
                        VS ANTIGRAVITY ({sav.vsAntigravity.multiplier.toFixed(2)}×)
                      </div>
                      <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-soft)" }}>
                        Est. {fmtUsdShort(sav.vsAntigravity.baselineUsd)} vs {fmtUsdShort(sav.actualUsd)} paid
                      </div>
                    </div>
                  )}
                </div>
              </div>
            );
          })()}

          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <span
              style={{
                fontFamily: "var(--font-mono)",
                fontSize: 12.5,
                fontWeight: 600,
                textTransform: "uppercase",
                letterSpacing: "0.05em",
                color: "var(--accent-pine)",
              }}
            >
              Editable transcript.json
            </span>
            <button
              type="button"
              onClick={onRollback}
              style={{ fontFamily: "var(--font-mono)", fontSize: 12.5, color: "var(--ink-secondary)" }}
            >
              ↺ Rollback
            </button>
          </div>

          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {transcript.length === 0 ? (
              <div style={{ fontSize: 14, color: "var(--ink-muted)" }}>
                Transcript entries will appear here once the first turn runs.
              </div>
            ) : (
              transcript.map((item) => (
                <div
                  key={item.index}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    padding: "11px 0",
                    borderBottom: "1px solid var(--border-secondary)",
                    opacity: item.pruned ? 0.58 : 1,
                  }}
                >
                  <div style={{ minWidth: 0 }}>
                    <div
                      style={{
                        fontFamily: "var(--font-mono)",
                        fontSize: 12.5,
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      #{item.index + 1} · {item.title}
                    </div>
                    <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "var(--ink-muted)" }}>
                      {(item.bytes / 1000).toFixed(1)} KB · ~{item.approx_tokens.toLocaleString()} tok
                    </div>
                  </div>
                  {item.prunable ? (
                    <button type="button" className="ghost-btn" style={{ height: 30 }} onClick={() => onPrune(item.index)}>
                      Prune
                    </button>
                  ) : (
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-soft)" }}>
                      {item.pruned ? "pruned" : "kept"}
                    </span>
                  )}
                </div>
              ))
            )}
          </div>
        </div>
      )}

      {showCommitInput && (
        <div
          style={{
            display: "flex",
            gap: 8,
            padding: "10px 20px",
            borderTop: "1px solid var(--border-secondary)",
            background: "var(--bg-paper)",
          }}
        >
          <input
            className="field-input"
            style={{ flex: 1, height: 34, fontFamily: "var(--font-sans)" }}
            value={commitMsg}
            onChange={(e) => setCommitMsg(e.target.value)}
            placeholder="Commit message…"
            autoFocus
            onKeyDown={(e) => {
              if (e.key === "Enter" && commitMsg.trim()) {
                onCommit(commitMsg.trim());
                setCommitMsg("");
                setShowCommitInput(false);
              }
              if (e.key === "Escape") setShowCommitInput(false);
            }}
          />
          <button
            type="button"
            className="send-btn"
            onClick={() => {
              if (!commitMsg.trim()) return;
              onCommit(commitMsg.trim());
              setCommitMsg("");
              setShowCommitInput(false);
            }}
          >
            Save
          </button>
        </div>
      )}

      <div className="insp-footer">
        <button type="button" className="ghost-btn" onClick={onOpenEditor}>
          Open IDE ↗
        </button>
        <div style={{ display: "flex", gap: 8 }}>
          <button type="button" className="ghost-btn" onClick={() => setShowCommitInput((v) => !v)}>
            Commit
          </button>
          <button type="button" className="send-btn" onClick={onOpenPr}>
            {thread.pr_url ? "PR Open ↗" : "Draft PR ↗"}
          </button>
        </div>
      </div>
    </aside>
  );
});
