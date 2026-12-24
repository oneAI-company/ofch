import type { Project, Thread } from "./types";

const STARTUP_CACHE_KEY = "ofch.startup_shell.v1";

export interface StartupShellCache {
  projects: Project[];
  threads: Thread[];
  activeThreadId: string | null;
  todaySpend: number;
  dailyCap: number;
}

function sanitizeProject(p: Project): Project {
  return {
    id: p.id,
    name: p.name,
    path: p.path,
    is_git: Boolean(p.is_git),
    branch: p.branch || "",
    remote_ref: p.remote_ref || "",
    remote_date: p.remote_date || "",
    ahead: p.ahead || 0,
    behind: p.behind || 0,
    readonly_folders: Array.isArray(p.readonly_folders) ? p.readonly_folders : [],
    last_model: p.last_model,
    last_effort: p.last_effort,
    last_workspace_mode: p.last_workspace_mode,
  };
}

function sanitizeThread(t: Thread): Thread {
  return {
    id: t.id,
    project_id: t.project_id,
    project_name: t.project_name,
    title: t.title,
    workspace_path: t.workspace_path,
    repo_path: t.repo_path,
    workspace_mode: t.workspace_mode,
    branch: t.branch || "",
    base_sha: t.base_sha,
    model: t.model,
    effort: t.effort,
    max_cost_usd: t.max_cost_usd,
    // Never show a stale "running" pulse before live backend state confirms it
    status: t.status === "running" ? "idle" : t.status,
    turns: t.turns || 0,
    turn1_tokens: t.turn1_tokens || 0,
    ctx_tokens: t.ctx_tokens || 0,
    cache_pct: t.cache_pct || 0,
    cost_usd: t.cost_usd || 0,
    skills_loaded: Array.isArray(t.skills_loaded) ? t.skills_loaded : [],
    pinned: Boolean(t.pinned),
    archived: Boolean(t.archived),
    pr_url: t.pr_url || "",
    created_at: t.created_at,
    updated_at: t.updated_at,
  };
}

export function readStartupCache(): StartupShellCache | null {
  try {
    const raw = window.localStorage.getItem(STARTUP_CACHE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<StartupShellCache>;
    if (!parsed || !Array.isArray(parsed.projects) || !Array.isArray(parsed.threads)) {
      return null;
    }
    return {
      projects: parsed.projects.filter((p): p is Project => Boolean(p && typeof p.id === "string" && typeof p.name === "string")),
      threads: parsed.threads.filter((t): t is Thread => Boolean(t && typeof t.id === "string" && typeof t.project_id === "string")),
      activeThreadId: typeof parsed.activeThreadId === "string" ? parsed.activeThreadId : null,
      todaySpend: typeof parsed.todaySpend === "number" && Number.isFinite(parsed.todaySpend) ? parsed.todaySpend : 0,
      dailyCap: typeof parsed.dailyCap === "number" && Number.isFinite(parsed.dailyCap) ? parsed.dailyCap : 0,
    };
  } catch {
    return null;
  }
}

export function writeStartupCache(data: StartupShellCache): void {
  try {
    const payload: StartupShellCache = {
      projects: data.projects.map(sanitizeProject),
      threads: data.threads.map(sanitizeThread),
      activeThreadId: data.activeThreadId,
      todaySpend: data.todaySpend,
      dailyCap: data.dailyCap,
    };
    window.localStorage.setItem(STARTUP_CACHE_KEY, JSON.stringify(payload));
  } catch {
    /* ignore quota or restricted storage errors */
  }
}
