import type { ArtifactMeta, SkillItem, Thread } from "./types";

export interface ThreadCacheEntry {
  thread: Thread;
  artifacts: ArtifactMeta[];
  compact: boolean;
  includeThoughts: boolean;
  fetchedAt: number;
}

const DEFAULT_MAX_THREADS = 30;

export class ThreadLruCache {
  private map = new Map<string, ThreadCacheEntry>();
  private readonly maxEntries: number;

  constructor(maxEntries = DEFAULT_MAX_THREADS) {
    this.maxEntries = maxEntries;
  }

  get(threadId: string): ThreadCacheEntry | undefined {
    const hit = this.map.get(threadId);
    if (!hit) return undefined;
    // Refresh LRU order
    this.map.delete(threadId);
    this.map.set(threadId, hit);
    return hit;
  }

  has(threadId: string): boolean {
    return this.map.has(threadId);
  }

  set(threadId: string, entry: ThreadCacheEntry): void {
    this.map.delete(threadId);
    this.map.set(threadId, entry);
    if (this.map.size > this.maxEntries) {
      const oldest = this.map.keys().next().value;
      if (oldest !== undefined) this.map.delete(oldest);
    }
  }

  patchThread(threadId: string, updater: (prev: Thread) => Thread): void {
    const hit = this.map.get(threadId);
    if (!hit) return;
    this.map.set(threadId, { ...hit, thread: updater(hit.thread) });
  }

  setArtifacts(threadId: string, artifacts: ArtifactMeta[]): void {
    const hit = this.map.get(threadId);
    if (!hit) return;
    this.map.set(threadId, { ...hit, artifacts });
  }

  invalidate(threadId: string): void {
    this.map.delete(threadId);
  }

  clear(): void {
    this.map.clear();
  }
}

/**
 * Lightweight structural signature used by background stale-while-revalidate
 * so an unchanged thread doesn't trigger a redundant React re-render.
 */
export function threadRenderSignature(thread: Thread, artifacts: ArtifactMeta[]): string {
  const hist = thread.history;
  const last = hist && hist.length > 0 ? hist[hist.length - 1] : null;
  const lastSig = last
    ? `${last.kind}:${last.turn ?? ""}:${last.text?.length ?? 0}:${last.tools?.length ?? 0}:${last.artifacts?.length ?? 0}:${last.thoughts?.length ?? 0}:${last.invoked_skills?.length ?? 0}`
    : "";
  const stepsSig = (thread.steps || []).map((s) => `${s.status}:${s.title}`).join("|");
  const timersSig = (thread.timers || []).map((t) => `${t.id}:${t.status}:${t.runs}:${t.last_check_at_ms}`).join("|");
  const artSig = artifacts.map((a) => `${a.name}:${a.current_version}:${a.updated_at}`).join("|");
  const extraSig = (thread.extra_folders || []).map((f) => `${f.path}:${f.access}:${f.branch || ""}`).join("|");
  const roSig = (thread.project_readonly_folders || []).join("|");
  const shellSig = (thread.pending_shell_events || []).map((e) => `${e.ts}:${e.exit_code}`).join("|");
  const skillsSig = (thread.skills_loaded || []).join(",");

  return [
    thread.id,
    thread.updated_at || "",
    thread.status,
    thread.running_client || "",
    thread.turns,
    thread.title,
    thread.model,
    thread.effort,
    thread.workspace_mode,
    thread.branch || "",
    thread.pinned ? "1" : "0",
    thread.archived ? "1" : "0",
    thread.pr_url || "",
    thread.ctx_tokens,
    thread.cache_pct,
    thread.cost_usd,
    thread.max_cost_usd,
    thread.history_compact ? "c" : "f",
    hist ? hist.length : -1,
    lastSig,
    stepsSig,
    (thread.queued_prompts || []).join("\x1f"),
    thread.pending_approval?.id || "",
    shellSig,
    timersSig,
    extraSig,
    roSig,
    skillsSig,
    artSig,
  ].join("\x1e");
}

export function applyLoadedSkills(baseSkills: SkillItem[], loadedNames?: string[]): SkillItem[] {
  const loadedSet = new Set(loadedNames || []);
  return baseSkills.map((s) => (s.loaded === loadedSet.has(s.name) ? s : { ...s, loaded: loadedSet.has(s.name) }));
}
