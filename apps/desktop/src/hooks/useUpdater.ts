import { useCallback, useEffect, useRef, useState } from "react";
import { isTauri } from "../lib/api";
import { createUpdateSchedule, FIRST_CHECK_MS, TICK_MS } from "../lib/updateTiming";

export interface UpdateInfo {
  version: string;
  current_version: string;
  notes: string;
}

export type UpdatePhase =
  | "idle"
  | "checking"
  | "current"
  | "unreachable"
  | "available"
  | "downloading"
  | "ready"
  | "failed";

export interface Updater {
  phase: UpdatePhase;
  info: UpdateInfo | null;
  /** 0 to 1, or null while the download size is unknown. */
  progress: number | null;
  appVersion: string;
  automatic: boolean;
  /** Whether the card should be on screen. */
  visible: boolean;
  setAutomatic: (on: boolean) => void;
  checkNow: () => Promise<boolean>;
  install: () => Promise<void>;
  restart: () => Promise<void>;
  later: () => void;
}

const DAY_MS = 24 * 60 * 60 * 1000;
const AUTO_KEY = "oneai.updates.automatic";
const SNOOZE_KEY = "oneai.updates.snooze";

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

function isSnoozed(version: string): boolean {
  try {
    const saved = JSON.parse(localStorage.getItem(SNOOZE_KEY) || "null");
    return saved?.version === version && Date.now() < Number(saved.until);
  } catch {
    return false;
  }
}

/**
 * Looks for a new version shortly after launch and every hour, also after the Mac was asleep, and installs it when asked.
 * `runningTasks` decides whether an installed update may restart the app right away.
 */
export function useUpdater(runningTasks: number): Updater {
  const [phase, setPhase] = useState<UpdatePhase>("idle");
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [visible, setVisible] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [automatic, setAutomaticState] = useState(() => localStorage.getItem(AUTO_KEY) !== "off");

  const phaseRef = useRef(phase);
  phaseRef.current = phase;
  const runningRef = useRef(runningTasks);
  runningRef.current = runningTasks;

  /** False if the feed could not be read. */
  const check = useCallback(async (manual: boolean): Promise<boolean> => {
    if (!isTauri() || ["checking", "downloading", "ready"].includes(phaseRef.current)) return true;
    const before = phaseRef.current;
    if (manual) setPhase("checking");
    try {
      const found = await call<UpdateInfo | null>("check_for_update");
      if (["downloading", "ready"].includes(phaseRef.current)) return true;
      setInfo(found);
      setPhase(found ? "available" : "current");
      setVisible(Boolean(found) && (manual || !isSnoozed(found!.version)));
      return true;
    } catch {
      // A background check that fails (offline, feed down) is not worth interrupting anyone for.
      setPhase(manual ? "unreachable" : before);
      return false;
    }
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    void import("@tauri-apps/api/app").then(({ getVersion }) => getVersion().then(setAppVersion)).catch(() => {});
  }, []);

  useEffect(() => {
    if (!automatic || (import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV) return;
    const schedule = createUpdateSchedule(() => check(false));
    const runIfDue = () => void schedule();
    const first = window.setTimeout(runIfDue, FIRST_CHECK_MS + 100);
    const ticks = window.setInterval(runIfDue, TICK_MS);
    // Timers slow down or stop while the window is hidden
    window.addEventListener("focus", runIfDue);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(ticks);
      window.removeEventListener("focus", runIfDue);
    };
  }, [automatic, check]);

  const restart = useCallback(() => call<void>("restart_app"), []);

  const install = useCallback(async () => {
    if (phaseRef.current === "downloading") return;
    setPhase("downloading");
    setProgress(null);
    setVisible(true);
    try {
      const { Channel } = await import("@tauri-apps/api/core");
      const onProgress = new Channel<{ downloaded: number; total: number | null }>();
      onProgress.onmessage = ({ downloaded, total }) => setProgress(total ? Math.min(1, downloaded / total) : null);
      await call<void>("install_update", { onProgress });
    } catch (err) {
      console.error("Update failed:", err);
      setPhase("failed");
      return;
    }
    setProgress(1);
    setPhase("ready");
    if (runningRef.current === 0) await restart();
  }, [restart]);

  const later = useCallback(() => {
    setVisible(false);
    if (info) localStorage.setItem(SNOOZE_KEY, JSON.stringify({ version: info.version, until: Date.now() + DAY_MS }));
  }, [info]);

  const setAutomatic = useCallback((on: boolean) => {
    localStorage.setItem(AUTO_KEY, on ? "on" : "off");
    setAutomaticState(on);
  }, []);

  return {
    phase,
    info,
    progress,
    appVersion,
    automatic,
    visible,
    setAutomatic,
    checkNow: useCallback(() => check(true), [check]),
    install,
    restart,
    later,
  };
}
