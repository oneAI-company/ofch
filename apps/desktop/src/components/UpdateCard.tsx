import { useEffect, useMemo, useRef } from "react";
import type { Updater } from "../hooks/useUpdater";

const COLS = 46;
const ROWS = 7;
const GAP = 8;
const IDLE_WAVE_SPEED = 1.15;
const BUSY_WAVE_SPEED = 2.4;

function waveCrest(col: number, phase: number): number {
  return ROWS / 2 + Math.sin(col * 0.24 - phase) * 1.7 + Math.sin(col * 0.61 + 1 - phase * 1.45) * 0.7;
}

function dotRadius(row: number, crest: number): number {
  return Math.max(0.7, 3.5 - Math.abs(row + 0.5 - crest) * 0.95);
}

/** Halftone wave in the accent colour. Flows continuously and fills left to right while downloading. */
function HalftoneMeter({ progress, busy, animate }: { progress: number | null; busy: boolean; animate: boolean }) {
  const svgRef = useRef<SVGSVGElement | null>(null);
  const phaseRef = useRef(0);
  const speedRef = useRef(busy ? BUSY_WAVE_SPEED : IDLE_WAVE_SPEED);
  speedRef.current = busy ? BUSY_WAVE_SPEED : IDLE_WAVE_SPEED;

  const dots = useMemo(() => {
    const out: { x: number; y: number; r: number; col: number }[] = [];
    for (let col = 0; col < COLS; col++) {
      const crest = waveCrest(col, 0);
      for (let row = 0; row < ROWS; row++) {
        out.push({ x: col * GAP + GAP / 2, y: row * GAP + GAP / 2, r: dotRadius(row, crest), col });
      }
    }
    return out;
  }, []);

  useEffect(() => {
    const svg = svgRef.current;
    if (!svg || !animate) return;

    const circles = Array.from(svg.querySelectorAll("circle"));
    if (circles.length !== COLS * ROWS) return;

    const motionQuery = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    let rafId = 0;
    let currentSpeed = speedRef.current;
    let last = 0;

    const applyWave = (p: number) => {
      let idx = 0;
      for (let col = 0; col < COLS; col++) {
        const crest = waveCrest(col, p);
        for (let row = 0; row < ROWS; row++) {
          const el = circles[idx++];
          const r = dotRadius(row, crest);
          if (el.r?.baseVal) {
            el.r.baseVal.value = r;
          } else {
            el.setAttribute("r", r.toFixed(2));
          }
        }
      }
    };

    const stop = () => {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
    };

    const frame = (now: number) => {
      const dt = last ? Math.min(0.05, (now - last) / 1000) : 0;
      last = now;
      currentSpeed += (speedRef.current - currentSpeed) * Math.min(1, dt * 6);
      phaseRef.current += dt * currentSpeed;
      applyWave(phaseRef.current);
      rafId = requestAnimationFrame(frame);
    };

    const sync = () => {
      if (motionQuery?.matches) {
        stop();
        phaseRef.current = 0;
        applyWave(0);
        return;
      }
      if (document.hidden) {
        stop();
        return;
      }
      if (!rafId) {
        last = 0;
        rafId = requestAnimationFrame(frame);
      }
    };

    sync();
    document.addEventListener("visibilitychange", sync);
    motionQuery?.addEventListener?.("change", sync);

    return () => {
      stop();
      document.removeEventListener("visibilitychange", sync);
      motionQuery?.removeEventListener?.("change", sync);
    };
  }, [animate]);

  const filled = progress === null ? 0 : progress * COLS;
  return (
    <svg
      ref={svgRef}
      className={`update-meter ${busy ? "is-busy" : ""} ${busy && progress === null ? "is-waiting" : ""}`}
      viewBox={`0 0 ${COLS * GAP} ${ROWS * GAP}`}
      aria-hidden="true"
    >
      {dots.map((d, i) => (
        <circle
          key={i}
          cx={d.x}
          cy={d.y}
          r={d.r}
          className={!busy || d.col < filled ? "is-on" : ""}
          style={{ animationDelay: `${d.col * 38}ms` }}
        />
      ))}
    </svg>
  );
}

