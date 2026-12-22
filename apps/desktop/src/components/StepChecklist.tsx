import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, X } from "lucide-react";
import type { PlanStep } from "../lib/types";

interface StepChecklistProps {
  steps: PlanStep[];
  isRunning: boolean;
  onClear?: () => void;
}

function StepIcon({ status, isRunning }: { status: string; isRunning: boolean }) {
  if (status === "done") {
    return (
      <svg className="step-icon is-done" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
        <circle cx="8" cy="8" r="6.75" fill="currentColor" />
        <path
          d="M5.1 8.2L7.1 10.2L11.1 6.1"
          fill="none"
          stroke="var(--bg-white)"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (status === "in_progress") {
    return (
      <svg
        className={`step-icon is-active ${isRunning ? "is-spin" : ""}`}
        viewBox="0 0 16 16"
        width="15"
        height="15"
        aria-hidden="true"
      >
        <circle cx="8" cy="8" r="6.25" fill="none" stroke="var(--border-primary)" strokeWidth="1.5" />
        <path
          d="M8 1.75 A6.25 6.25 0 0 1 14.25 8"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
        />
      </svg>
    );
  }
  if (status === "failed") {
    return (
      <svg className="step-icon is-failed" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
        <circle cx="8" cy="8" r="6.75" fill="currentColor" />
        <path
          d="M5.6 5.6L10.4 10.4M10.4 5.6L5.6 10.4"
          fill="none"
          stroke="var(--bg-white)"
          strokeWidth="1.6"
          strokeLinecap="round"
        />
      </svg>
    );
  }
  if (status === "skipped") {
    return (
      <svg className="step-icon is-skipped" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
        <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.3" />
        <line x1="5.2" y1="8" x2="10.8" y2="8" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
      </svg>
    );
  }
  // pending (crisp dashed ring)
  return (
    <svg className="step-icon is-pending" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
      <circle
        cx="8"
        cy="8"
        r="6.25"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeDasharray="2.4 2.2"
      />
    </svg>
  );
}

export function StepChecklist({ steps, isRunning, onClear }: StepChecklistProps) {
  const [collapsed, setCollapsed] = useState(false);

  const hasSteps = Boolean(steps && steps.length > 0);
  const doneCount = hasSteps ? steps.filter((s) => s.status === "done" || s.status === "skipped").length : 0;
  const allDone = hasSteps && doneCount === steps.length && !steps.some((s) => s.status === "failed");

  const onClearRef = useRef(onClear);
  onClearRef.current = onClear;

  // Auto-dismiss completed checklists shortly after a run finishes so they never camp above the composer.
  useEffect(() => {
    if (!hasSteps || isRunning || !allDone || !onClearRef.current) return;
    const t = window.setTimeout(() => {
      onClearRef.current?.();
    }, 2200);
    return () => window.clearTimeout(t);
  }, [hasSteps, isRunning, allDone]);

  if (!hasSteps) return null;

  const activeStep = steps.find((s) => s.status === "in_progress") || steps.find((s) => s.status === "pending");

  return (
    <section className={`step-checklist ${collapsed ? "is-collapsed" : ""}`} aria-label="Task progress">
      <div className="step-checklist-head">
        <button
          type="button"
          className="step-checklist-toggle"
          onClick={() => setCollapsed((v) => !v)}
          title={collapsed ? "Expand task steps" : "Collapse task steps"}
        >
          {collapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
          <span className="step-checklist-label">Steps</span>
          <span className={`step-checklist-count ${allDone ? "is-done" : ""}`}>
            {doneCount}/{steps.length}
          </span>
          {collapsed && activeStep && (
            <span className="step-checklist-preview">· {activeStep.title}</span>
          )}
          {collapsed && !activeStep && allDone && (
            <span className="step-checklist-preview">· Complete</span>
          )}
        </button>

        {onClear && (
          <button
            type="button"
            className="step-checklist-clear"
            onClick={onClear}
            title="Dismiss checklist"
            aria-label="Dismiss checklist"
          >
            <X size={13} />
          </button>
        )}
      </div>

      {!collapsed && (
        <ul className="step-checklist-list">
          {steps.map((step, idx) => (
            <li key={`${idx}-${step.title}`} className={`step-row is-${step.status}`}>
              <StepIcon status={step.status} isRunning={isRunning} />
              <span className="step-title">{step.title}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
