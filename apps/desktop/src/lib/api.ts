import type {
  ArtifactDetail,
  ArtifactMeta,
  AutopilotAgent,
  AutopilotPr,
  BootstrapPayload,
  BrowserStatusPayload,
  CloudStatus,
  CustomTheme,
  DeskSettings,
  DiffPayload,
  KeybindingRule,
  McpAppCatalogItem,
  McpAppPrepared,
  McpAppView,
  McpServer,
  ModelSpec,
  OpenVsxExtension,
  Project,
  ProjectConfigResponse,
  ProjectScript,
  RemoteDevice,
  RemotePairCode,
  RemoteStatus,
  SessionSearchMatch,
  SiblingSuggestion,
  SkillItem,
  Thread,
  ThreadFolderSuggestions,
  ThreadTimer,
  TranscriptEntry,
  UploadedAttachment,
} from "./types";

let _daemonUrl = "http://127.0.0.1:4110";
let _ipcToken = "";
let _ipcConfigPromise: Promise<{ url: string; token: string }> | null = null;

export async function ensureIpcToken(): Promise<string> {
  const cfg = await ensureIpcConfig();
  return cfg.token;
}

export async function ensureIpcConfig(): Promise<{ url: string; token: string }> {
  if (_ipcToken) return { url: _daemonUrl, token: _ipcToken };
  if (_ipcConfigPromise) return _ipcConfigPromise;
  _ipcConfigPromise = (async () => {
    if (isTauri()) {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const cfg = await invoke<{ url: string; token: string }>("get_ipc_config");
        if (cfg?.url) _daemonUrl = cfg.url.replace(/\/$/, "");
        if (cfg?.token) _ipcToken = cfg.token;
      } catch {
        /* ignore if invoked before bridge ready */
      }
    } else {
      const env = (import.meta as unknown as { env?: Record<string, string> }).env || {};
      if (env.VITE_ONEAI_DAEMON_URL) _daemonUrl = env.VITE_ONEAI_DAEMON_URL.replace(/\/$/, "");
      if (env.VITE_ONEAI_IPC_TOKEN) _ipcToken = env.VITE_ONEAI_IPC_TOKEN;
    }
    return { url: _daemonUrl, token: _ipcToken };
  })();
  const res = await _ipcConfigPromise;
  if (!res.token) _ipcConfigPromise = null;
  return res;
}

export function getCachedIpcToken(): string {
  return _ipcToken;
}

async function req<T>(path: string, init?: RequestInit): Promise<T> {
  const { url, token } = await ensureIpcConfig();
  const headers: Record<string, string> = {
    ...(init?.body !== undefined ? { "Content-Type": "application/json" } : {}),
    ...(token ? { "X-OneAI-IPC-Token": token } : {}),
    ...((init?.headers as Record<string, string>) || {}),
  };
  const res = await fetch(`${url}${path}`, {
    ...init,
    headers,
  });
  if (!res.ok) {
    const body = await res.text();
    let msg = body;
    try {
      const parsed = JSON.parse(body);
      msg = parsed.detail || body;
    } catch {
      /* keep raw */
    }
    throw new Error(msg || `HTTP ${res.status}`);
  }
  return res.json() as Promise<T>;
}