/** Release notes are plain text from the feed: one short line per change. */
function noteLines(notes: string): string[] {
  return notes
    .split("\n")
    .map((line) => line.replace(/^\s*(?:[-*•]|#+)\s+/, "").replace(/[*`]/g, "").trim())
    .filter(Boolean)
    .slice(0, 4);
}

export function UpdateCard({ updater, runningTasks }: { updater: Updater; runningTasks: number }) {
  const { phase, info, progress, visible } = updater;
  if (!visible || !info) return null;

  const downloading = phase === "downloading";
  const percent = progress === null ? null : Math.round(progress * 100);
  const tasks = runningTasks === 1 ? "1 task is" : `${runningTasks} tasks are`;
  const notes = noteLines(info.notes);

  let title = `Version ${info.version} is here`;
  let detail = "";
  if (downloading) {
    title = percent === 100 ? "Installing the update…" : "Downloading the update…";
    detail = "You can keep working.";
  } else if (phase === "ready") {
    title = "Restart to finish the update";
    detail = runningTasks > 0 ? `${tasks} still running. Restarting now stops ${runningTasks === 1 ? "it" : "them"}.` : "";
  } else if (phase === "failed") {
    title = "The update didn't install";
    detail = `Nothing has changed. You're still on version ${info.current_version}.`;
  }

  return (
    <section className="update-card" role="status" aria-label="App update">
      <HalftoneMeter progress={progress} busy={downloading} animate={phase !== "failed"} />
      <div className="update-body">
        <div className="update-eyebrow">
          <span>
            {info.current_version} → {info.version}
          </span>
          {downloading && percent !== null && <span>{percent}%</span>}
        </div>
        <h2 className="update-title">{title}</h2>
        {detail && <p className="update-detail">{detail}</p>}
        {phase === "available" && notes.length > 0 && (
          <ul className="update-notes">
            {notes.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        )}
        {!downloading && (
          <div className="update-actions">
            <button type="button" className="send-btn" onClick={() => void (phase === "ready" ? updater.restart() : updater.install())}>
              {phase === "ready" ? "Restart now" : phase === "failed" ? "Try again" : "Update and restart"}
            </button>
            <button type="button" className="ghost-btn" onClick={updater.later}>
              Later
            </button>
          </div>
        )}
      </div>
    </section>
  );
}

/** Settings row: current version, manual check and the automatic switch. */
export function UpdateSettings({ updater }: { updater: Updater }) {
  const { phase, info, appVersion, automatic } = updater;
  if (!appVersion) return null;
  const status =
    phase === "checking"
      ? "Checking…"
      : phase === "current"
        ? "You have the newest version."
        : phase === "unreachable"
          ? "Couldn't check right now. Try again later."
          : phase === "downloading"
            ? "Downloading the update…"
            : phase === "ready"
              ? "Restart to finish the update."
              : info
                ? `Version ${info.version} is available.`
                : "Checks oneai.company at launch and every hour.";
  const hasUpdate = phase === "available" || phase === "failed";
  return (
    <div className="update-settings">
      <div style={{ minWidth: 0 }}>
        <div style={{ fontSize: 13.5, fontWeight: 500 }}>Version {appVersion}</div>
        <div role="status" style={{ fontSize: 12, color: "var(--ink-muted)", marginTop: 2 }}>
          {status}
        </div>
      </div>
      <div style={{ display: "flex", alignItems: "center", gap: 18, flexShrink: 0 }}>
        <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13 }}>
          <input type="checkbox" checked={automatic} onChange={(e) => updater.setAutomatic(e.target.checked)} />
          Automatic
        </label>
        <button
          type="button"
          className="ghost-btn"
          disabled={phase === "checking" || phase === "downloading"}
          onClick={() => void (phase === "ready" ? updater.restart() : hasUpdate ? updater.install() : updater.checkNow())}
        >
          {phase === "ready" ? "Restart now" : hasUpdate ? "Update and restart" : "Check now"}
        </button>
      </div>
    </div>
  );
}
