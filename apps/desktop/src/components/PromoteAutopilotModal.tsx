import { useEffect, useState } from "react";
import type { ModelSpec, Project } from "../lib/types";
import { api } from "../lib/api";
import { FlatSelect } from "./FlatSelect";

interface PromoteAutopilotModalProps {
  project?: Project | null;
  models: ModelSpec[];
  onPromoted: (slug: string) => Promise<void>;
  onClose: () => void;
}

export function PromoteAutopilotModal({ project, models, onPromoted, onClose }: PromoteAutopilotModalProps) {
  const [repo, setRepo] = useState(project?.remote_repo || "");
  const [name, setName] = useState(project?.name || "");
  const [branch, setBranch] = useState(project?.branch || "main");
  const [model, setModel] = useState(models[0]?.id || "gemini-2.5-pro");
  useEffect(() => {
    if (models.length > 0 && !models.some((m) => m.id === model)) {
      setModel(models[0].id);
    }
  }, [models, model]);
  const [mission, setMission] = useState(
    "Keep CI green, resolve review feedback on Draft PRs, and ship small high-leverage improvements daily."
  );
  const [maxRunUsd, setMaxRunUsd] = useState(1.5);
  const [maxDailyUsd, setMaxDailyUsd] = useState(5.0);
  const [maxMonthlyUsd, setMaxMonthlyUsd] = useState(60.0);
  const [prFeedback, setPrFeedback] = useState(true);
  const [dailyCycle, setDailyCycle] = useState(true);
  const [prePrGate, setPrePrGate] = useState(true);
  const [githubToken, setGithubToken] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");

  async function submit() {
    if (!repo.trim()) {
      setError("GitHub repository (`owner/repo`) is required.");
      return;
    }
    setSubmitting(true);
    setError("");
    try {
      const agent = await api.autopilotPromote({
        repo: repo.trim(),
        name: name.trim(),
        default_branch: branch.trim() || "main",
        model,
        mission: mission.trim(),
        max_run_usd: maxRunUsd,
        max_daily_usd: maxDailyUsd,
        max_monthly_usd: maxMonthlyUsd,
        pr_feedback_sensor: prFeedback,
        daily_cycle: dailyCycle,
        pre_pr_guardrail: prePrGate,
        github_token: githubToken.trim(),
      });
      await onPromoted(agent.slug);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed promoting repository");
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-card">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline" }}>
          <div>
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "var(--accent-pine)", fontWeight: 600 }}>
              FOUNDER AUTOPILOT · 24/7 UNATTENDED AI CEO
            </div>
            <h2 style={{ margin: "4px 0 0", fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 28 }}>
              Promote repository to Cloud
            </h2>
          </div>
          <button type="button" className="ghost-btn" onClick={onClose}>
            Close
          </button>
        </div>

        <p style={{ margin: 0, fontSize: 14, color: "var(--ink-muted)", lineHeight: 1.52 }}>
          Run the exact same minimal One Fucking Cheap Harness unattended in the cloud while your laptop is closed: watching CI
          every 15 minutes, compounding memory, gating every diff with Pre-PR guardrails, and opening Draft PRs you
          review right here.
        </p>

        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1.4fr) minmax(0, 1fr)", gap: 12 }}>
          <label className="field-label">
            <span>GitHub Repository (owner/repo)</span>
            <input
              className="field-input"
              value={repo}
              onChange={(e) => setRepo(e.target.value)}
              placeholder="acme/web-app"
            />
          </label>
          <label className="field-label">
            <span>Agent Display Name</span>
            <input
              className="field-input"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="Acme Web CEO"
            />
          </label>
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1.4fr)", gap: 12 }}>
          <label className="field-label">
            <span>Base Branch</span>
            <input className="field-input" value={branch} onChange={(e) => setBranch(e.target.value)} placeholder="main" />
          </label>
          <div className="field-label">
            <span>Autonomous Model</span>
            <FlatSelect
              variant="field"
              direction="down"
              minMenuWidth={240}
              value={model}
              options={models.map((m) => ({ value: m.id, label: m.label, meta: m.provider }))}
              onChange={setModel}
            />
          </div>
        </div>

        <label className="field-label">
          <span>Mission &amp; Focus</span>
          <input
            className="field-input"
            style={{ fontFamily: "var(--font-sans)" }}
            value={mission}
            onChange={(e) => setMission(e.target.value)}
          />
        </label>

        <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", gap: 12 }}>
          <label className="field-label">
            <span>Per-Run Cap ($)</span>
            <input
              type="number"
              step="0.25"
              className="field-input"
              value={maxRunUsd}
              onChange={(e) => setMaxRunUsd(Number(e.target.value))}
            />
          </label>
          <label className="field-label">
            <span>Daily Cap ($)</span>
            <input
              type="number"
              step="0.50"
              className="field-input"
              value={maxDailyUsd}
              onChange={(e) => setMaxDailyUsd(Number(e.target.value))}
            />
          </label>
          <label className="field-label">
            <span>Monthly Cap ($)</span>
            <input
              type="number"
              step="5"
              className="field-input"
              value={maxMonthlyUsd}
              onChange={(e) => setMaxMonthlyUsd(Number(e.target.value))}
            />
          </label>
        </div>

        <label className="field-label">
          <span>GitHub PAT (optional: stored in GCP Secret Manager for Draft PR diffs &amp; reviews)</span>
          <input
            type="password"
            className="field-input"
            value={githubToken}
            onChange={(e) => setGithubToken(e.target.value)}
            placeholder="github_pat_…"
          />
        </label>

        <div style={{ display: "flex", flexDirection: "column", gap: 6, borderTop: "1px solid var(--border-secondary)", paddingTop: 10 }}>
          <label style={{ display: "flex", justifyContent: "space-between", fontSize: 13.5 }}>
            <span>15-min zero-LLM PR CI-fix &amp; review sensor</span>
            <input type="checkbox" checked={prFeedback} onChange={(e) => setPrFeedback(e.target.checked)} />
          </label>
          <label style={{ display: "flex", justifyContent: "space-between", fontSize: 13.5 }}>
            <span>Daily unattended maintenance &amp; growth cycle (05:00 UTC)</span>
            <input type="checkbox" checked={dailyCycle} onChange={(e) => setDailyCycle(e.target.checked)} />
          </label>
          <label style={{ display: "flex", justifyContent: "space-between", fontSize: 13.5 }}>
            <span>Fail-closed Pre-PR guardrail &amp; Draft PR only</span>
            <input type="checkbox" checked={prePrGate} onChange={(e) => setPrePrGate(e.target.checked)} />
          </label>
        </div>

        {error && <div style={{ color: "var(--accent-error)", fontSize: 13.5 }}>{error}</div>}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 10, paddingTop: 4 }}>
          <button type="button" className="ghost-btn" onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="send-btn" disabled={submitting} onClick={submit}>
            {submitting ? "Promoting…" : "Promote to 24/7 Autopilot →"}
          </button>
        </div>
      </div>
    </div>
  );
}