export const api = {
  health: () => req<{ ok: boolean; today_spend_usd: number; cost_caps_enabled?: boolean; daily_cost_cap_usd: number }>("/api/health"),
  bootstrap: (threadId?: string | null) =>
    req<BootstrapPayload>(
      threadId ? `/api/bootstrap?thread_id=${encodeURIComponent(threadId)}` : "/api/bootstrap",
    ),
  models: () => req<ModelSpec[]>("/api/models"),
  getSettings: () => req<DeskSettings>("/api/settings"),
  patchSettings: (patch: Partial<DeskSettings>) =>
    req<DeskSettings>("/api/settings", { method: "PATCH", body: JSON.stringify(patch) }),
  reloadThemes: () => req<DeskSettings>("/api/themes/reload", { method: "POST" }),
  themeBackgroundBlobUrl: async (themeId: string): Promise<string | null> => {
    const { url, token } = await ensureIpcConfig();
    try {
      const res = await fetch(`${url}/api/themes/background/${encodeURIComponent(themeId)}`, {
        headers: token ? { "X-OneAI-IPC-Token": token } : {},
      });
      if (!res.ok) return null;
      const blob = await res.blob();
      return URL.createObjectURL(blob);
    } catch {
      return null;
    }
  },
  searchOpenVsx: (q: string, sort = "downloadCount") =>
    req<{ extensions: OpenVsxExtension[] }>(
      `/api/themes/openvsx/search?q=${encodeURIComponent(q)}&sort=${encodeURIComponent(sort)}`,
    ),
  installOpenVsx: (body: { namespace: string; name: string; version?: string; activate?: boolean }) =>
    req<{ installed: CustomTheme[]; settings: DeskSettings }>("/api/themes/openvsx/install", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  importVsCodeTheme: (body: { raw: string; name?: string; activate?: boolean }) =>
    req<{ theme: CustomTheme; settings: DeskSettings }>("/api/themes/import-vscode", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  installedFonts: () => req<{ families: string[] }>("/api/fonts/installed"),
  getKeybindings: () => req<{ path: string; rules: KeybindingRule[] }>("/api/keybindings"),
  putKeybindings: (rules: KeybindingRule[]) =>
    req<{ path: string; rules: KeybindingRule[] }>("/api/keybindings", {
      method: "PUT",
      body: JSON.stringify({ rules }),
    }),
  getProjectConfig: (projectId: string) =>
    req<ProjectConfigResponse>(`/api/projects/${encodeURIComponent(projectId)}/config`),
  approveProjectConfig: (projectId: string, approve: boolean) =>
    req<{ ok: boolean; approved: boolean; sha256?: string }>(
      `/api/projects/${encodeURIComponent(projectId)}/config/approve`,
      { method: "POST", body: JSON.stringify({ approve }) },
    ),
  runProjectScript: (threadId: string, scriptId: string, approve = false) =>
    req<{ ok: boolean; exit_code: number; output: string; preview_url?: string | null; script: ProjectScript }>(
      `/api/threads/${encodeURIComponent(threadId)}/scripts/${encodeURIComponent(scriptId)}/run`,
      { method: "POST", body: JSON.stringify({ approve }) },
    ),

  listProjects: (opts?: { cached?: boolean }) =>
    req<Project[]>(opts?.cached ? "/api/projects?cached=1" : "/api/projects"),
  addProject: (path: string, name?: string) =>
    req<Project>("/api/projects", { method: "POST", body: JSON.stringify({ path, name }) }),
  deleteProject: (id: string) => req<{ ok: boolean; removed_threads?: number }>(`/api/projects/${id}`, { method: "DELETE" }),
  addReadonlyFolder: (projectId: string, path: string) =>
    req<Project>(`/api/projects/${projectId}/readonly-folders`, { method: "POST", body: JSON.stringify({ path }) }),
  removeReadonlyFolder: (projectId: string, path: string) =>
    req<Project>(`/api/projects/${projectId}/readonly-folders`, { method: "DELETE", body: JSON.stringify({ path }) }),
  getSiblingSuggestions: (projectId: string) =>
    req<{ suggestions: SiblingSuggestion[] }>(`/api/projects/${projectId}/sibling-suggestions`),

  listThreads: () => req<Thread[]>("/api/threads"),
  searchSessions: (
    q: string,
    opts?: { threadId?: string; activeThreadId?: string; limit?: number },
  ) => {
    const params = new URLSearchParams({ q });
    if (opts?.threadId) params.set("thread_id", opts.threadId);
    if (opts?.activeThreadId) params.set("active_thread_id", opts.activeThreadId);
    if (opts?.limit) params.set("limit", String(opts.limit));
    return req<{ query: string; matches: SessionSearchMatch[] }>(`/api/search?${params.toString()}`);
  },
  createThread: (body: { project_id: string; title?: string; workspace_mode?: string; model?: string; effort?: string }) =>
    req<Thread>("/api/threads", { method: "POST", body: JSON.stringify(body) }),
  getThread: (
    id: string,
    opts?: { compact?: boolean; includeThoughts?: boolean; includeArtifacts?: boolean },
  ) => {
    const params = new URLSearchParams();
    if (opts?.compact) params.set("compact", "true");
    if (opts?.includeThoughts === false) params.set("include_thoughts", "false");
    if (opts?.includeArtifacts) params.set("include_artifacts", "true");
    const qs = params.toString();
    return req<Thread>(qs ? `/api/threads/${id}?${qs}` : `/api/threads/${id}`);
  },
  patchThread: (id: string, body: Partial<Thread>) =>
    req<Thread>(`/api/threads/${id}`, { method: "PATCH", body: JSON.stringify(body) }),
  deleteThread: (id: string) => req<{ ok: boolean }>(`/api/threads/${id}`, { method: "DELETE" }),
  addThreadFolder: (
    threadId: string,
    body: { path: string; access?: "ro" | "rw"; workspace_mode?: "local" | "worktree" },
  ) => req<Thread>(`/api/threads/${threadId}/folders`, { method: "POST", body: JSON.stringify(body) }),
  patchThreadFolder: (
    threadId: string,
    body: { path: string; access?: "ro" | "rw"; workspace_mode?: "local" | "worktree" },
  ) => req<Thread>(`/api/threads/${threadId}/folders`, { method: "PATCH", body: JSON.stringify(body) }),
  removeThreadFolder: (threadId: string, path: string) =>
    req<Thread>(`/api/threads/${threadId}/folders`, { method: "DELETE", body: JSON.stringify({ path }) }),
  getThreadFolderSuggestions: (threadId: string) =>
    req<ThreadFolderSuggestions>(`/api/threads/${threadId}/folder-suggestions`),

  sendMessage: (
    id: string,
    body: {
      prompt: string;
      mode: "send" | "queue" | "steer";
      model?: string;
      effort?: string;
      images?: string[];
      attachments?: string[];
    },
  ) =>
    req<{ started?: boolean; queued?: boolean; steered?: boolean; waiting_on_timer?: boolean }>(`/api/threads/${id}/messages`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  uploadThreadAttachment: (
    id: string,
    body: {
      source_path?: string;
      name?: string;
      mime_type?: string;
      data_base64?: string;
      text_content?: string;
    },
  ) =>
    req<UploadedAttachment>(`/api/threads/${id}/uploads`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  deleteQueuedMessage: (id: string, idx: number) =>
    req<{ ok: boolean; removed: boolean }>(`/api/threads/${id}/queued/${idx}`, { method: "DELETE" }),
  sendQueuedMessage: (id: string, idx: number) =>
    req<{ started: boolean }>(`/api/threads/${id}/queued/${idx}`, { method: "POST" }),
  listTimers: (id: string) => req<{ timers: ThreadTimer[] }>(`/api/threads/${id}/timers`),
  cancelTimer: (id: string, timerId: string) =>
    req<{ ok: boolean; cancelled: number }>(`/api/threads/${id}/timers/${encodeURIComponent(timerId)}`, { method: "DELETE" }),
  wakeTimer: (id: string, timerId: string) =>
    req<{ ok: boolean; woken: boolean }>(`/api/threads/${id}/timers/${encodeURIComponent(timerId)}/wake`, { method: "POST" }),
  clearSteps: (id: string) => req<{ ok: boolean }>(`/api/threads/${id}/steps`, { method: "DELETE" }),
  /** `running` means that the command takes longer. The agent gets its result later */
  approveHostCommand: (id: string, approvalId: string, always = false) =>
    req<{ ok: boolean; running?: boolean; exit_code?: number; output?: string; command: string; resumed?: boolean }>(
      `/api/threads/${id}/approvals/${encodeURIComponent(approvalId)}/approve${always ? "?always=true" : ""}`,
      { method: "POST" },
    ),
  denyHostCommand: (id: string, approvalId: string) =>
    req<{ ok: boolean }>(
      `/api/threads/${id}/approvals/${encodeURIComponent(approvalId)}/deny`,
      { method: "POST" },
    ),
  listMcpServers: () => req<{ servers: McpServer[] }>("/api/mcp/servers"),
  addMcpServer: (server: { name: string; target: string; values: string }) =>
    req<{ servers: McpServer[] }>("/api/mcp/servers", { method: "POST", body: JSON.stringify(server) }),
  removeMcpServer: (name: string) =>
    req<{ servers: McpServer[] }>(`/api/mcp/servers/${encodeURIComponent(name)}`, { method: "DELETE" }),
  connectMcpServer: (name: string) =>
    req<{ tools: number; changing: number; ui_apps?: number; app_only?: number }>(
      `/api/mcp/servers/${encodeURIComponent(name)}/connect`,
      { method: "POST" },
    ),
  logoutMcpServer: (name: string) =>
    req<{ servers: McpServer[] }>(`/api/mcp/servers/${encodeURIComponent(name)}/logout`, { method: "POST" }),
  cancelMcpLogin: () => req<{ ok: boolean }>("/api/mcp/login/cancel", { method: "POST" }),
  mcpAppsCatalog: () => req<{ apps: McpAppCatalogItem[] }>("/api/mcp/apps/catalog"),
  listMcpApps: (threadId: string) => req<{ views: McpAppView[] }>(`/api/threads/${threadId}/mcp-apps`),
  launchMcpApp: (
    threadId: string,
    body: { server: string; tool: string; arguments?: Record<string, unknown> },
  ) =>
    req<{ view: McpAppView }>(`/api/threads/${threadId}/mcp-apps/launch`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  prepareMcpApp: (threadId: string, viewId: string) =>
    req<McpAppPrepared>(`/api/threads/${threadId}/mcp-apps/${encodeURIComponent(viewId)}/prepare`, {
      method: "POST",
    }),
  mcpAppRpc: (
    threadId: string,
    viewId: string,
    method: string,
    params?: Record<string, unknown>,
  ) =>
    req<{ result: unknown }>(`/api/threads/${threadId}/mcp-apps/${encodeURIComponent(viewId)}/rpc`, {
      method: "POST",
      body: JSON.stringify({ method, params: params ?? {} }),
    }),
  deleteMcpApp: (threadId: string, viewId: string) =>
    req<{ ok: boolean; removed: boolean }>(
      `/api/threads/${threadId}/mcp-apps/${encodeURIComponent(viewId)}`,
      { method: "DELETE" },
    ),
  abortThread: (id: string) => req<{ ok: boolean }>(`/api/threads/${id}/abort`, { method: "POST" }),
  forkThread: (id: string, turn: number) =>
    req<Thread>(`/api/threads/${id}/fork`, { method: "POST", body: JSON.stringify({ turn }) }),

  getDiff: (id: string) => req<DiffPayload>(`/api/threads/${id}/diff`),
  commit: (id: string, message: string) =>
    req<{ sha: string; output: string }>(`/api/threads/${id}/commit`, {
      method: "POST",
      body: JSON.stringify({ message }),
    }),
  openPr: (id: string, title: string, draft = true) =>
    req<{ pr_url: string; branch: string }>(`/api/threads/${id}/pr`, {
      method: "POST",
      body: JSON.stringify({ title, draft }),
    }),

  getTranscript: (id: string) => req<{ entries: TranscriptEntry[] }>(`/api/threads/${id}/transcript`),
  pruneTranscript: (id: string, index: number) =>
    req<{ bytes_saved: number; entries: TranscriptEntry[] }>(`/api/threads/${id}/transcript/prune`, {
      method: "POST",
      body: JSON.stringify({ index }),
    }),
  rollbackTranscript: (id: string) =>
    req<{ entries: TranscriptEntry[] }>(`/api/threads/${id}/transcript/rollback`, { method: "POST" }),

  getSkills: (id: string, opts?: { refresh?: boolean }) =>
    req<SkillItem[]>(opts?.refresh ? `/api/threads/${id}/skills?refresh=true` : `/api/threads/${id}/skills`),
  getTerminal: (id: string, tab: "shell" | "bash" | "logs" | "events") =>
    req<{ text: string }>(`/api/threads/${id}/terminal?tab=${tab}`),
  runTerminal: (id: string, command: string) =>
    req<{ exit_code: number; output: string; text: string }>(`/api/threads/${id}/terminal/run`, {
      method: "POST",
      body: JSON.stringify({ command }),
    }),
  clearPendingShell: (id: string) =>
    req<{ ok: boolean }>(`/api/threads/${id}/terminal/pending`, { method: "DELETE" }),

  listArtifacts: (id: string) => req<{ artifacts: ArtifactMeta[] }>(`/api/threads/${id}/artifacts`),
  getArtifact: (id: string, name: string, version?: number) => {
    const q = new URLSearchParams({ name });
    if (version !== undefined) q.set("v", String(version));
    return req<ArtifactDetail>(`/api/threads/${id}/artifacts/item?${q.toString()}`);
  },
  deleteArtifact: (id: string, name: string) => {
    const q = new URLSearchParams({ name });
    return req<{ ok: boolean }>(`/api/threads/${id}/artifacts/item?${q.toString()}`, { method: "DELETE" });
  },
  artifactPreviewUrl: (id: string, name: string, version?: number) =>
    req<{ url: string }>(`/api/threads/${id}/artifacts/preview-url`, {
      method: "POST",
      body: JSON.stringify({ name, ...(version !== undefined ? { v: version } : {}) }),
    }),

  browserStatus: (id: string) => req<BrowserStatusPayload>(`/api/threads/${id}/browser/status`),
  browserAction: (id: string, action: string, params: Record<string, unknown> = {}) =>
    req<Record<string, unknown>>(`/api/threads/${id}/browser/action`, {
      method: "POST",
      body: JSON.stringify({ action, params }),
    }),
  browserWsUrl: (id: string) => {
    const q = _ipcToken ? `?ipc_token=${encodeURIComponent(_ipcToken)}` : "";
    return _daemonUrl.replace(/^http/, "ws") + `/api/threads/${id}/browser/ws${q}`;
  },
  eventsUrl: () => {
    const q = _ipcToken ? `?ipc_token=${encodeURIComponent(_ipcToken)}` : "";
    return `${_daemonUrl}/api/events${q}`;
  },

  // Hands-Free Voice Director (routed through One AI Cloud Relay — zero client-side prompts/keys)
  voiceConfig: () =>
    req<{
      default_auth_mode: "cloud";
      has_cloud: boolean;
      has_api_key: boolean;
      has_vertex: boolean;
      vertex_project: string | null;
      vertex_location: string;
      default_models: { cloud: string; api_key?: string; vertex?: string };
      models: {
        cloud: Array<{ id: string; label: string }>;
        api_key?: Array<{ id: string; label: string }>;
        vertex?: Array<{ id: string; label: string }>;
      };
      voices: string[];
    }>("/api/voice/config"),
  voiceWsUrl: (mode: "cloud" = "cloud", location?: string) => {
    const q = new URLSearchParams({ mode });
    if (location) q.set("location", location);
    if (_ipcToken) q.set("ipc_token", _ipcToken);
    return _daemonUrl.replace(/^http/, "ws") + `/api/voice/ws?${q.toString()}`;
  },

  // One AI Company Cloud (SSO, Teams Zero-Secret Broker, Shared Skills, Autopilot)
  cloudStatus: () => req<CloudStatus>("/api/cloud/status"),
  cloudDeviceStart: (cloudUrl?: string) =>
    req<{ device_code: string; user_code: string; verification_uri: string; expires_in: number; interval: number }>(
      "/api/cloud/device/start",
      { method: "POST", body: JSON.stringify(cloudUrl ? { cloud_url: cloudUrl } : {}) }
    ),
  cloudDevicePoll: (deviceCode: string, cloudUrl?: string) =>
    req<{ status: string; token?: string; user?: Record<string, unknown>; org?: Record<string, unknown> }>(
      "/api/cloud/device/poll",
      { method: "POST", body: JSON.stringify({ device_code: deviceCode, ...(cloudUrl ? { cloud_url: cloudUrl } : {}) }) }
    ),
  cloudSignOut: () => req<{ ok: boolean }>("/api/cloud/signout", { method: "POST" }),
  cloudSyncSkills: () => req<{ ok: boolean; count: number }>("/api/cloud/skills/sync", { method: "POST" }),

  autopilotPromote: (payload: Record<string, unknown>) =>
    req<AutopilotAgent>("/api/cloud/autopilot/promote", { method: "POST", body: JSON.stringify(payload) }),
  autopilotAgents: () => req<{ agents: AutopilotAgent[] }>("/api/cloud/autopilot/agents"),
  autopilotAgentDetail: (slug: string) => req<AutopilotAgent>(`/api/cloud/autopilot/agents/${encodeURIComponent(slug)}`),
  autopilotPatchAgent: (slug: string, patch: Record<string, unknown>) =>
    req<AutopilotAgent>(`/api/cloud/autopilot/agents/${encodeURIComponent(slug)}`, {
      method: "PATCH",
      body: JSON.stringify(patch),
    }),
  autopilotTrigger: (slug: string, mode = "daily", taskNote = "") =>
    req<Record<string, unknown>>(`/api/cloud/autopilot/agents/${encodeURIComponent(slug)}/trigger`, {
      method: "POST",
      body: JSON.stringify({ mode, task_note: taskNote }),
    }),
  autopilotPrs: (slug: string) =>
    req<{ prs: AutopilotPr[]; error?: string }>(`/api/cloud/autopilot/agents/${encodeURIComponent(slug)}/prs`),
  autopilotPrDiff: (slug: string, prNumber: number) =>
    req<DiffPayload & { pr_number: number; pr_title: string; html_url: string; draft: boolean }>(
      `/api/cloud/autopilot/agents/${encodeURIComponent(slug)}/prs/${prNumber}/diff`
    ),
  autopilotReviewPr: (slug: string, prNumber: number, action: "approve" | "request_changes" | "comment" | "merge", body = "") =>
    req<{ ok: boolean }>(`/api/cloud/autopilot/agents/${encodeURIComponent(slug)}/prs/${prNumber}/review`, {
      method: "POST",
      body: JSON.stringify({ action, body }),
    }),

  // Remote Mobile Companion Bridge (Outbound TLS WebSocket via One AI Remote Relay)
  remoteStatus: () => req<RemoteStatus>("/api/remote/status"),
  remotePair: () => req<RemotePairCode>("/api/remote/pair", { method: "POST" }),
  remoteToggle: (enabled: boolean, relayUrl?: string) =>
    req<RemoteStatus>("/api/remote/toggle", {
      method: "POST",
      body: JSON.stringify({ enabled, ...(relayUrl ? { relay_url: relayUrl } : {}) }),
    }),
  remoteDevices: () => req<{ ok: boolean; devices: RemoteDevice[] }>("/api/remote/devices"),
  remoteRevokeDevice: (jti: string) =>
    req<{ ok: boolean; revoked: boolean; jti: string; disconnected_sockets: number }>(
      `/api/remote/devices/${encodeURIComponent(jti)}/revoke`,
      { method: "POST" },
    ),
};

export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function nativePickFolder(): Promise<string | null> {
  if (!isTauri()) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string | null>("pick_folder");
}

export async function nativeOpenEditor(path: string): Promise<void> {
  if (!isTauri()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("open_in_editor", { path });
}

export async function nativeOpenThemesFolder(): Promise<string | null> {
  if (!isTauri()) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string>("open_themes_folder");
}

export async function nativeOpenKeybindingsFile(): Promise<string | null> {
  if (!isTauri()) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string>("open_keybindings_file");
}

export async function openExternalUrl(url: string): Promise<void> {
  if (isTauri()) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("open_external_url", { url });
  } else {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export async function setNativeZoom(factor: number): Promise<number> {
  const clamped = Math.round(Math.max(0.7, Math.min(1.8, factor)) * 100) / 100;
  if (isTauri()) {
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await invoke<number>("set_ui_zoom", { zoom: clamped });
    } catch {
      /* fallback below */
    }
  }
  document.documentElement.style.zoom = String(clamped);
  return clamped;
}
