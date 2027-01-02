import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUp,
  FileText,
  Maximize2,
  Mic,
  PanelBottom,
  PanelLeft,
  PanelRight,
  Paperclip,
  Search,
  Settings,
  Shield,
  Smartphone,
  Square,
  Terminal,
  Zap,
} from "lucide-react";
import { api, ensureIpcToken, isTauri, nativeOpenEditor, nativePickFolder, openExternalUrl, setNativeZoom } from "./lib/api";
import { formatSavingsCompact, formatSavingsTooltip, resolveSavingsConfig } from "./lib/savings";
import type {
  AppearanceMode,
  ArtifactMeta,
  AutopilotAgent,
  AutopilotPr,
  CloudStatus,
  CustomTheme,
  DeskSettings,
  DiffPayload,
  KeybindingRule,
  McpAppContextAttachment,
  McpAppView,
  ModelSpec,
  Project,
  ProjectConfigResponse,
  ProjectScript,
  RemoteStatus,
  SessionSearchMatch,
  SkillItem,
  Thread,
  TranscriptEntry,
  UploadedAttachment,
} from "./lib/types";
import { CloudAgentStage } from "./components/CloudAgentStage";
import { CommandPalette, type PaletteAction } from "./components/CommandPalette";
import { ComposerSlashMenu } from "./components/ComposerSlashMenu";
import { FlatSelect } from "./components/FlatSelect";
import {
  buildComposerMenuItems,
  detectComposerTrigger,
  normalizeSkillScope,
  replaceTriggerRange,
  skillReplacementText,
  type ComposerMenuItem,
  type DesktopSlashCommandId,
} from "./lib/composerTriggers";
import { Inspector, type InspectorTab } from "./components/Inspector";
import { OnboardingScreen } from "./components/OnboardingScreen";
import { ProjectScriptsBar } from "./components/ProjectScriptsBar";
import { PromoteAutopilotModal } from "./components/PromoteAutopilotModal";
import { QuickThemePicker } from "./components/QuickThemePicker";
import { computeOnboardingState } from "./lib/onboarding";
import { RemoteModal } from "./components/RemoteModal";
import { SettingsModal, type SettingsTab } from "./components/SettingsModal";
import { UpdateCard } from "./components/UpdateCard";
import { useUpdater } from "./hooks/useUpdater";
import { Sidebar } from "./components/Sidebar";
import { StepChecklist } from "./components/StepChecklist";
import { Stream } from "./components/Stream";
import { ThemePopover } from "./components/ThemePopover";
import { ThreadFoldersChips, ThreadFoldersTrigger } from "./components/ThreadFoldersBar";
import { VoiceCopilotPane } from "./components/VoiceCopilotPane";
import { useVoiceCopilot, type VoiceConfig, type VoiceToolInvocation } from "./hooks/useVoiceCopilot";
import {
  CHAT_WIDTH_OPTIONS,
  DEFAULT_APPEARANCE_PATCH,
  DENSITY_OPTIONS,
  applyThemeToDocument,
  applyTypographyAndDensity,
  getAllThemes,
  hasNonDefaultAppearance,
  resolveActiveTheme,
  resolveEffectiveTheme,
} from "./lib/themes";
import {
  IS_MAC,
  buildEffectiveKeybindings,
  matchKeybinding,
  type KeybindingContext,
} from "./lib/keybindings";
import { formatAgentCompletionReport } from "./lib/voiceTools";
import { visibleText } from "./lib/visibleText";
import { readStartupCache, writeStartupCache, type StartupShellCache } from "./lib/startupCache";
import { ThreadLruCache, applyLoadedSkills, threadRenderSignature } from "./lib/threadCache";

interface VoiceRequest {
  title: string;
  target: string;
  detail: string;
  confirmLabel: string;
  /** Performs the action and returns a one-line result. */
  run: () => Promise<string>;
}

export default function App() {
  const initialShellRef = useRef<StartupShellCache | null>(readStartupCache());
  const [projects, setProjects] = useState<Project[]>(() => initialShellRef.current?.projects ?? []);
  const [threads, setThreads] = useState<Thread[]>(() => initialShellRef.current?.threads ?? []);
  const [workspaceLoaded, setWorkspaceLoaded] = useState(false);
  const [models, setModels] = useState<ModelSpec[]>([]);
  const [settings, setSettings] = useState<DeskSettings | null>(null);
  const [activeThread, setActiveThread] = useState<Thread | null>(null);
  const [transcript, setTranscript] = useState<TranscriptEntry[]>([]);
  const [artifacts, setArtifacts] = useState<ArtifactMeta[]>([]);
  const [selectedArtifact, setSelectedArtifact] = useState<string | null>(null);
  const [mcpApps, setMcpApps] = useState<McpAppView[]>([]);
  const [selectedMcpAppId, setSelectedMcpAppId] = useState<string | null>(null);
  const [mcpAppContexts, setMcpAppContexts] = useState<Record<string, McpAppContextAttachment[]>>({});
  const [skills, setSkills] = useState<SkillItem[]>([]);
  const [terminalText, setTerminalText] = useState("");
  const [termTab, setTermTab] = useState<"shell" | "bash" | "logs" | "events">("shell");
  const [shellInput, setShellInput] = useState("");
  const [shellRunning, setShellRunning] = useState(false);
  const termBodyRef = useRef<HTMLDivElement>(null);
  const [todaySpend, setTodaySpend] = useState(() => initialShellRef.current?.todaySpend ?? 0);
  const [dailyCap, setDailyCap] = useState(() => initialShellRef.current?.dailyCap ?? 0);
  const [liveActivity, setLiveActivity] = useState<{
    phase: string;
    summary: string;
    command: string;
    tail: string;
    startedAt: number;
  } | null>(null);
  const [daemonError, setDaemonError] = useState("");

  const [search, setSearch] = useState("");
  const [prompt, setPrompt] = useState("");
  const [composerCursor, setComposerCursor] = useState(0);
  const [slashActiveIdx, setSlashActiveIdx] = useState(0);
  const [dismissedTriggerKey, setDismissedTriggerKey] = useState<string | null>(null);
  const composerBoxRef = useRef<HTMLDivElement>(null);
  const lastSkillsRefreshRef = useRef<{ threadId: string; at: number }>({ threadId: "", at: 0 });
  const [attachments, setAttachments] = useState<string[]>([]);
  const [attachedFiles, setAttachedFiles] = useState<UploadedAttachment[]>([]);
  const [isDraggingFiles, setIsDraggingFiles] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const composerRef = useRef<HTMLTextAreaElement>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("artifacts");
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [diffPayload, setDiffPayload] = useState<DiffPayload | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [zenMode, setZenMode] = useState(false);
  const preZenPanelsRef = useRef<{ sidebar: boolean; inspector: boolean; terminal: boolean }>({
    sidebar: true,
    inspector: true,
    terminal: false,
  });
  const autoOpenInspectorRef = useRef(false);
  autoOpenInspectorRef.current = Boolean(settings?.auto_open_inspector);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [quickThemeOpen, setQuickThemeOpen] = useState(false);
  const [keybindings, setKeybindings] = useState<KeybindingRule[]>([]);
  const [keybindingsPath, setKeybindingsPath] = useState<string>("");
  const [activeProjectConfig, setActiveProjectConfig] = useState<ProjectConfigResponse | null>(null);
  const [osPrefersDark, setOsPrefersDark] = useState<boolean>(() =>
    typeof window !== "undefined" && window.matchMedia
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : false,
  );
  const lastLightThemeRef = useRef("light");
  const lastDarkThemeRef = useRef("dark");
  const openSettings = useCallback((tab: SettingsTab = "general") => {
    setSettingsTab(tab);
    setSettingsOpen(true);
  }, []);
  const [cmdkOpen, setCmdkOpen] = useState(false);
  const [addFolderOpen, setAddFolderOpen] = useState(false);
  const [folderPathInput, setFolderPathInput] = useState("");
  const [pendingDeleteProject, setPendingDeleteProject] = useState<{ project: Project; threadCount: number } | null>(null);
  const [pendingDeleteThreads, setPendingDeleteThreads] = useState<Thread[] | null>(null);
  const [deletingThreads, setDeletingThreads] = useState(false);
  const [toast, setToast] = useState("");
  const [selectedTurn, setSelectedTurn] = useState<number | null>(null);
  const [turnPickerOpenSignal, setTurnPickerOpenSignal] = useState(0);
  const consumeTurnPickerSignal = useCallback(() => setTurnPickerOpenSignal(0), []);

  // Hands-free Voice Director (routed through One AI Cloud Relay)
  const [voiceOpen, setVoiceOpen] = useState(false);
  const [voiceConfig, setVoiceConfig] = useState<VoiceConfig | null>(null);
  const [voiceModel, setVoiceModel] = useState("gemini-live-2.5-flash-native-audio");
  const [voiceName, setVoiceName] = useState("Aoede");
  const [voicePersonality, setVoicePersonality] = useState<"default" | "gloves_off">(() => {
    try {
      return localStorage.getItem("ofch_voice_personality") === "gloves_off" ? "gloves_off" : "default";
    } catch {
      return "default";
    }
  });
  const [voiceAutoReport, setVoiceAutoReport] = useState(true);
  const [voiceDeviceId, setVoiceDeviceId] = useState("");
  const [voiceDevices, setVoiceDevices] = useState<MediaDeviceInfo[]>([]);

  // One AI Company Cloud (SSO, Teams, Autopilot)
  const [cloudStatus, setCloudStatus] = useState<CloudStatus | null>(null);
  const [cloudLoaded, setCloudLoaded] = useState(false);
  const [onboardingDismissed, setOnboardingDismissed] = useState(false);
  const wasSignedInRef = useRef(false);
  const [confirmProviderChoice, setConfirmProviderChoice] = useState(false);
  const [cloudAgents, setCloudAgents] = useState<AutopilotAgent[]>([]);
  const openSignInScreen = useCallback(() => {
    setSettingsOpen(false);
    setRemoteModalOpen(false);
    setOnboardingDismissed(false);
  }, []);
  const [remoteStatus, setRemoteStatus] = useState<RemoteStatus | null>(null);
  const [remoteModalOpen, setRemoteModalOpen] = useState(false);
  const [promoteProject, setPromoteProject] = useState<Project | null | undefined>(undefined);
  const [activeAgent, setActiveAgent] = useState<AutopilotAgent | null>(null);
  const [agentPrs, setAgentPrs] = useState<AutopilotPr[]>([]);
  const [agentPrError, setAgentPrError] = useState("");

  const streamRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const [showJumpBottom, setShowJumpBottom] = useState(false);
  const pendingJumpRef = useRef<{ threadId: string; historyIndex: number; turn: number | null } | null>(null);
  const threadCacheRef = useRef(new ThreadLruCache(30));
  const skillsCacheRef = useRef<Map<string, { skills: SkillItem[]; fetchedAt: number }>>(new Map());
  const transcriptCacheRef = useRef<Map<string, { entries: TranscriptEntry[]; turns: number }>>(new Map());
  const diffCacheRef = useRef<Map<string, { payload: DiffPayload; fetchedAt: number; turns: number }>>(new Map());
  const diffInFlightRef = useRef<Set<string>>(new Set());
  const prefetchInFlightRef = useRef<Set<string>>(new Set());
  const artifactsRef = useRef<ArtifactMeta[]>(artifacts);
  artifactsRef.current = artifacts;
  const showToolTurnsRef = useRef(false);
  showToolTurnsRef.current = Boolean(settings?.show_tool_turns);
  const showReasoningRef = useRef(false);
  showReasoningRef.current = Boolean(settings?.show_reasoning);
  const inspectorOpenRef = useRef(inspectorOpen);
  inspectorOpenRef.current = inspectorOpen;
  const inspectorTabRef = useRef<InspectorTab>(inspectorTab);
  inspectorTabRef.current = inspectorTab;
  const zoomRef = useRef<number>((() => {
    try {
      const saved = Number(window.localStorage.getItem("oneai.zoom"));
      if (Number.isFinite(saved) && saved >= 0.7 && saved <= 1.8) return saved;
    } catch {
      /* ignore */
    }
    return 1;
  })());
  const activeIdRef = useRef<string | null>(null);
  const activeModelRef = useRef<string>("");
  const activeEffortRef = useRef<string>("");
  const prevThreadIdRef = useRef<string | null>(null);
  // The thread the user last chose to look at. Late responses for any other thread are ignored.
  const wantedThreadRef = useRef<string | null>(null);
  const seenSseConnectRef = useRef(false);
  const terminalOpenRef = useRef(false);
  terminalOpenRef.current = terminalOpen;
  const termTabRef = useRef(termTab);
  termTabRef.current = termTab;
  const agentRequestRef = useRef(0);
  // Something voice prepared that leaves this Mac or changes git history: runs only on a click, except in Trust Mode
  const [voiceRequest, setVoiceRequest] = useState<VoiceRequest | null>(null);
  const [voiceRequestBusy, setVoiceRequestBusy] = useState(false);
  const voiceRequestRef = useRef<VoiceRequest | null>(null);
  const trustModeRef = useRef(false);
  trustModeRef.current = Boolean(settings?.trust_mode);
  const showFullBrand = Boolean(settings?.show_full_brand_name);
  const brandName = showFullBrand ? "One Fucking Cheap Harness" : "OFCH";
  const projectsRef = useRef<Project[]>([]);
  const threadsRef = useRef<Thread[]>([]);
  const activeThreadRef = useRef<Thread | null>(null);
  const cloudAgentsRef = useRef<AutopilotAgent[]>([]);
  const voiceAutoReportRef = useRef(true);
  const voiceAnnounceRef = useRef<(reportPrompt: string, shortLabel: string) => boolean>(() => false);
  const reportedRunsRef = useRef<Set<string>>(new Set());
  const latestThreadOutcomesRef = useRef<Record<string, string>>({});
  const [approvingId, setApprovingId] = useState<string | null>(null);
  projectsRef.current = projects;
  threadsRef.current = threads;
  activeThreadRef.current = activeThread;
  cloudAgentsRef.current = cloudAgents;
  voiceAutoReportRef.current = voiceAutoReport;
  activeIdRef.current = activeThread?.id || null;
  if (activeThread && activeThread.id !== prevThreadIdRef.current) {
    prevThreadIdRef.current = activeThread.id;
    activeModelRef.current = activeThread.model;
    activeEffortRef.current = activeThread.effort;
  } else if (activeThread) {
    if (!activeModelRef.current) activeModelRef.current = activeThread.model;
    if (!activeEffortRef.current) activeEffortRef.current = activeThread.effort;
  }

  const scrollToBottom = useCallback((instant = false) => {
    const el = streamRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior: instant ? "auto" : "smooth" });
  }, []);

  const handleStreamScroll = useCallback(() => {
    const el = streamRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = dist < 120;
    stickToBottomRef.current = nearBottom;
    setShowJumpBottom(!nearBottom && el.scrollHeight > el.clientHeight + 160);
  }, []);

  const notify = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((cur) => (cur === msg ? "" : cur)), 2800);
  }, []);

  const refreshHealth = useCallback(() => {
    api
      .health()
      .then((h) => {
        setTodaySpend(h.today_spend_usd);
        setDailyCap(h.daily_cost_cap_usd);
      })
      .catch(() => {});
  }, []);

  const refreshDiff = useCallback((threadId: string, opts?: { background?: boolean }) => {
    if (diffInFlightRef.current.has(threadId)) return;
    diffInFlightRef.current.add(threadId);
    const cached = diffCacheRef.current.get(threadId);
    if (!opts?.background && !cached) setDiffLoading(true);
    api
      .getDiff(threadId)
      .then((d) => {
        const turns =
          activeThreadRef.current?.id === threadId
            ? activeThreadRef.current.turns
            : threadsRef.current.find((t) => t.id === threadId)?.turns ?? -1;
        diffCacheRef.current.set(threadId, { payload: d, fetchedAt: Date.now(), turns });
        if (wantedThreadRef.current === threadId) setDiffPayload(d);
      })
      .catch(() => {})
      .finally(() => {
        diffInFlightRef.current.delete(threadId);
        if (wantedThreadRef.current === threadId) setDiffLoading(false);
      });
  }, []);

  const syncSkillsForThread = useCallback((thread: Thread, force = false) => {
    const wsKey = thread.workspace_path || thread.repo_path || thread.project_id;
    const cached = skillsCacheRef.current.get(wsKey);
    const now = Date.now();
    if (!force && cached && now - cached.fetchedAt < 20_000) {
      if (wantedThreadRef.current === thread.id) {
        setSkills(applyLoadedSkills(cached.skills, thread.skills_loaded));
      }
      return;
    }
    lastSkillsRefreshRef.current = { threadId: thread.id, at: now };
    api
      .getSkills(thread.id, force ? { refresh: true } : undefined)
      .then((sk) => {
        skillsCacheRef.current.set(wsKey, { skills: sk, fetchedAt: Date.now() });
        if (wantedThreadRef.current === thread.id) setSkills(sk);
      })
      .catch(() => {});
  }, []);

  const fetchThreadForCache = useCallback(async (threadId: string) => {
    const compact = !showToolTurnsRef.current;
    const includeThoughts = showReasoningRef.current;
    const full = await api.getThread(threadId, {
      compact,
      includeThoughts,
      includeArtifacts: true,
    });
    const arts = Array.isArray(full.artifacts) ? full.artifacts : [];
    const entry = {
      thread: full,
      artifacts: arts,
      compact: Boolean(full.history_compact),
      includeThoughts,
      fetchedAt: Date.now(),
    };
    threadCacheRef.current.set(threadId, entry);
    return entry;
  }, []);

  const prefetchThread = useCallback(
    (threadId: string) => {
      if (!threadId || threadId === activeIdRef.current) return;
      const existing = threadCacheRef.current.get(threadId);
      if (existing) {
        const needsUpgrade =
          (existing.compact && showToolTurnsRef.current) ||
          (!existing.includeThoughts && showReasoningRef.current);
        if (!needsUpgrade && Date.now() - existing.fetchedAt < 15_000) return;
      }
      if (prefetchInFlightRef.current.has(threadId)) return;
      prefetchInFlightRef.current.add(threadId);
      fetchThreadForCache(threadId)
        .catch(() => {})
        .finally(() => {
          prefetchInFlightRef.current.delete(threadId);
        });
    },
    [fetchThreadForCache],
  );

  const refreshActiveDetails = useCallback(
    async (threadId: string, opts?: { force?: boolean }) => {
      try {
        if (terminalOpenRef.current) {
          api
            .getTerminal(threadId, termTabRef.current)
            .then((term) => {
              if (wantedThreadRef.current === threadId) setTerminalText(term.text);
            })
            .catch(() => {});
        }
        const entry = await fetchThreadForCache(threadId);
        if (wantedThreadRef.current !== threadId) return;
        const curThread = activeThreadRef.current;
        const unchanged =
          !opts?.force &&
          curThread?.id === threadId &&
          curThread.history !== undefined &&
          threadRenderSignature(curThread, artifactsRef.current) ===
            threadRenderSignature(entry.thread, entry.artifacts);
        if (!unchanged) {
          setActiveThread(entry.thread);
          setArtifacts(entry.artifacts);
        }
        syncSkillsForThread(entry.thread);
      } catch (err) {
        if (wantedThreadRef.current !== threadId) return;
        // Opening failed: keep following the thread that is still on screen
        wantedThreadRef.current = activeIdRef.current;
        notify(err instanceof Error ? err.message : "Failed refreshing thread");
      }
    },
    [fetchThreadForCache, syncSkillsForThread, notify],
  );

  /** Switch to a thread instantly using the in-memory LRU cache or optimistic sidebar metadata. */
  const openThread = useCallback(
    (threadId: string) => {
      if (
        wantedThreadRef.current === threadId &&
        activeIdRef.current === threadId &&
        activeThreadRef.current?.history !== undefined
      ) {
        return Promise.resolve();
      }
      wantedThreadRef.current = threadId;
      agentRequestRef.current += 1;
      setLiveActivity(null);
      setSelectedArtifact(null);
      setMcpApps([]);
      setSelectedMcpAppId(null);
      setMcpAppContexts({});

      const cached = threadCacheRef.current.get(threadId);
      const summary = threadsRef.current.find((t) => t.id === threadId);
      setTranscript(transcriptCacheRef.current.get(threadId)?.entries ?? []);
      setDiffPayload(diffCacheRef.current.get(threadId)?.payload ?? null);

      if (cached) {
        setActiveThread(cached.thread);
        setArtifacts(cached.artifacts);
        syncSkillsForThread(cached.thread);
        const needsUpgrade =
          (cached.compact && showToolTurnsRef.current) ||
          (!cached.includeThoughts && showReasoningRef.current);
        const summaryNewer = Boolean(
          summary &&
            (summary.updated_at !== cached.thread.updated_at ||
              summary.turns !== cached.thread.turns ||
              summary.status !== cached.thread.status ||
              summary.title !== cached.thread.title ||
              summary.pinned !== cached.thread.pinned ||
              summary.archived !== cached.thread.archived ||
              summary.model !== cached.thread.model ||
              summary.effort !== cached.thread.effort),
        );
        if (
          !needsUpgrade &&
          !summaryNewer &&
          cached.thread.status !== "running" &&
          Date.now() - cached.fetchedAt < 3000
        ) {
          return Promise.resolve();
        }
        return refreshActiveDetails(threadId, { force: needsUpgrade });
      }

      if (summary) {
        setActiveThread(summary);
        setArtifacts([]);
        syncSkillsForThread(summary);
      }
      return refreshActiveDetails(threadId, { force: true });
    },
    [refreshActiveDetails, syncSkillsForThread],
  );

  // Hydrate SEP-1865 MCP App views when switching active thread
  useEffect(() => {
    const tid = activeThread?.id;
    if (!tid) {
      setMcpApps([]);
      setSelectedMcpAppId(null);
      return;
    }
    let cancelled = false;
    api
      .listMcpApps(tid)
      .then((res) => {
        if (cancelled || wantedThreadRef.current !== tid) return;
        const views = res.views || [];
        setMcpApps(views);
        setSelectedMcpAppId((cur) =>
          cur && views.some((v) => v.id === cur) ? cur : views[views.length - 1]?.id || null,
        );
      })
      .catch(() => {
        if (!cancelled && wantedThreadRef.current === tid) {
          setMcpApps([]);
          setSelectedMcpAppId(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeThread?.id]);

  // Lazy-load transcript.json ONLY when Inspector -> Context tab is actually open
  useEffect(() => {
    const tid = activeThread?.id;
    const turns = activeThread?.turns ?? 0;
    if (!inspectorOpen || inspectorTab !== "context" || !tid) return;
    const cached = transcriptCacheRef.current.get(tid);
    if (cached && cached.turns === turns) {
      setTranscript(cached.entries);
      return;
    }
    let cancelled = false;
    api
      .getTranscript(tid)
      .then((tr) => {
        transcriptCacheRef.current.set(tid, { entries: tr.entries, turns });
        if (!cancelled && wantedThreadRef.current === tid) setTranscript(tr.entries);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [inspectorOpen, inspectorTab, activeThread?.id, activeThread?.turns]);

  // Lazy-load git diff ONLY when Inspector -> Diff tab is actually open
  useEffect(() => {
    const tid = activeThread?.id;
    const turns = activeThread?.turns ?? 0;
    if (!inspectorOpen || inspectorTab !== "diff" || !tid) return;
    const cached = diffCacheRef.current.get(tid);
    if (cached && cached.turns === turns && Date.now() - cached.fetchedAt < 5_000) {
      setDiffPayload(cached.payload);
      return;
    }
    if (cached) {
      setDiffPayload(cached.payload);
    }
    refreshDiff(tid, { background: Boolean(cached) });
  }, [inspectorOpen, inspectorTab, activeThread?.id, activeThread?.turns, refreshDiff]);

  // If the user enables tool logs or reasoning while viewing a compact cached thread, upgrade in-place
  useEffect(() => {
    const cur = activeThreadRef.current;
    if (!cur?.id) return;
    const cached = threadCacheRef.current.get(cur.id);
    const needsFullTools = Boolean(settings?.show_tool_turns && (cur.history_compact || cached?.compact));
    const needsThoughts = Boolean(settings?.show_reasoning && cached && !cached.includeThoughts);
    if (needsFullTools || needsThoughts) {
      void refreshActiveDetails(cur.id, { force: true });
    }
  }, [settings?.show_tool_turns, settings?.show_reasoning, refreshActiveDetails]);

  const closeThread = useCallback(() => {
    wantedThreadRef.current = null;
    setActiveThread(null);
  }, []);

  const loadCloudStatus = useCallback(async () => {
    const cs = await api.cloudStatus();
    // A session that ends while the app is open must not cover the chat. The bar above the composer says so
    if (cs.session_expired && wasSignedInRef.current) setOnboardingDismissed(true);
    wasSignedInRef.current = cs.signed_in;
    setCloudStatus(cs);
    return cs;
  }, []);

  const refreshCloud = useCallback(async () => {
    try {
      const cs = await loadCloudStatus();
      if (cs.signed_in) {
        const [res, liveModels] = await Promise.all([
          api.autopilotAgents().catch(() => ({ agents: [] as AutopilotAgent[] })),
          api.models().catch(() => null),
        ]);
        setCloudAgents(res.agents || []);
        if (liveModels && liveModels.length > 0) setModels(liveModels);
      } else {
        setCloudAgents([]);
        setActiveAgent(null);
      }
    } catch {
      /* offline or unreachable cloud */
    } finally {
      setCloudLoaded(true);
    }
  }, [loadCloudStatus]);

  const selectCloudAgent = useCallback(
    async (slug: string) => {
      const request = ++agentRequestRef.current;
      try {
        const [detail, prRes] = await Promise.all([
          api.autopilotAgentDetail(slug),
          api.autopilotPrs(slug),
        ]);
        // Another agent or a thread was opened while this one loaded
        if (request !== agentRequestRef.current) return;
        setActiveAgent(detail);
        setAgentPrs(prRes.prs || []);
        setAgentPrError(prRes.error || "");
      } catch (err) {
        if (request !== agentRequestRef.current) return;
        notify(err instanceof Error ? err.message : "Failed loading Cloud Agent");
      }
    },
    [notify],
  );

  const bootstrap = useCallback(async () => {
    try {
      const preferredThreadId = activeIdRef.current || initialShellRef.current?.activeThreadId || null;
      const boot = await api.bootstrap(preferredThreadId);
      setDaemonError("");
      setTodaySpend(boot.health.today_spend_usd);
      setDailyCap(boot.health.daily_cost_cap_usd);
      setModels(boot.models);
      setSettings(boot.settings);
      setProjects(boot.projects);
      setThreads(boot.threads);
      if (boot.active_thread && (!wantedThreadRef.current || wantedThreadRef.current === boot.active_thread.id)) {
        const bootArts = Array.isArray(boot.active_thread.artifacts) ? boot.active_thread.artifacts : [];
        wantedThreadRef.current = boot.active_thread.id;
        threadCacheRef.current.set(boot.active_thread.id, {
          thread: boot.active_thread,
          artifacts: bootArts,
          compact: Boolean(boot.active_thread.history_compact),
          includeThoughts: Boolean(boot.settings.show_reasoning),
          fetchedAt: Date.now(),
        });
        setActiveThread(boot.active_thread);
        setArtifacts(bootArts);
        syncSkillsForThread(boot.active_thread);
        if (terminalOpenRef.current) {
          api
            .getTerminal(boot.active_thread.id, termTabRef.current)
            .then((term) => {
              if (wantedThreadRef.current === boot.active_thread!.id) setTerminalText(term.text);
            })
            .catch(() => {});
        }
      } else if (!boot.active_thread && !wantedThreadRef.current) {
        setActiveThread(null);
      }
      setWorkspaceLoaded(true);
      applyThemeToDocument(resolveEffectiveTheme(boot.settings, osPrefersDark));
      applyTypographyAndDensity({
        fontSans: boot.settings.font_sans,
        fontMono: boot.settings.font_mono,
        fontComposer: boot.settings.font_composer,
        fontSizeUi: boot.settings.font_size_ui,
        fontSizeCode: boot.settings.font_size_code,
        fontSizeComposer: boot.settings.font_size_composer,
        density: boot.settings.ui_density,
        chatWidth: boot.settings.chat_width,
        sidebarWidth: boot.settings.sidebar_width,
        inspectorWidth: boot.settings.inspector_width,
        terminalHeight: boot.settings.terminal_height,
      });
      api.getKeybindings().then((kb) => {
        setKeybindings(kb.rules || []);
        setKeybindingsPath(kb.path || "");
      }).catch(() => {});
      // Non-blocking background enrichment (cloud status, remote relay, voice config)
      void refreshCloud();
      api.remoteStatus().then(setRemoteStatus).catch(() => {});
      api
        .voiceConfig()
        .then((vc) => {
          setVoiceConfig(vc);
          if (vc.default_models?.cloud) setVoiceModel(vc.default_models.cloud);
          if (vc.voices.includes("Aoede")) setVoiceName("Aoede");
          else if (vc.voices[0]) setVoiceName(vc.voices[0]);
        })
        .catch(() => {});
    } catch {
      setDaemonError("Connecting to local harness daemon…");
    }
  }, [syncSkillsForThread, refreshCloud]);

  useEffect(() => {
    void bootstrap();
  }, [bootstrap]);

  useEffect(() => {
    document.title = brandName;
  }, [brandName]);

  useEffect(() => {
    if (!daemonError) return;
    const retry = window.setInterval(() => {
      void bootstrap();
    }, 1500);
    return () => window.clearInterval(retry);
  }, [bootstrap, daemonError]);

  // Persist lightweight sidebar shell metadata (debounced off the click critical path)
  useEffect(() => {
    if (!workspaceLoaded) return;
    const id = window.setTimeout(() => {
      writeStartupCache({
        projects,
        threads,
        activeThreadId: activeThread?.id ?? null,
        todaySpend,
        dailyCap,
      });
    }, 180);
    return () => window.clearTimeout(id);
  }, [workspaceLoaded, projects, threads, activeThread?.id, todaySpend, dailyCap]);

  // Live SSE stream from embedded Rust local executor (authenticated via ephemeral IPC token)
  useEffect(() => {
    let es: EventSource | null = null;
    let cancelled = false;
    void ensureIpcToken().then(() => {
      if (cancelled) return;
      es = new EventSource(api.eventsUrl());
      es.onmessage = (evt) => {
      try {
        const data = JSON.parse(evt.data);
        if (data.type === "tool_start" && data.thread_id === activeIdRef.current) {
          setLiveActivity((prev) => ({
            phase: `Turn ${data.turn}`,
            summary: String(data.summary || "").trim(),
            command: String(data.command || "").replace(/\s+/g, " ").trim(),
            tail: "",
            startedAt: prev?.startedAt || Date.now(),
          }));
        } else if (data.type === "tool_output" && data.thread_id === activeIdRef.current) {
          setLiveActivity((prev) =>
            prev
              ? { ...prev, tail: String(data.tail || "") }
              : { phase: `Turn ${data.turn}`, summary: "", command: "", tail: String(data.tail || ""), startedAt: Date.now() },
          );
        } else if (data.type === "turn_start" && data.thread_id === activeIdRef.current) {
          const turnNum = Number(data.turn || 1);
          const modelLabel = String(data.model || "").trim();
          setLiveActivity((prev) => ({
            phase: `Turn ${turnNum}`,
            summary:
              turnNum <= 1
                ? modelLabel
                  ? `Thinking with ${modelLabel}`
                  : "Thinking"
                : prev?.command
                  ? `Analyzing output · Turn ${turnNum}`
                  : modelLabel
                    ? `Reasoning with ${modelLabel} · Turn ${turnNum}`
                    : `Reasoning · Turn ${turnNum}`,
            command: "",
            tail: "",
            startedAt: prev?.startedAt || Date.now(),
          }));
        } else if (data.type === "turn_end") {
          if (data.thread_id === activeIdRef.current) {
            const turnNum = Number(data.turn || 1);
            const lvl = String(data.thinking_level || "").trim();
            setLiveActivity((prev) =>
              prev
                ? {
                    ...prev,
                    phase: `Turn ${turnNum}${lvl ? ` · ${lvl}` : ""}`,
                    summary: prev.command ? prev.summary : `Preparing next step · Turn ${turnNum + 1}`,
                  }
                : prev,
            );
          }
          loadCloudStatus().catch(() => {});
        } else if (data.type === "error") {
          if (data.thread_id === activeIdRef.current) {
            notify(String(data.error || "Run error"));
            setLiveActivity(null);
          }
          // The session may have ended
          loadCloudStatus().catch(() => {});
        } else if (data.type === "artifacts_changed" && data.thread_id) {
          const tid = String(data.thread_id);
          api
            .listArtifacts(tid)
            .then((r) => {
              threadCacheRef.current.setArtifacts(tid, r.artifacts);
              if (tid === activeIdRef.current) {
                setArtifacts(r.artifacts);
                const firstChanged = Array.isArray(data.changed) && data.changed[0]?.name;
                if (firstChanged) {
                  setSelectedArtifact(String(firstChanged));
                  setInspectorOpen(true);
                  setInspectorTab("artifacts");
                }
              }
            })
            .catch(() => {});
        } else if (data.type === "mcp_app_updated" && data.thread_id === activeIdRef.current) {
          if (data.event === "deleted" && data.view_id) {
            const removedId = String(data.view_id);
            setMcpApps((prev) => prev.filter((v) => v.id !== removedId));
            setSelectedMcpAppId((cur) => (cur === removedId ? null : cur));
            setMcpAppContexts((prev) => {
              if (!(removedId in prev)) return prev;
              const { [removedId]: _, ...rest } = prev;
              return rest;
            });
          } else if (data.view && typeof data.view === "object") {
            const incoming = data.view as McpAppView;
            setMcpApps((prev) => {
              const idx = prev.findIndex((v) => v.id === incoming.id);
              if (idx >= 0) {
                const next = [...prev];
                next[idx] = incoming;
                return next;
              }
              return [...prev, incoming];
            });
            if (data.auto_open || incoming.prefers_pane) {
              setSelectedMcpAppId(incoming.id);
              setInspectorOpen(true);
              setInspectorTab("apps");
            }
          } else {
            api
              .listMcpApps(data.thread_id)
              .then((r) => setMcpApps(r.views || []))
              .catch(() => {});
          }
        } else if (data.type === "steps_updated" && data.thread_id) {
          const tid = String(data.thread_id);
          const nextSteps = Array.isArray(data.steps) ? data.steps : [];
          threadCacheRef.current.patchThread(tid, (t) => ({ ...t, steps: nextSteps }));
          setThreads((prev) => prev.map((t) => (t.id === tid ? { ...t, steps: nextSteps } : t)));
          if (tid === activeIdRef.current) {
            setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, steps: nextSteps } : prev));
          }
        } else if (data.type === "host_approval_required" && data.approval && data.thread_id) {
          const tid = String(data.thread_id);
          const apr = data.approval;
          threadCacheRef.current.patchThread(tid, (t) => ({ ...t, pending_approval: apr }));
          setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, pending_approval: apr } : prev));
          setThreads((prev) => prev.map((t) => (t.id === tid ? { ...t, pending_approval: apr } : t)));
          notify(`Host approval needed: ${String(apr.blocked_path || "credentials")}`);
        } else if (data.type === "browser_updated" && data.thread_id === activeIdRef.current) {
          setInspectorOpen(true);
          setInspectorTab("browser");
        } else if (data.type === "cloud_changed") {
          skillsCacheRef.current.clear();
          refreshCloud();
          api.getSettings().then(setSettings).catch(() => {});
          api.models().then(setModels).catch(() => {});
          api.voiceConfig().then((vc) => {
            setVoiceConfig(vc);
            if (vc.default_models?.cloud) setVoiceModel(vc.default_models.cloud);
          }).catch(() => {});
          api.remoteStatus().then(setRemoteStatus).catch(() => {});
        } else if (data.type === "remote_changed") {
          api.remoteStatus().then(setRemoteStatus).catch(() => {});
        } else if (data.type === "projects_changed") {
          api.listProjects({ cached: true }).then(setProjects).catch(() => {});
        } else if (data.type === "settings_changed") {
          api.getSettings().then(setSettings).catch(() => {});
          refreshHealth();
        } else if (data.type === "keybindings_changed") {
          api.getKeybindings().then((kb) => {
            setKeybindings(kb.rules || []);
            setKeybindingsPath(kb.path || "");
          }).catch(() => {});
        } else if (data.type === "final" || data.type === "aborted") {
          if (data.thread_id === activeIdRef.current) {
            setLiveActivity(null);
          }
          loadCloudStatus().catch(() => {});
        }

        // Proactive Voice Director reporting when ANY background agent finishes or errors
        if ((data.type === "final" || data.type === "error") && data.thread_id) {
          const finishedId = String(data.thread_id);
          const errText = data.type === "error" ? String(data.error || "Run error") : undefined;
          void (async () => {
            try {
              const thr = await api.getThread(finishedId, {
                compact: !showToolTurnsRef.current,
                includeThoughts: showReasoningRef.current,
                includeArtifacts: true,
              });
              const artsList = Array.isArray(thr.artifacts) ? thr.artifacts : [];
              const lastTurn = [...(thr.history || [])].reverse().find((h) => h.kind === "turn");
              const outcomeSummary =
                data.type === "error"
                  ? `error: ${errText || "failed"}`
                  : (lastTurn?.text || "completed").replace(/\s+/g, " ").trim().slice(0, 140);
              latestThreadOutcomesRef.current[finishedId] = outcomeSummary;

              // Auto-open Artifacts tab if the active thread finished with updated artifacts
              const recentArtNames = (lastTurn?.artifacts || []).map((a) => a.name);
              const allArtNames =
                recentArtNames.length > 0
                  ? recentArtNames
                  : artsList.slice(0, 4).map((a) => a.name);
              if (recentArtNames.length > 0 && finishedId === activeIdRef.current) {
                setArtifacts(artsList);
                setInspectorOpen(true);
                setInspectorTab("artifacts");
              } else if (
                data.type === "final" &&
                finishedId === activeIdRef.current &&
                (autoOpenInspectorRef.current || (inspectorOpenRef.current && inspectorTabRef.current === "diff"))
              ) {
                const latestDiff = await api.getDiff(finishedId).catch(() => null);
                if (latestDiff) {
                  diffCacheRef.current.set(finishedId, {
                    payload: latestDiff,
                    fetchedAt: Date.now(),
                    turns: thr.turns,
                  });
                  if (wantedThreadRef.current === finishedId) {
                    setDiffPayload(latestDiff);
                    if (autoOpenInspectorRef.current && latestDiff.files.length > 0) {
                      setInspectorOpen(true);
                      setInspectorTab("diff");
                    }
                  }
                }
              }

              if (!voiceAutoReportRef.current) return;
              const dedupKey = `${finishedId}:${thr.turns}:${data.type}`;
              if (reportedRunsRef.current.has(dedupKey)) return;
              reportedRunsRef.current.add(dedupKey);
              if (reportedRunsRef.current.size > 80) {
                const first = reportedRunsRef.current.values().next().value;
                if (first) reportedRunsRef.current.delete(first);
              }
              const reportPrompt = formatAgentCompletionReport(thr, data.type, errText, allArtNames, trustModeRef.current);
              const label =
                data.type === "error"
                  ? `Agent failed: ${thr.title} (${thr.project_name})`
                  : `Agent finished: ${thr.title} (${thr.project_name})`;
              voiceAnnounceRef.current(reportPrompt, label);
            } catch {
              /* ignore if thread deleted */
            }
          })();
        }

        if (data.type === "connected") {
          if (!seenSseConnectRef.current) {
            // Initial connect right on startup: bootstrap() already loads threads + active thread
            seenSseConnectRef.current = true;
            return;
          }
        }

        if (
          ["connected", "threads_changed", "thread_updated", "timers_changed", "timer_fired", "turn_end", "final", "error", "aborted"].includes(
            data.type,
          )
        ) {
          if (data.thread_id) {
            const evTid = String(data.thread_id);
            transcriptCacheRef.current.delete(evTid);
            diffCacheRef.current.delete(evTid);
            if (evTid !== wantedThreadRef.current) {
              threadCacheRef.current.invalidate(evTid);
            }
          }
          if (["turn_end", "final", "error", "aborted", "timer_fired"].includes(data.type)) {
            refreshHealth();
          }
          api.listThreads().then(setThreads).catch(() => {});
          const wanted = wantedThreadRef.current;
          if (wanted && (!data.thread_id || data.thread_id === wanted)) {
            refreshActiveDetails(wanted);
          }
        }
      } catch {
        /* ignore keepalive */
      }
      };
    });
    return () => {
      cancelled = true;
      es?.close();
    };
  }, [refreshActiveDetails, refreshHealth, refreshCloud, loadCloudStatus, notify]);

  const handleRunInTerminal = useCallback(
    async (command: string) => {
      const cmd = command.trim();
      if (!cmd || !activeThread) return;
      setTerminalOpen(true);
      setTermTab("shell");
      setShellRunning(true);
      setTerminalText((prev) => `${prev ? `${prev.trimEnd()}\n\n` : ""}$ ${cmd}\nRunning…`);
      requestAnimationFrame(() => {
        if (termBodyRef.current) termBodyRef.current.scrollTop = termBodyRef.current.scrollHeight;
      });
      try {
        const res = await api.runTerminal(activeThread.id, cmd);
        if (wantedThreadRef.current === activeThread.id) setTerminalText(res.text);
        notify(res.exit_code === 0 ? "Command finished (exit 0)" : `Command exited with ${res.exit_code}`);
        await refreshActiveDetails(activeThread.id);
      } catch (err) {
        const msg = err instanceof Error ? err.message : "Command failed";
        if (wantedThreadRef.current === activeThread.id) setTerminalText((prev) => `${prev}\n[error] ${msg}`);
        notify(msg);
      } finally {
        setShellRunning(false);
        requestAnimationFrame(() => {
          if (termBodyRef.current) termBodyRef.current.scrollTop = termBodyRef.current.scrollHeight;
        });
      }
    },
    [activeThread, notify, refreshActiveDetails]
  );

  // Refresh terminal text when drawer is open or switching drawer tab
  useEffect(() => {
    if (terminalOpen && activeThread?.id) {
      const tid = activeThread.id;
      api
        .getTerminal(tid, termTab)
        .then((r) => {
          if (wantedThreadRef.current === tid) setTerminalText(r.text);
        })
        .catch(() => {});
    }
  }, [activeThread?.id, termTab, terminalOpen]);

  // Smart stick-to-bottom auto-scroll when turns or live activity update (never yanks if user scrolled up)
  useEffect(() => {
    if (stickToBottomRef.current) {
      requestAnimationFrame(() => scrollToBottom(true));
    }
  }, [activeThread?.id, activeThread?.history?.length, activeThread?.turns, liveActivity, activeThread?.status, scrollToBottom]);

  // Snap straight to bottom before paint on thread switch or initial history hydration (no jump frame)
  const activeHasHistory = activeThread?.history !== undefined;
  useLayoutEffect(() => {
    if (pendingJumpRef.current?.threadId === activeThread?.id) return;
    stickToBottomRef.current = true;
    setShowJumpBottom(false);
    const el = streamRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [activeThread?.id, activeHasHistory]);

  const toggleZenMode = useCallback(() => {
    setZenMode((wasZen) => {
      if (!wasZen) {
        preZenPanelsRef.current = {
          sidebar: sidebarOpen,
          inspector: inspectorOpen,
          terminal: terminalOpen,
        };
        setSidebarOpen(false);
        setInspectorOpen(false);
        setTerminalOpen(false);
        notify("Zen Mode on (⌘⇧Z to restore panels)");
        return true;
      }
      setSidebarOpen(preZenPanelsRef.current.sidebar);
      setInspectorOpen(preZenPanelsRef.current.inspector);
      setTerminalOpen(preZenPanelsRef.current.terminal);
      notify("Restored panels");
      return false;
    });
  }, [sidebarOpen, inspectorOpen, terminalOpen, notify]);

  const applyZoom = useCallback(
    async (next: number, announce = true) => {
      const clamped = Math.round(Math.max(0.7, Math.min(1.8, next)) * 100) / 100;
      zoomRef.current = clamped;
      try {
        window.localStorage.setItem("oneai.zoom", String(clamped));
      } catch {
        /* ignore */
      }
      await setNativeZoom(clamped);
      if (announce) notify(`Zoom ${Math.round(clamped * 100)}%`);
    },
    [notify],
  );

  // Restore saved zoom on startup
  useEffect(() => {
    if (zoomRef.current !== 1) {
      void setNativeZoom(zoomRef.current);
    }
  }, []);

  // Track macOS/OS light & dark mode live for `appearance_mode: "system"`
  useEffect(() => {
    if (typeof window === "undefined" || !window.matchMedia) return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (e: MediaQueryListEvent) => setOsPrefersDark(e.matches);
    setOsPrefersDark(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const handleNewThread = useCallback(
    async (projectId: string) => {
      try {
        const viewedBefore = wantedThreadRef.current;
        const thr = await api.createThread({ project_id: projectId });
        threadCacheRef.current.set(thr.id, {
          thread: thr,
          artifacts: [],
          compact: false,
          includeThoughts: true,
          fetchedAt: Date.now(),
        });
        setThreads(await api.listThreads());
        // Creating a worktree can take a while; don't pull the user out of a thread opened meanwhile
        if (wantedThreadRef.current === viewedBefore) await openThread(thr.id);
        else notify("New thread is ready in the sidebar");
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed creating thread");
      }
    },
    [openThread, notify],
  );

  const finishAddProject = useCallback(
    async (pathStr: string) => {
      try {
        const proj = await api.addProject(pathStr.trim());
        const list = await api.listProjects();
        setProjects(list);
        setAddFolderOpen(false);
        notify(`Added ${proj.name}`);
        await handleNewThread(proj.id);
      } catch (err) {
        notify(err instanceof Error ? err.message : "Could not add folder");
      }
    },
    [handleNewThread, notify],
  );

  const handleRunProjectScript = useCallback(
    async (script: ProjectScript, approveFirst = false) => {
      const thr = activeThreadRef.current;
      if (!thr) return;
      try {
        const res = await api.runProjectScript(thr.id, script.id, approveFirst);
        setTerminalOpen(true);
        setTermTab("shell");
        await refreshActiveDetails(thr.id);
        notify(
          res.ok
            ? `${script.name} completed (exit 0)`
            : `${script.name} exited ${res.exit_code}`,
        );
      } catch (err) {
        notify(err instanceof Error ? err.message : `Failed running ${script.name}`);
      }
    },
    [notify, refreshActiveDetails],
  );

  // Customizable keyboard shortcuts (driven by ~/.one-ai-company-ofch/keybindings.json)
  useEffect(() => {
    const effectiveBindings = buildEffectiveKeybindings(keybindings);
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName || "";
      const isEditable =
        tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || Boolean(target?.isContentEditable);
      const isComposer = Boolean(composerRef.current && target === composerRef.current);
      const ctx: KeybindingContext = {
        composerFocus: isComposer,
        composerEmpty: prompt.trim().length === 0,
        editableFocus: isEditable,
        terminalOpen,
        inspectorOpen,
        sidebarOpen,
        turnRunning: activeThreadRef.current?.status === "running",
        modalOpen: settingsOpen || cmdkOpen || quickThemeOpen || addFolderOpen || remoteModalOpen,
        isMac: IS_MAC,
      };
      const command = matchKeybinding(e, effectiveBindings, ctx);
      if (!command) {
        if (
          (e.metaKey || e.ctrlKey) &&
          e.key.toLowerCase() === "g" &&
          !e.shiftKey &&
          !ctx.modalOpen &&
          activeThreadRef.current &&
          activeThreadRef.current.turns > 0 &&
          (!inspectorOpen || inspectorTab !== "context")
        ) {
          e.preventDefault();
          setZenMode(false);
          setInspectorOpen(true);
          setInspectorTab("context");
          setTurnPickerOpenSignal((n) => n + 1);
        }
        return;
      }

      if (command.startsWith("script.") && command.endsWith(".run")) {
        const scriptId = command.slice("script.".length, -".run".length);
        const script = activeProjectConfig?.approved
          ? activeProjectConfig.config?.scripts.find((s) => s.id === scriptId)
          : undefined;
        if (script) {
          e.preventDefault();
          void handleRunProjectScript(script);
        }
        return;
      }

      switch (command) {
        case "zoom_in":
          e.preventDefault();
          void applyZoom(zoomRef.current + 0.1);
          break;
        case "zoom_out":
          e.preventDefault();
          void applyZoom(zoomRef.current - 0.1);
          break;
        case "zoom_reset":
          e.preventDefault();
          void applyZoom(1);
          break;
        case "command_palette":
          e.preventDefault();
          setCmdkOpen((v) => !v);
          break;
        case "settings":
          e.preventDefault();
          setSettingsOpen((v) => !v);
          break;
        case "theme_picker":
          e.preventDefault();
          setQuickThemeOpen((v) => !v);
          break;
        case "cycle_appearance":
          e.preventDefault();
          void cycleAppearanceMode();
          break;
        case "toggle_sidebar":
          e.preventDefault();
          setZenMode(false);
          setSidebarOpen((v) => !v);
          break;
        case "toggle_inspector":
          e.preventDefault();
          setZenMode(false);
          setInspectorOpen((v) => !v);
          break;
        case "toggle_terminal":
          e.preventDefault();
          setZenMode(false);
          setTerminalOpen((v) => !v);
          break;
        case "toggle_diff":
          e.preventDefault();
          setZenMode(false);
          setInspectorOpen(true);
          setInspectorTab("diff");
          if (activeIdRef.current) refreshDiff(activeIdRef.current);
          break;
        case "toggle_zen_mode":
          e.preventDefault();
          toggleZenMode();
          break;
        case "toggle_voice":
          e.preventDefault();
          setVoiceOpen((v) => !v);
          break;
        case "new_thread":
          if (projects[0]) {
            e.preventDefault();
            handleNewThread(activeThreadRef.current?.project_id || projects[0].id);
          }
          break;
        case "focus_composer":
          e.preventDefault();
          composerRef.current?.focus();
          break;
        case "next_thread":
        case "prev_thread": {
          const visible = threadsRef.current.filter((t) => !t.archived);
          if (visible.length > 1) {
            e.preventDefault();
            const curIdx = visible.findIndex((t) => t.id === activeIdRef.current);
            const delta = command === "next_thread" ? 1 : -1;
            const nextIdx = (curIdx + delta + visible.length) % visible.length;
            setActiveAgent(null);
            void openThread(visible[nextIdx].id);
          }
          break;
        }
        case "abort_run":
          if (activeThreadRef.current?.status === "running") {
            e.preventDefault();
            void api.abortThread(activeThreadRef.current.id).catch(() => {});
            notify("Stopping agent run…");
          }
          break;
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [
    projects,
    applyZoom,
    keybindings,
    prompt,
    settings,
    terminalOpen,
    inspectorOpen,
    inspectorTab,
    sidebarOpen,
    settingsOpen,
    cmdkOpen,
    quickThemeOpen,
    addFolderOpen,
    remoteModalOpen,
    activeProjectConfig,
    handleRunProjectScript,
    notify,
    openThread,
  ]);

  const handleAddProject = useCallback(async () => {
    const picked = await nativePickFolder();
    if (picked) {
      await finishAddProject(picked);
      return;
    }
    setFolderPathInput("");
    setAddFolderOpen(true);
  }, [finishAddProject]);

  const handleAddReadonlyFolder = useCallback(
    async (projectId: string, pathStr?: string) => {
      let target = pathStr?.trim();
      if (!target) {
        const picked = await nativePickFolder();
        if (picked) {
          target = picked;
        } else {
          const entered = window.prompt("Path to read-only reference folder:");
          if (!entered || !entered.trim()) return;
          target = entered.trim();
        }
      }
      try {
        const updated = await api.addReadonlyFolder(projectId, target);
        threadCacheRef.current.clear();
        setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
        const cur = activeThreadRef.current;
        if (cur && cur.project_id === projectId) {
          await refreshActiveDetails(cur.id, { force: true });
        }
        const base = target.split("/").filter(Boolean).pop() || target;
        notify(`Attached read-only folder: ${base}`);
      } catch (e) {
        notify(String(e));
      }
    },
    [refreshActiveDetails, notify],
  );

  const handleRemoveReadonlyFolder = useCallback(
    async (projectId: string, pathStr: string) => {
      try {
        const updated = await api.removeReadonlyFolder(projectId, pathStr);
        threadCacheRef.current.clear();
        setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
        const cur = activeThreadRef.current;
        if (cur && cur.project_id === projectId) {
          await refreshActiveDetails(cur.id, { force: true });
        }
        notify("Removed read-only folder");
      } catch (e) {
        notify(String(e));
      }
    },
    [refreshActiveDetails, notify],
  );

  const finishDeleteProject = useCallback(
    async (proj: Project) => {
      try {
        await api.deleteProject(proj.id);
        threadCacheRef.current.clear();
        transcriptCacheRef.current.clear();
        diffCacheRef.current.clear();
        setPendingDeleteProject(null);
        const [nextProjects, nextThreads] = await Promise.all([api.listProjects(), api.listThreads()]);
        setProjects(nextProjects);
        setThreads(nextThreads);
        if (activeThreadRef.current?.project_id === proj.id) {
          closeThread();
          setLiveActivity(null);
          if (nextThreads[0]) {
            await openThread(nextThreads[0].id);
          }
        }
        notify(`Removed ${proj.name} from sidebar (local files untouched)`);
      } catch (err) {
        notify(err instanceof Error ? err.message : "Could not remove folder");
      }
    },
    [closeThread, openThread, notify],
  );

  const handleRequestDeleteProject = useCallback(
    (proj: Project, threadCount: number) => {
      if (threadCount === 0) {
        void finishDeleteProject(proj);
        return;
      }
      setPendingDeleteProject({ project: proj, threadCount });
    },
    [finishDeleteProject],
  );

  useEffect(() => {
    if (!pendingDeleteThreads || deletingThreads) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPendingDeleteThreads(null);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [pendingDeleteThreads, deletingThreads]);

  const handleBulkPinThreads = useCallback(
    async (threadIds: string[], pinned: boolean) => {
      if (threadIds.length === 0) return;
      const results = await Promise.allSettled(
        threadIds.map((id) => api.patchThread(id, { pinned })),
      );
      threadIds.forEach((id) => threadCacheRef.current.invalidate(id));
      const succeeded = results.filter((r) => r.status === "fulfilled").length;
      const failed = results.length - succeeded;
      const next = await api.listThreads().catch(() => null);
      if (next) setThreads(next);
      const curActive = activeIdRef.current;
      if (curActive && threadIds.includes(curActive)) {
        await refreshActiveDetails(curActive, { force: true });
      }
      if (succeeded > 0) {
        const noun = succeeded === 1 ? "thread" : "threads";
        const base = pinned ? `Pinned ${succeeded} ${noun} to top` : `Unpinned ${succeeded} ${noun}`;
        notify(failed > 0 ? `${base} (${failed} failed)` : base);
      } else if (failed > 0) {
        notify("Failed updating selected threads");
      }
    },
    [refreshActiveDetails, notify],
  );

  const handleBulkArchiveThreads = useCallback(
    async (threadIds: string[], archived: boolean) => {
      if (threadIds.length === 0) return;
      const results = await Promise.allSettled(
        threadIds.map((id) => api.patchThread(id, { archived })),
      );
      const succeededIds = new Set<string>();
      results.forEach((r, idx) => {
        if (r.status === "fulfilled") {
          succeededIds.add(threadIds[idx]);
          threadCacheRef.current.invalidate(threadIds[idx]);
        }
      });
      const succeeded = succeededIds.size;
      const failed = results.length - succeeded;
      const next = await api.listThreads().catch(() => null);
      if (next) setThreads(next);
      const curActive = activeIdRef.current;
      if (archived && curActive && succeededIds.has(curActive)) {
        const nextActive = (next || []).find((t) => !t.archived && !succeededIds.has(t.id));
        if (nextActive) {
          await openThread(nextActive.id);
        } else {
          closeThread();
        }
      } else if (curActive && succeededIds.has(curActive)) {
        await refreshActiveDetails(curActive, { force: true });
      }
      if (succeeded > 0) {
        const noun = succeeded === 1 ? "thread" : "threads";
        const base = archived
          ? `Archived ${succeeded} ${noun} (${succeeded === 1 ? "session" : "sessions"} preserved)`
          : `Restored ${succeeded} ${noun} from archive`;
        notify(failed > 0 ? `${base} (${failed} failed)` : base);
      } else if (failed > 0) {
        notify(archived ? "Failed archiving selected threads" : "Failed restoring selected threads");
      }
    },
    [openThread, closeThread, refreshActiveDetails, notify],
  );

  async function finishBulkDeleteThreads(targets: Thread[]) {
    if (targets.length === 0 || deletingThreads) return;
    setDeletingThreads(true);
    try {
      const ids = targets.map((t) => t.id);
      const results = await Promise.allSettled(ids.map((id) => api.deleteThread(id)));
      const deletedIds = new Set<string>();
      results.forEach((r, idx) => {
        if (r.status === "fulfilled") {
          const id = ids[idx];
          deletedIds.add(id);
          threadCacheRef.current.invalidate(id);
          transcriptCacheRef.current.delete(id);
          diffCacheRef.current.delete(id);
        }
      });
      const succeeded = deletedIds.size;
      const failed = results.length - succeeded;
      setPendingDeleteThreads(null);
      const next = await api.listThreads().catch(() => null);
      if (next) setThreads(next);
      const curActive = activeIdRef.current;
      if (curActive && deletedIds.has(curActive)) {
        closeThread();
        setLiveActivity(null);
        const nextActive = (next || []).find((t) => !t.archived) || (next || [])[0];
        if (nextActive) await openThread(nextActive.id);
      }
      if (succeeded > 0) {
        const noun = succeeded === 1 ? "thread" : "threads";
        notify(failed > 0 ? `Deleted ${succeeded} ${noun} (${failed} failed)` : `Deleted ${succeeded} ${noun}`);
      } else if (failed > 0) {
        notify("Failed deleting selected threads");
      }
    } finally {
      setDeletingThreads(false);
    }
  }

  async function handleAddThreadFolder(pathStr?: string, access: "ro" | "rw" = "rw") {
    if (!activeThread) return;
    let target = pathStr?.trim();
    if (!target) {
      const picked = await nativePickFolder();
      if (picked) {
        target = picked;
      } else {
        const entered = window.prompt("Path to folder to attach to this thread:");
        if (!entered || !entered.trim()) return;
        target = entered.trim();
      }
    }
    try {
      const updated = await api.addThreadFolder(activeThread.id, { path: target, access });
      threadCacheRef.current.patchThread(updated.id, (prev) => ({ ...prev, ...updated }));
      setActiveThread((prev) => (prev?.id === updated.id ? { ...prev, ...updated } : prev));
      setThreads(await api.listThreads());
      const base = target.split("/").filter(Boolean).pop() || target;
      notify(`Attached ${base} (${access === "rw" ? "Read + Write" : "Read-only"})`);
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed attaching folder");
    }
  }

  async function handleToggleThreadFolderAccess(pathStr: string, nextAccess: "ro" | "rw") {
    if (!activeThread) return;
    try {
      const updated = await api.patchThreadFolder(activeThread.id, { path: pathStr, access: nextAccess });
      threadCacheRef.current.patchThread(updated.id, (prev) => ({ ...prev, ...updated }));
      setActiveThread((prev) => (prev?.id === updated.id ? { ...prev, ...updated } : prev));
      setThreads(await api.listThreads());
      const base = pathStr.split("/").filter(Boolean).pop() || pathStr;
      notify(`${base} → ${nextAccess === "rw" ? "Read + Write" : "Read-only (Seatbelt)"}`);
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed updating folder access");
    }
  }

  async function handleRemoveThreadFolder(pathStr: string) {
    if (!activeThread) return;
    try {
      const updated = await api.removeThreadFolder(activeThread.id, pathStr);
      threadCacheRef.current.patchThread(updated.id, (prev) => ({ ...prev, ...updated }));
      setActiveThread((prev) => (prev?.id === updated.id ? { ...prev, ...updated } : prev));
      setThreads(await api.listThreads());
      const base = pathStr.split("/").filter(Boolean).pop() || pathStr;
      notify(`Detached ${base} from thread`);
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed detaching folder");
    }
  }

  const refreshThreadSkillsIfStale = useCallback(
    (threadId: string | undefined, force = false) => {
      if (!threadId) return;
      const now = Date.now();
      const prev = lastSkillsRefreshRef.current;
      if (!force && prev.threadId === threadId && now - prev.at < 4000) return;
      const thr =
        activeThreadRef.current?.id === threadId
          ? activeThreadRef.current
          : threadsRef.current.find((t) => t.id === threadId);
      if (thr) {
        syncSkillsForThread(thr, force);
        return;
      }
      lastSkillsRefreshRef.current = { threadId, at: now };
      api
        .getSkills(threadId, force ? { refresh: true } : undefined)
        .then((list) => {
          if (wantedThreadRef.current === threadId) setSkills(list);
        })
        .catch(() => {});
    },
    [syncSkillsForThread],
  );

  const composerTrigger = useMemo(
    () => detectComposerTrigger(prompt, composerCursor),
    [prompt, composerCursor],
  );
  const composerTriggerKey = composerTrigger
    ? `${composerTrigger.kind}:${composerTrigger.rangeStart}:${composerTrigger.query}`
    : null;
  const composerMenuOpen = Boolean(
    activeThread && composerTrigger && dismissedTriggerKey !== composerTriggerKey,
  );
  const composerMenuItems = useMemo(
    () => (composerMenuOpen ? buildComposerMenuItems(composerTrigger, skills) : []),
    [composerMenuOpen, composerTrigger, skills],
  );
  const clampedSlashIdx =
    composerMenuItems.length > 0 ? Math.min(slashActiveIdx, composerMenuItems.length - 1) : 0;

  useEffect(() => {
    setSlashActiveIdx(0);
  }, [composerTriggerKey]);

  useEffect(() => {
    if (composerMenuOpen && activeThread?.id) {
      setSkillsOpen(false);
      refreshThreadSkillsIfStale(activeThread.id);
    }
  }, [composerMenuOpen, activeThread?.id, refreshThreadSkillsIfStale]);

  useEffect(() => {
    setDismissedTriggerKey(null);
    setSlashActiveIdx(0);
  }, [activeThread?.id]);

  const executeDesktopSlashCommand = useCallback(
    (command: DesktopSlashCommandId) => {
      switch (command) {
        case "new":
          if (activeThread?.project_id) {
            void handleNewThread(activeThread.project_id);
          }
          break;
        case "skills":
          setSkillsOpen(true);
          refreshThreadSkillsIfStale(activeThread?.id, true);
          break;
        case "terminal":
          setTerminalOpen((v) => !v);
          break;
        case "inspector":
          setInspectorOpen((v) => !v);
          break;
        case "trust":
          void toggleTrustMode();
          break;
        case "settings":
          openSettings("general");
          break;
      }
    },
    [activeThread?.id, activeThread?.project_id, openSettings, refreshThreadSkillsIfStale, settings?.trust_mode],
  );

  const handleSelectComposerMenuItem = useCallback(
    (item: ComposerMenuItem) => {
      if (!composerTrigger) return;
      if (item.type === "slash-command") {
        const next = replaceTriggerRange(prompt, composerTrigger.rangeStart, composerTrigger.rangeEnd, "");
        setPrompt(next.text.trimStart());
        setComposerCursor(0);
        setDismissedTriggerKey(null);
        executeDesktopSlashCommand(item.command);
        return;
      }
      const replacement = skillReplacementText(composerTrigger, item);
      const next = replaceTriggerRange(
        prompt,
        composerTrigger.rangeStart,
        composerTrigger.rangeEnd,
        replacement,
      );
      setPrompt(next.text);
      setComposerCursor(next.cursor);
      setDismissedTriggerKey(null);
      setSlashActiveIdx(0);
      requestAnimationFrame(() => {
        const ta = composerRef.current;
        if (ta) {
          ta.focus();
          ta.setSelectionRange(next.cursor, next.cursor);
        }
      });
    },
    [composerTrigger, executeDesktopSlashCommand, prompt],
  );

  const insertSkillFromPopover = useCallback(
    (skill: SkillItem) => {
      if (skill.user_invocable === false) return;
      const trimmed = prompt.trim();
      const collides = ["new", "skills", "terminal", "inspector", "trust", "settings"].includes(
        skill.name.toLowerCase(),
      );
      const nextText =
        trimmed.length === 0
          ? `${collides ? "/skill:" : "/"}${skill.name} `
          : `${prompt.trimEnd()} $${skill.name} `;
      setPrompt(nextText);
      setComposerCursor(nextText.length);
      setSkillsOpen(false);
      setDismissedTriggerKey(null);
      requestAnimationFrame(() => {
        const ta = composerRef.current;
        if (ta) {
          ta.focus();
          ta.setSelectionRange(nextText.length, nextText.length);
        }
      });
    },
    [prompt],
  );

  const handleMcpAppUpdateContext = useCallback((viewId: string, items: McpAppContextAttachment[]) => {
    setMcpAppContexts((prev) => {
      if (items.length === 0) {
        if (!(viewId in prev)) return prev;
        const { [viewId]: _, ...rest } = prev;
        return rest;
      }
      return { ...prev, [viewId]: items };
    });
  }, []);

  const handleMcpAppSendMessage = useCallback(
    async (text: string): Promise<boolean> => {
      const thr = activeThreadRef.current;
      if (!thr) return false;
      const trimmed = text.trim();
      if (!trimmed) return false;
      try {
        const mode: "send" | "queue" | "steer" = thr.status === "running" ? "steer" : "send";
        await api.sendMessage(thr.id, {
          prompt: trimmed,
          mode,
          model: activeModelRef.current || thr.model,
          effort: activeEffortRef.current || thr.effort,
        });
        await refreshActiveDetails(thr.id);
        requestAnimationFrame(() => scrollToBottom(true));
        return true;
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed sending MCP App message");
        return false;
      }
    },
    [notify, refreshActiveDetails, scrollToBottom],
  );

  async function handleSend(mode: "send" | "queue" | "steer") {
    if (!activeThread) return;
    if (attachments.length === 0 && attachedFiles.length === 0) {
      const trimmedCmd = prompt.trim().toLowerCase();
      const desktopCmdMatch = /^\/(new|skills|terminal|inspector|trust|settings)$/.exec(trimmedCmd);
      if (desktopCmdMatch) {
        setPrompt("");
        setComposerCursor(0);
        setDismissedTriggerKey(null);
        executeDesktopSlashCommand(desktopCmdMatch[1] as DesktopSlashCommandId);
        return;
      }
    }
    if (!cloudStatus?.signed_in) {
      setOnboardingDismissed(false);
      notify("Sign in to One AI Company to run agents");
      return;
    }
    const appCtxEntries = Object.values(mcpAppContexts).flat();
    const appCtxText = appCtxEntries.map((c) => c.text).filter(Boolean);
    const text = [...appCtxText, ...attachments, prompt.trim()].filter(Boolean).join("\n\n");
    if (!text && attachedFiles.length === 0) return;
    const attNames = attachedFiles.map((f) => f.name);
    const draft = { prompt, attachments, attachedFiles, mcpAppContexts };
    setPrompt("");
    setComposerCursor(0);
    setDismissedTriggerKey(null);
    setAttachments([]);
    setAttachedFiles([]);
    setMcpAppContexts({});
    stickToBottomRef.current = true;
    try {
      const res = await api.sendMessage(activeThread.id, {
        prompt: text,
        mode,
        model: activeModelRef.current || activeThread.model,
        effort: activeEffortRef.current || activeThread.effort,
        attachments: attNames.length > 0 ? attNames : undefined,
      });
      if (res.steered) notify("Steered active run");
      else if (res.queued) notify("Queued follow-up prompt");
      await refreshActiveDetails(activeThread.id);
      requestAnimationFrame(() => scrollToBottom(true));
    } catch (err) {
      // Give the unsent message back unless something new was typed meanwhile
      setPrompt((cur) => cur || draft.prompt);
      setAttachments((cur) => (cur.length > 0 ? cur : draft.attachments));
      setMcpAppContexts((cur) => (Object.keys(cur).length > 0 ? cur : draft.mcpAppContexts));
      if (wantedThreadRef.current === activeThread.id) {
        setAttachedFiles((cur) => (cur.length > 0 ? cur : draft.attachedFiles));
      }
      notify(err instanceof Error ? err.message : "Failed sending message");
    }
  }

  const fmtBytes = (n: number) => {
    if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
    if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${n} B`;
  };

  const uploadDroppedPaths = useCallback(
    async (paths: string[]) => {
      const tid = activeIdRef.current;
      if (!tid || paths.length === 0) return;
      let added = 0;
      for (const p of paths.slice(0, 12)) {
        try {
          const uploaded = await api.uploadThreadAttachment(tid, { source_path: p });
          if (wantedThreadRef.current !== tid) return;
          setAttachedFiles((prev) => (prev.some((x) => x.name === uploaded.name) ? prev : [...prev, uploaded].slice(-24)));
          added += 1;
        } catch (err) {
          notify(err instanceof Error ? err.message : "Failed attaching file");
        }
      }
      if (added > 0) {
        notify(added === 1 ? "Attached file" : `Attached ${added} files`);
      }
    },
    [notify],
  );

  const uploadBrowserFiles = useCallback(
    async (files: File[]) => {
      const tid = activeIdRef.current;
      if (!tid || files.length === 0) return;
      let added = 0;
      for (const f of files.slice(0, 12)) {
        try {
          const dataUrl = await new Promise<string>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(String(reader.result || ""));
            reader.onerror = () => reject(new Error("Could not read file"));
            reader.readAsDataURL(f);
          });
          const uploaded = await api.uploadThreadAttachment(tid, {
            name: f.name || "attachment.bin",
            mime_type: f.type || undefined,
            data_base64: dataUrl,
          });
          if (wantedThreadRef.current !== tid) return;
          setAttachedFiles((prev) => (prev.some((x) => x.name === uploaded.name) ? prev : [...prev, uploaded].slice(-24)));
          added += 1;
        } catch (err) {
          notify(err instanceof Error ? err.message : "Failed attaching file");
        }
      }
      if (added > 0) {
        notify(added === 1 ? "Attached file" : `Attached ${added} files`);
      }
    },
    [notify],
  );

  const attachLargeTextPaste = useCallback(
    async (text: string) => {
      const tid = activeIdRef.current;
      if (!tid) return;
      const bytes = new Blob([text]).size;
      try {
        const uploaded = await api.uploadThreadAttachment(tid, {
          name: "pasted-text.txt",
          mime_type: "text/plain",
          text_content: text,
        });
        if (wantedThreadRef.current !== tid) return;
        setAttachedFiles((prev) => [...prev, uploaded].slice(-24));
        notify(`Large paste (${fmtBytes(bytes)}) attached as pasted-text.txt to save tokens`);
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed attaching pasted text");
      }
    },
    [notify],
  );

  // Native macOS Tauri v2 file drag-and-drop listener (any file from Finder, Desktop, Screenshots)
  useEffect(() => {
    if (!isTauri()) return;
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    void import("@tauri-apps/api/webview")
      .then(async ({ getCurrentWebview }) => {
        const stop = await getCurrentWebview().onDragDropEvent((ev) => {
          if (cancelled) return;
          if (!activeIdRef.current) return;
          if (ev.payload.type === "enter") {
            setIsDraggingFiles(true);
          } else if (ev.payload.type === "leave") {
            setIsDraggingFiles(false);
          } else if (ev.payload.type === "drop") {
            setIsDraggingFiles(false);
            const paths = ev.payload.paths || [];
            if (paths.length > 0) {
              void uploadDroppedPaths(paths);
            }
          }
        });
        if (cancelled) {
          stop();
        } else {
          unlisten = stop;
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [uploadDroppedPaths]);

  useEffect(() => {
    setAttachedFiles((prev) => (prev.length === 0 ? prev : []));
  }, [activeThread?.id]);

  async function approveMcpChange(threadId: string, apr: Thread["pending_approval"], always: boolean) {
    if (!apr) return;
    setApprovingId(apr.id);
    try {
      const res = await api.approveHostCommand(threadId, apr.id, always);
      notify(
        res.running
          ? `${apr.tool} is still running`
          : res.ok
            ? `${apr.tool} done: agent continuing`
            : `${apr.tool} failed: agent continuing`,
      );
      await refreshActiveDetails(threadId);
    } catch (err) {
      notify(err instanceof Error ? err.message : "Approval failed");
    } finally {
      setApprovingId(null);
    }
  }

  async function toggleTrustMode(forceValue?: boolean) {
    const next = typeof forceValue === "boolean" ? forceValue : !settings?.trust_mode;
    try {
      const updated = await api.patchSettings({ trust_mode: next });
      setSettings(updated);
      notify(
        next
          ? "Trust Mode ON: host CLI credentials (gh, gcloud, ssh, aws) run without approval prompts"
          : "Sandboxed Mode ON: host credentials require per-command approval",
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed updating Trust Mode");
    }
  }

  const effectiveActiveTheme = resolveEffectiveTheme(settings, osPrefersDark);

  useEffect(() => {
    if (!settings) return;
    const resolved = resolveEffectiveTheme(settings, osPrefersDark);
    if (resolved.mode === "dark") {
      lastDarkThemeRef.current = resolved.id;
    } else {
      lastLightThemeRef.current = resolved.id;
    }
    applyThemeToDocument(resolved);
    applyTypographyAndDensity({
      fontSans: settings.font_sans,
      fontMono: settings.font_mono,
      fontComposer: settings.font_composer,
      fontSizeUi: settings.font_size_ui,
      fontSizeCode: settings.font_size_code,
      fontSizeComposer: settings.font_size_composer,
      density: settings.ui_density,
      chatWidth: settings.chat_width,
      sidebarWidth: settings.sidebar_width,
      inspectorWidth: settings.inspector_width,
      terminalHeight: settings.terminal_height,
    });
  }, [
    settings?.theme,
    settings?.appearance_mode,
    settings?.theme_light,
    settings?.theme_dark,
    settings?.custom_themes,
    settings?.font_sans,
    settings?.font_mono,
    settings?.font_composer,
    settings?.font_size_ui,
    settings?.font_size_code,
    settings?.font_size_composer,
    settings?.ui_density,
    settings?.chat_width,
    settings?.sidebar_width,
    settings?.inspector_width,
    settings?.terminal_height,
    osPrefersDark,
  ]);

  const startPaneResize = useCallback(
    (panel: "sidebar" | "inspector" | "terminal", e: React.PointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      const root = document.documentElement;
      const isRightTerm = panel === "terminal" && (settings?.terminal_position || "bottom") === "right";
      const isHorizontal = panel === "terminal" && !isRightTerm;
      const startX = e.clientX;
      const startY = e.clientY;
      const targetEl =
        panel === "sidebar"
          ? document.querySelector<HTMLElement>('[data-slot="sidebar"]')
          : panel === "inspector"
            ? document.querySelector<HTMLElement>('[data-slot="inspector"]')
            : document.querySelector<HTMLElement>('[data-slot="terminal"]');
      const startSize = targetEl
        ? isHorizontal
          ? targetEl.getBoundingClientRect().height
          : targetEl.getBoundingClientRect().width
        : panel === "sidebar"
          ? 256
          : panel === "inspector"
            ? 460
            : isRightTerm
              ? 420
              : 220;

      const min = panel === "sidebar" ? 180 : panel === "inspector" ? 300 : isRightTerm ? 280 : 120;
      const max = panel === "sidebar" ? 480 : panel === "inspector" ? 860 : isRightTerm ? 760 : 560;
      const cssVar =
        panel === "sidebar"
          ? "--sidebar-w"
          : panel === "inspector"
            ? "--inspector-w"
            : isRightTerm
              ? "--terminal-right-w"
              : "--terminal-h";

      let latest = Math.round(startSize);
      document.body.classList.add(isHorizontal ? "is-resizing-row" : "is-resizing-col");

      const onMove = (ev: PointerEvent) => {
        const delta = isHorizontal
          ? startY - ev.clientY
          : panel === "sidebar"
            ? ev.clientX - startX
            : startX - ev.clientX;
        latest = Math.max(min, Math.min(max, Math.round(startSize + delta)));
        root.style.setProperty(cssVar, `${latest}px`);
      };

      const onUp = () => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        document.body.classList.remove("is-resizing-row", "is-resizing-col");
        if (panel === "sidebar") {
          void api.patchSettings({ sidebar_width: latest }).then(setSettings).catch(() => {});
        } else if (panel === "inspector") {
          void api.patchSettings({ inspector_width: latest }).then(setSettings).catch(() => {});
        } else if (!isRightTerm) {
          void api.patchSettings({ terminal_height: latest }).then(setSettings).catch(() => {});
        }
      };

      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
    },
    [settings?.terminal_position],
  );

  const resetPaneSize = useCallback(
    (panel: "sidebar" | "inspector" | "terminal") => {
      if (panel === "sidebar") {
        document.documentElement.style.removeProperty("--sidebar-w");
        void api.patchSettings({ sidebar_width: 0 }).then(setSettings).catch(() => {});
        notify("Sidebar width reset to Auto");
      } else if (panel === "inspector") {
        document.documentElement.style.removeProperty("--inspector-w");
        void api.patchSettings({ inspector_width: 0 }).then(setSettings).catch(() => {});
        notify("Inspector width reset to Auto");
      } else {
        document.documentElement.style.removeProperty("--terminal-h");
        document.documentElement.style.removeProperty("--terminal-right-w");
        void api.patchSettings({ terminal_height: 0 }).then(setSettings).catch(() => {});
        notify("Terminal size reset to Auto");
      }
    },
    [notify],
  );

  async function selectTheme(themeId: string) {
    const resolved = resolveActiveTheme(themeId, settings?.custom_themes);
    applyThemeToDocument(resolved);
    if (settings) {
      const patch: Partial<DeskSettings> = {
        theme: resolved.id,
        ...(resolved.mode === "dark" ? { theme_dark: resolved.id } : { theme_light: resolved.id }),
      };
      if (settings.appearance_mode !== "system") {
        patch.appearance_mode = resolved.mode;
      }
      const updated = await api.patchSettings(patch);
      setSettings(updated);
    }
  }

  async function setAppearanceMode(mode: AppearanceMode) {
    if (!settings) return;
    const patch: Partial<DeskSettings> = { appearance_mode: mode };
    if (mode === "light") patch.theme = settings.theme_light || lastLightThemeRef.current || "light";
    if (mode === "dark") patch.theme = settings.theme_dark || lastDarkThemeRef.current || "dark";
    const updated = await api.patchSettings(patch);
    setSettings(updated);
    notify(`Appearance: ${mode === "system" ? "System (Auto)" : mode === "dark" ? "Dark" : "Light"}`);
  }

  async function cycleAppearanceMode() {
    const cur: AppearanceMode = settings?.appearance_mode || effectiveActiveTheme.mode;
    const order: AppearanceMode[] = ["system", "light", "dark"];
    const next = order[(order.indexOf(cur) + 1) % order.length];
    await setAppearanceMode(next);
  }

  async function toggleTheme() {
    const cur = effectiveActiveTheme;
    const nextId =
      cur.mode === "dark"
        ? resolveActiveTheme(settings?.theme_light || lastLightThemeRef.current, settings?.custom_themes).id
        : resolveActiveTheme(settings?.theme_dark || lastDarkThemeRef.current, settings?.custom_themes).id;
    await selectTheme(nextId);
  }

  async function clearActiveThemeCss() {
    if (!settings) return;
    const target = effectiveActiveTheme;
    if (target.builtin) return;
    const nextCustom = (settings.custom_themes || []).map((t) =>
      t.id === target.id ? { ...t, css: undefined } : t,
    );
    const updated = await api.patchSettings({ custom_themes: nextCustom });
    setSettings(updated);
    notify(`Cleared custom CSS from "${target.name}"`);
  }

  async function resetAppearanceToDefault() {
    if (!settings) return;
    const updated = await api.patchSettings(DEFAULT_APPEARANCE_PATCH);
    setSettings(updated);
    applyThemeToDocument(resolveEffectiveTheme(updated, osPrefersDark));
    applyTypographyAndDensity({
      fontSans: updated.font_sans,
      fontMono: updated.font_mono,
      fontComposer: updated.font_composer,
      fontSizeUi: updated.font_size_ui,
      fontSizeCode: updated.font_size_code,
      fontSizeComposer: updated.font_size_composer,
      density: updated.ui_density,
      chatWidth: updated.chat_width,
      sidebarWidth: updated.sidebar_width,
      inspectorWidth: updated.inspector_width,
      terminalHeight: updated.terminal_height,
    });
    document.documentElement.style.removeProperty("--terminal-right-w");
    notify("Reset theme, fonts, panels, diff view, and sidebar rows to OFCH defaults");
  }

  const scrollAndFlashHistoryNode = useCallback((historyIndex: number, turn: number | null): boolean => {
    const node =
      document.querySelector<HTMLElement>(`[data-hist-idx="${historyIndex}"]`) ||
      (turn ? document.getElementById(`turn-${turn}`) : null);
    if (!node) return false;
    stickToBottomRef.current = false;
    node.scrollIntoView({ behavior: "smooth", block: "center" });
    node.classList.remove("is-jumped");
    void node.offsetWidth;
    node.classList.add("is-jumped");
    return true;
  }, []);

  const handleJumpToSessionMatch = useCallback(
    async (match: SessionSearchMatch) => {
      setActiveAgent(null);
      if (match.turn) setSelectedTurn(match.turn);
      if (activeIdRef.current === match.thread_id) {
        window.requestAnimationFrame(() => {
          scrollAndFlashHistoryNode(match.history_index, match.turn);
        });
        return;
      }
      pendingJumpRef.current = {
        threadId: match.thread_id,
        historyIndex: match.history_index,
        turn: match.turn,
      };
      await openThread(match.thread_id);
    },
    [openThread, scrollAndFlashHistoryNode],
  );

  useEffect(() => {
    const pending = pendingJumpRef.current;
    if (!pending || activeThread?.id !== pending.threadId) return;
    const raf = window.requestAnimationFrame(() => {
      if (scrollAndFlashHistoryNode(pending.historyIndex, pending.turn)) {
        if (pending.turn) setSelectedTurn(pending.turn);
        pendingJumpRef.current = null;
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [activeThread?.id, activeThread?.history?.length, scrollAndFlashHistoryNode]);

  const paletteActions: PaletteAction[] = useMemo(() => {
    if (!cmdkOpen) return [];
    const sortedPaletteThreads = [...threads].sort((a, b) => {
      if (Boolean(a.archived) !== Boolean(b.archived)) return a.archived ? 1 : -1;
      if (Boolean(a.pinned) !== Boolean(b.pinned)) return a.pinned ? -1 : 1;
      return String(b.updated_at || "").localeCompare(String(a.updated_at || ""));
    });

    return [
    // ── Threads & Sessions ──────────────────────────────────────────────
    ...sortedPaletteThreads.map((t) => ({
      id: `thr-${t.id}`,
      category: "threads" as const,
      title: t.title,
      subtitle: `${t.project_name} · ${t.turns || 0} ${t.turns === 1 ? "turn" : "turns"}${t.cost_usd ? ` · $${t.cost_usd.toFixed(2)}` : ""}`,
      keywords: `${t.project_name} ${t.branch || ""} ${t.model || ""} ${t.archived ? "archived" : ""}`,
      hint: t.project_name,
      pinned: Boolean(t.pinned),
      archived: Boolean(t.archived),
      status: t.status,
      isActiveThread: t.id === activeThread?.id,
      run: () => {
        setActiveAgent(null);
        void openThread(t.id);
      },
    })),

    // ── Settings ────────────────────────────────────────────────────────
    {
      id: "settings",
      category: "settings",
      title: "Provider, API Keys & Budget Settings",
      subtitle: "Configure Vertex AI, Gemini, Anthropic, OpenAI, AWS Bedrock & daily caps",
      keywords: "providers keys bedrock vertex anthropic openai budget cap",
      hint: "⌘,",
      run: () => openSettings("general"),
    },
    {
      id: "theme-studio",
      category: "settings",
      title: "Appearance, Open VSX & Theme Studio",
      subtitle: "System light/dark pairing, Open VSX marketplace, custom CSS, local fonts & sidebar rows",
      keywords: "theme custom color palette appearance dark light editor json openvsx css font sidebar",
      hint: "Themes",
      run: () => openSettings("themes"),
    },
    {
      id: "quick-theme-picker",
      category: "settings",
      title: "Change Theme (Quick Live Picker)",
      subtitle: "Preview themes with arrow keys or recover from broken custom CSS",
      keywords: "theme picker switch preview css recover",
      hint: "⌘⌥A",
      run: () => setQuickThemeOpen(true),
    },
    {
      id: "cycle-appearance",
      category: "settings",
      title: `Cycle Appearance Mode (${settings?.appearance_mode || effectiveActiveTheme.mode})`,
      subtitle: "Switch between System auto-follow, Light, and Dark",
      keywords: "appearance system light dark auto cycle",
      hint: "⌘⌥⇧A",
      run: () => void cycleAppearanceMode(),
    },
    {
      id: "reset-appearance-defaults",
      category: "settings",
      title: "Reset Appearance, Panels & Diffs to OFCH Default",
      subtitle: "Restore OFCH Light, default fonts, panel sizes, diff view, and sidebar rows (keeps custom theme files)",
      keywords: "reset default restore theme appearance font layout panels diff css panic recover",
      hint: "Reset",
      run: () => void resetAppearanceToDefault(),
    },
    {
      id: "toggle-zen-mode",
      category: "actions",
      title: zenMode ? "Exit Zen Mode (Restore Panels)" : "Enter Zen Mode (Focus View)",
      subtitle: "Hide Sidebar, Inspector, and Terminal cleanly and restore them with one shortcut",
      keywords: "zen focus distraction free hide panels fullscreen",
      hint: "⌘⇧Z",
      run: () => toggleZenMode(),
    },
    {
      id: "open-diff-inspector",
      category: "actions",
      title: "Open Diff Inspector (Unified / Split)",
      subtitle: "Inspect Git changes with Split/Unified layout, Colorblind palette, and Cmd+F search",
      keywords: "diff git changes split unified panel inspector",
      hint: "⌘⇧D",
      run: () => {
        setZenMode(false);
        setInspectorOpen(true);
        setInspectorTab("diff");
        if (activeIdRef.current) refreshDiff(activeIdRef.current);
      },
    },
    {
      id: "toggle-terminal-dock",
      category: "settings",
      title: `Dock Terminal: ${(settings?.terminal_position || "bottom") === "bottom" ? "Bottom → Right Split" : "Right Split → Bottom"}`,
      subtitle: "Switch terminal drawer between bottom drawer and right-hand split pane",
      keywords: "terminal dock bottom right split panel layout",
      hint: (settings?.terminal_position || "bottom") === "right" ? "Right" : "Bottom",
      run: async () => {
        const nextPos = (settings?.terminal_position || "bottom") === "bottom" ? "right" : "bottom";
        const updated = await api.patchSettings({ terminal_position: nextPos });
        setSettings(updated);
        setTerminalOpen(true);
        notify(`Terminal docked ${nextPos}`);
      },
    },
    {
      id: "keybindings-settings",
      category: "settings",
      title: "Keyboard Shortcuts & Keybindings",
      subtitle: "Remap shortcuts, send key (Enter vs ⌘Enter), and edit keybindings.json",
      keywords: "keybindings shortcuts hotkeys keyboard enter remap",
      hint: "Keys",
      run: () => openSettings("keybindings"),
    },
    ...CHAT_WIDTH_OPTIONS.map((w) => ({
      id: `chat-width-${w.id}`,
      category: "settings" as const,
      title: `Conversation Width: ${w.label}`,
      subtitle: w.meta,
      keywords: `chat width wide full comfortable layout ${w.label}`,
      hint: (settings?.chat_width || "comfortable") === w.id ? "Active" : "Width",
      run: async () => {
        const updated = await api.patchSettings({ chat_width: w.id });
        setSettings(updated);
        notify(`Conversation width: ${w.label}`);
      },
    })),
    {
      id: "trust-mode",
      category: "settings",
      title: `Execution mode: ${settings?.trust_mode ? "Trust (Bypass) → Sandboxed" : "Sandboxed → Trust (Bypass)"}`,
      subtitle: "Toggle host CLI trust mode for gh, gcloud, aws & ssh",
      keywords: "sandbox trust bypass permissions approval",
      hint: settings?.trust_mode ? "Trust ON" : "Sandboxed",
      run: () => void toggleTrustMode(),
    },
    {
      id: "reasoning",
      category: "settings",
      title: `Reasoning traces: ${settings?.show_reasoning ? "On → Hide" : "Off → Show"}`,
      subtitle: "Show or hide model thinking blocks in the conversation stream",
      keywords: "thinking thoughts reasoning traces",
      hint: settings?.show_reasoning ? "Shown" : "Hidden",
      run: async () => {
        if (!settings) return;
        const updated = await api.patchSettings({ show_reasoning: !settings.show_reasoning });
        setSettings(updated);
        notify(`Reasoning ${updated.show_reasoning ? "shown" : "hidden"}`);
      },
    },
    {
      id: "tool_turns",
      category: "settings",
      title: `Tool & turn logs: ${settings?.show_tool_turns ? "On → Hide" : "Off → Show"}`,
      subtitle: "Show or hide intermediate bash tool calls and turn headers",
      keywords: "tools bash turns logs verbose trace",
      hint: settings?.show_tool_turns ? "Shown" : "Hidden",
      run: async () => {
        if (!settings) return;
        const updated = await api.patchSettings({ show_tool_turns: !settings.show_tool_turns });
        setSettings(updated);
        notify(`Tool & turn logs ${updated.show_tool_turns ? "shown" : "hidden"}`);
      },
    },
    {
      id: "full_brand_name",
      category: "settings",
      title: `Brand name: ${settings?.show_full_brand_name ? "Full uncensored → OFCH" : "OFCH → Full uncensored"}`,
      subtitle: "Toggle between short OFCH branding and the full original product name",
      keywords: "brand name ofch title header sfw enterprise full",
      hint: settings?.show_full_brand_name ? "Full" : "OFCH",
      run: async () => {
        if (!settings) return;
        const updated = await api.patchSettings({ show_full_brand_name: !settings.show_full_brand_name });
        setSettings(updated);
        notify(`Brand name set to ${updated.show_full_brand_name ? "One Fucking Cheap Harness" : "OFCH"}`);
      },
    },
    {
      id: "theme",
      category: "settings",
      title: "Toggle Light / Dark Mode",
      subtitle: "Quick-flip between your active light and dark themes",
      keywords: "dark light mode appearance color flip",
      hint: "Theme",
      run: toggleTheme,
    },
    ...getAllThemes(settings?.custom_themes).map((t) => ({
      id: `theme-pick-${t.id}`,
      category: "settings" as const,
      title: `Theme: ${t.name}`,
      subtitle: `${t.builtin ? "Preset" : "Custom"} · ${t.mode}${t.description ? ` · ${t.description}` : ""}`,
      keywords: `theme color palette appearance ${t.name} ${t.mode} ${t.builtin ? "preset" : "custom"}`,
      hint: resolveActiveTheme(settings?.theme, settings?.custom_themes).id === t.id ? "Active" : t.mode,
      run: () => void selectTheme(t.id),
    })),
    ...DENSITY_OPTIONS.map((d) => ({
      id: `density-${d.id}`,
      category: "settings" as const,
      title: `UI Density: ${d.label}`,
      subtitle: d.meta,
      keywords: `density spacing compact comfortable font size typography ${d.label}`,
      hint: (settings?.ui_density || "default") === d.id ? "Active" : "Density",
      run: async () => {
        const updated = await api.patchSettings({ ui_density: d.id });
        setSettings(updated);
        notify(`UI density set to ${d.label}`);
      },
    })),
    {
      id: "reload-themes-folder",
      category: "settings",
      title: "Reload Dotfiles Themes Folder",
      subtitle: "Re-scan ~/.one-ai-company-ofch/themes/*.json for newly added themes",
      keywords: "theme reload dotfiles folder json custom",
      hint: "Themes",
      run: async () => {
        const fresh = await api.reloadThemes();
        setSettings(fresh);
        notify(`Loaded ${fresh.custom_themes?.length || 0} custom themes from folder`);
      },
    },
    { id: "zoom-in", category: "settings", title: "Zoom In UI", keywords: "font size scale bigger", hint: "⌘+", run: () => void applyZoom(zoomRef.current + 0.1) },
    { id: "zoom-out", category: "settings", title: "Zoom Out UI", keywords: "font size scale smaller", hint: "⌘-", run: () => void applyZoom(zoomRef.current - 0.1) },
    { id: "zoom-reset", category: "settings", title: "Reset UI Zoom (100%)", keywords: "default scale zoom", hint: "⌘0", run: () => void applyZoom(1) },

    // ── Workspace & Panels ──────────────────────────────────────────────
    ...(activeProjectConfig?.approved && activeProjectConfig.config?.scripts?.length
      ? activeProjectConfig.config.scripts.map((s) => ({
          id: `script-${s.id}`,
          category: "actions" as const,
          title: `Run Script: ${s.name}`,
          subtitle: s.command,
          keywords: `script ofch.json run ${s.name} ${s.id} ${s.command}`,
          hint: "ofch.json",
          run: () => void handleRunProjectScript(s),
        }))
      : []),
    ...(projects[0]
      ? [{ id: "new-thread", category: "actions" as const, title: `New thread in ${projects[0].name}`, keywords: "create session chat", hint: "⌘⇧O", run: () => handleNewThread(projects[0].id) }]
      : []),
    { id: "toggle-sidebar", category: "actions", title: `${sidebarOpen ? "Hide" : "Show"} Threads Sidebar`, keywords: "panel left navigation drawer threads ⌘b", hint: "⌘T", run: () => setSidebarOpen((v) => !v) },
    { id: "term", category: "actions", title: "Toggle Local Shell / Terminal Drawer", keywords: "bash console command", hint: "⌘J", run: () => setTerminalOpen((v) => !v) },
    { id: "insp", category: "actions", title: "Toggle Inspector (Artifacts / Browser / Context)", keywords: "right panel diff", hint: "⌘D", run: () => setInspectorOpen((v) => !v) },
    { id: "voice", category: "actions", title: "Toggle Hands-Free Voice Director", keywords: "mic audio speak", hint: "⌘⇧V", run: () => setVoiceOpen((v) => !v) },
    { id: "add-proj", category: "actions", title: "Add Project Folder…", keywords: "workspace repo directory", hint: "Workspace", run: handleAddProject },
    {
      id: "open-artifacts",
      category: "actions",
      title: "Open Artifacts Pane",
      keywords: "preview html markdown",
      hint: `${artifacts.length} items`,
      run: () => {
        setInspectorOpen(true);
        setInspectorTab("artifacts");
      },
    },
    {
      id: "open-browser",
      category: "actions",
      title: "Open Live Embedded Browser (CDP)",
      keywords: "chrome webview preview",
      hint: "Chrome",
      run: () => {
        setInspectorOpen(true);
        setInspectorTab("browser");
      },
    },
    {
      id: "cloud-signin",
      category: "actions",
      title: cloudStatus?.signed_in
        ? cloudStatus.user?.role === "owner" || cloudStatus.user?.role === "admin"
          ? "Open One AI Cloud Admin Console ↗"
          : "Open One AI Gateway Portal ↗"
        : "Sign in to One AI Cloud (SSO / Autopilot)",
      keywords: "login account sso org vault",
      hint: cloudStatus?.signed_in ? cloudStatus.org?.name || "Cloud" : "SSO",
      run: () => {
        if (cloudStatus?.signed_in) openExternalUrl(cloudStatus.admin_url);
        else openSignInScreen();
      },
    },
    {
      id: "autopilot-promote",
      category: "actions",
      title: "Promote Repository to 24/7 Cloud Autopilot",
      keywords: "ceo background autonomous",
      hint: "AI CEO",
      run: () => {
        if (!cloudStatus?.signed_in) openSignInScreen();
        else setPromoteProject(projects[0] || null);
      },
    },
  ];
  }, [
    cmdkOpen,
    threads,
    activeThread?.id,
    settings,
    effectiveActiveTheme.mode,
    zenMode,
    activeProjectConfig,
    projects,
    sidebarOpen,
    artifacts.length,
    cloudStatus,
    openThread,
    openSettings,
    toggleZenMode,
    refreshDiff,
    handleRunProjectScript,
    applyZoom,
    notify,
    openSignInScreen,
  ]);

  useEffect(() => {
    setSelectedTurn(null);
  }, [activeThread?.id]);

  // Enumerate microphone devices when Voice Director is opened
  useEffect(() => {
    if (!navigator.mediaDevices?.enumerateDevices) return;
    const refresh = () => {
      navigator.mediaDevices
        .enumerateDevices()
        .then((all) => setVoiceDevices(all.filter((d) => d.kind === "audioinput")))
        .catch(() => {});
    };
    refresh();
    navigator.mediaDevices.addEventListener?.("devicechange", refresh);
    return () => navigator.mediaDevices.removeEventListener?.("devicechange", refresh);
  }, [voiceOpen]);

  const resolveThreadIdForVoice = useCallback((query?: unknown): string | null => {
    const q = typeof query === "string" ? query.trim().toLowerCase() : "";
    if (!q) return activeIdRef.current || threadsRef.current[0]?.id || null;
    const exact = threadsRef.current.find((t) => t.id.toLowerCase() === q);
    if (exact) return exact.id;
    const partial = threadsRef.current.find(
      (t) => t.title.toLowerCase().includes(q) || t.project_name.toLowerCase().includes(q),
    );
    return partial?.id || null;
  }, []);

  const getWorkspaceSnapshotForVoice = useCallback(() => {
    const projs = projectsRef.current.map((p) => `${p.name}(${p.id})`).join(", ");
    const thrs = threadsRef.current
      .slice(0, 8)
      .map((t) => {
        const outcome = latestThreadOutcomesRef.current[t.id];
        const apr = t.pending_approval ? " NEEDS_HOST_APPROVAL" : "";
        return `- ${t.title.slice(0, 50)} [${t.project_name}] id=${t.id} ${t.status}${t.id === activeIdRef.current ? " ACTIVE" : ""}${apr}${outcome ? ` | last: ${outcome.slice(0, 75)}` : ""}`;
      })
      .join("\n");
    return `Projects: ${projs || "none"}\nThreads:\n${thrs || "(none)"}`;
  }, []);

  /**
   * Trust Mode runs what voice prepared right away. Otherwise ask for a click, one card at a time so a
   * card never changes under the cursor.
   */
  const runOrAskForVoice = useCallback(async (request: VoiceRequest): Promise<Record<string, unknown>> => {
    if (trustModeRef.current) {
      const result = await request.run();
      notify(result);
      return {
        ok: true,
        _displayLabel: `${request.confirmLabel} → ${request.target.slice(0, 34)}`,
        _displayDetail: request.detail.slice(0, 110),
        executed: true,
        message: result,
      };
    }
    if (voiceRequestRef.current) {
      return {
        ok: false,
        executed: false,
        error: `Still waiting for the user to click "${voiceRequestRef.current.confirmLabel}" or Dismiss in the app. Ask them to decide on that first.`,
      };
    }
    voiceRequestRef.current = request;
    setVoiceRequest(request);
    return {
      ok: false,
      _displayLabel: `${request.confirmLabel}: needs a click`,
      _displayDetail: request.detail.slice(0, 110),
      executed: false,
      message: `This has NOT happened yet. Ask the user to review the card in the app and click "${request.confirmLabel}".`,
    };
  }, [notify]);

  const settleVoiceRequest = useCallback(
    async (run: boolean) => {
      const request = voiceRequestRef.current;
      if (!request) return;
      let outcome = "DISMISSED by the user. Do not ask again unless they bring it up.";
      if (run) {
        setVoiceRequestBusy(true);
        try {
          outcome = await request.run();
          notify(outcome);
        } catch (err) {
          const msg = err instanceof Error ? err.message : "Failed";
          outcome = `FAILED: ${msg}`;
          notify(msg);
        } finally {
          setVoiceRequestBusy(false);
        }
      }
      voiceRequestRef.current = null;
      setVoiceRequest(null);
      voiceAnnounceRef.current(
        `[APP] ${request.confirmLabel} (${request.target}): ${outcome.slice(0, 300)}`,
        `${request.confirmLabel}: ${run ? outcome.slice(0, 60) : "dismissed"}`,
      );
    },
    [notify],
  );

  const handleVoiceTool = useCallback(
    async (call: VoiceToolInvocation): Promise<Record<string, unknown>> => {
      const args = call.args || {};

      switch (call.name) {
        case "list_workspace": {
          // Serve instantaneously from SSE-synced refs (~1ms instead of 650ms git-status sweep)
          let projs = projectsRef.current;
          let thrs = threadsRef.current;
          if (projs.length === 0 && thrs.length === 0) {
            [projs, thrs] = await Promise.all([api.listProjects(), api.listThreads()]);
            setProjects(projs);
            setThreads(thrs);
          } else {
            void api.listThreads().then(setThreads).catch(() => {});
          }
          return {
            ok: true,
            _displayLabel: `list_workspace (${thrs.length} threads)`,
            active_thread_id: activeIdRef.current,
            projects: projs.map((p) => ({ id: p.id, name: p.name, branch: p.branch })),
            threads: thrs.slice(0, 12).map((t) => ({
              id: t.id,
              title: t.title.slice(0, 60),
              project: t.project_name,
              status: t.status,
              branch: t.branch,
              turns: t.turns,
              active: t.id === activeIdRef.current,
              ...(t.pending_approval
                ? { pending_approval: { command: t.pending_approval.command.slice(0, 120), reason: t.pending_approval.reason } }
                : {}),
              ...(latestThreadOutcomesRef.current[t.id] ? { last_outcome: latestThreadOutcomesRef.current[t.id] } : {}),
            })),
            cloud_agents: cloudAgentsRef.current.slice(0, 8).map((a) => ({
              slug: a.slug,
              name: a.name,
              status: a.status,
            })),
          };
        }

        case "get_thread_status": {
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No matching thread found." };
          const [thr, diffRes, artsRes] = await Promise.all([
            api.getThread(tid),
            api.getDiff(tid).catch(() => null),
            api.listArtifacts(tid).catch(() => ({ artifacts: [] })),
          ]);
          const recentTurns = (thr.history || [])
            .filter((h) => h.kind === "turn")
            .slice(-2)
            .map((h) => ({
              turn: h.turn,
              text: (h.text || "").slice(0, 220),
              tools_count: h.tools?.length || 0,
            }));
          const artNames = (artsRes.artifacts || []).slice(0, 5).map((a) => a.name);
          return {
            ok: true,
            _displayLabel: `status → ${thr.title.slice(0, 36)}`,
            id: thr.id,
            title: thr.title,
            project: thr.project_name,
            status: thr.status,
            branch: thr.branch,
            dirty_files_count: diffRes?.files?.length ?? 0,
            turns: thr.turns,
            cost_usd: thr.cost_usd,
            pr_url: thr.pr_url || null,
            artifacts: artNames,
            pending_approval: thr.pending_approval
              ? { id: thr.pending_approval.id, command: thr.pending_approval.command.slice(0, 160), reason: thr.pending_approval.reason }
              : null,
            steps: thr.steps || [],
            recent_turns: recentTurns,
          };
        }

        case "create_thread": {
          const projQuery = typeof args.project === "string" ? args.project.trim().toLowerCase() : "";
          const proj =
            (projQuery
              ? projectsRef.current.find(
                  (p) => p.id.toLowerCase() === projQuery || p.name.toLowerCase().includes(projQuery),
                )
              : null) ||
            projectsRef.current.find((p) => p.id === activeThreadRef.current?.project_id) ||
            projectsRef.current[0];
          if (!proj) return { ok: false, error: "No project folders added yet. Add a project folder first." };
          const thr = await api.createThread({
            project_id: proj.id,
            title: typeof args.title === "string" && args.title.trim() ? args.title.trim() : undefined,
            workspace_mode:
              args.workspace_mode === "worktree" || args.workspace_mode === "local"
                ? args.workspace_mode
                : undefined,
            model: typeof args.model === "string" ? args.model : undefined,
            effort: typeof args.effort === "string" ? args.effort : undefined,
          });
          setActiveAgent(null);

          const initialPrompt = typeof args.initial_prompt === "string" ? args.initial_prompt.trim() : "";
          let dispatched = false;
          if (initialPrompt) {
            await api.sendMessage(thr.id, {
              prompt: initialPrompt,
              mode: "send",
              model: thr.model,
              effort: thr.effort,
            });
            dispatched = true;
          }
          // Non-blocking UI refresh keeps Voice turnaround snappy
          void api.listThreads().then(setThreads).catch(() => {});
          void openThread(thr.id);
          return {
            ok: true,
            _displayLabel: `create_thread → ${proj.name}: ${thr.title.slice(0, 28)}`,
            _displayDetail: initialPrompt ? `"${initialPrompt.slice(0, 110)}"` : undefined,
            thread_id: thr.id,
            title: thr.title,
            project: proj.name,
            branch: thr.branch,
            started: dispatched,
          };
        }

        case "switch_thread": {
          const tid = resolveThreadIdForVoice(args.thread);
          if (!tid) return { ok: false, error: `Thread "${String(args.thread || "")}" not found.` };
          setActiveAgent(null);
          void openThread(tid);
          const found = threadsRef.current.find((t) => t.id === tid);
          return {
            ok: true,
            _displayLabel: `switch → ${(found?.title || tid).slice(0, 36)}`,
            thread_id: tid,
            title: found?.title || tid,
          };
        }

        case "send_prompt": {
          const promptText = typeof args.prompt === "string" ? args.prompt.trim() : "";
          if (!promptText) return { ok: false, error: "prompt is required." };
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No thread selected. Create a thread first." };
          const target = threadsRef.current.find((t) => t.id === tid);
          const rawMode = String(args.mode || "").toLowerCase();
          const mode: "send" | "queue" | "steer" =
            rawMode === "steer" || rawMode === "queue" || rawMode === "send"
              ? rawMode
              : target?.status === "running"
                ? "steer"
                : "send";
          const res = await api.sendMessage(tid, {
            prompt: promptText,
            mode,
            model: typeof args.model === "string" ? args.model : target?.model || activeModelRef.current || undefined,
            effort: typeof args.effort === "string" ? args.effort : target?.effort || activeEffortRef.current || undefined,
          });
          // Non-blocking UI refresh cuts send_prompt voice latency from ~1,100ms -> ~25ms!
          void api.listThreads().then(setThreads).catch(() => {});
          if (tid === activeIdRef.current) void refreshActiveDetails(tid);
          return {
            ok: true,
            _displayLabel: `${mode} → ${(target?.title || tid).slice(0, 34)}`,
            _displayDetail: `"${promptText.slice(0, 120)}"`,
            thread_id: tid,
            title: target?.title || tid,
            mode,
            ...res,
          };
        }

        case "abort_thread": {
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No active thread to abort." };
          const target = threadsRef.current.find((t) => t.id === tid);
          await api.abortThread(tid);
          void api.listThreads().then(setThreads).catch(() => {});
          if (tid === activeIdRef.current) void refreshActiveDetails(tid);
          return {
            ok: true,
            _displayLabel: `abort → ${(target?.title || tid).slice(0, 34)}`,
            aborted_thread_id: tid,
          };
        }

        case "fork_thread": {
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No active thread to fork." };
          const target = threadsRef.current.find((t) => t.id === tid);
          const turn = typeof args.turn === "number" ? args.turn : target?.turns || 1;
          const forked = await api.forkThread(tid, turn);
          void api.listThreads().then(setThreads).catch(() => {});
          void openThread(forked.id);
          return {
            ok: true,
            _displayLabel: `fork → ${forked.title.slice(0, 34)}`,
            forked_thread_id: forked.id,
            title: forked.title,
            branch: forked.branch,
          };
        }

        // The Terminal and host approvals run outside the sandbox, and the voice model also reads agent
        // output that may be hostile. Outside Trust Mode voice only prepares these and a click runs them.
        case "run_terminal":
        case "open_terminal_command": {
          const cmd = typeof args.command === "string" ? args.command.trim() : "";
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (tid && tid !== activeIdRef.current) {
            setActiveAgent(null);
            void openThread(tid);
          }
          setTerminalOpen(true);
          setTermTab("shell");
          // Logins need a real terminal and the user, so they are always pre-filled
          const isLogin =
            /\b(gcloud\s+auth\s+(login|application-default\s+login)|gh\s+auth\s+login|aws\s+sso\s+login|ssh\s+)\b/i.test(cmd);
          if (call.name === "run_terminal" && cmd && tid && !isLogin && trustModeRef.current) {
            const res = await api.runTerminal(tid, cmd);
            if (wantedThreadRef.current === tid) setTerminalText(res.text);
            void refreshActiveDetails(tid);
            return {
              ok: res.exit_code === 0,
              _displayLabel: `terminal (exit ${res.exit_code})`,
              _displayDetail: cmd.slice(0, 110),
              executed: true,
              exit_code: res.exit_code,
              output: (res.output || "").slice(-700),
            };
          }
          if (cmd) setShellInput(cmd);
          notify(cmd ? "Command pre-filled in Terminal: press Enter to run it" : "Opened Terminal drawer");
          return {
            ok: true,
            _displayLabel: `open_terminal`,
            _displayDetail: cmd || "Terminal drawer opened",
            opened_interactive_terminal: true,
            executed: false,
            prefilled_command: cmd,
            message: cmd
              ? "The command has NOT run. It is pre-filled in the Terminal; ask the user to check it and press Enter."
              : "Opened the Terminal drawer.",
          };
        }

        case "approve_host_command": {
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No active thread found." };
          const apr = (await api.getThread(tid)).pending_approval;
          if (!apr) {
            return { ok: false, error: "No pending host credential approval on this thread." };
          }
          if (trustModeRef.current) {
            setApprovingId(apr.id);
            try {
              const res = await api.approveHostCommand(tid, apr.id);
              void api.listThreads().then(setThreads).catch(() => {});
              void refreshActiveDetails(tid);
              notify(
                res.running
                  ? "Host command is still running"
                  : res.ok
                    ? "Host command approved & executed"
                    : `Host command exited ${res.exit_code}`,
              );
              return {
                ok: res.ok,
                _displayLabel: "host command approved",
                _displayDetail: apr.command.slice(0, 110),
                executed: true,
                still_running: res.running,
                exit_code: res.exit_code,
                output: (res.output || "").slice(-600),
                resumed: res.resumed,
              };
            } finally {
              setApprovingId(null);
            }
          }
          setActiveAgent(null);
          void openThread(tid);
          notify("Review the command and click to approve it");
          return {
            ok: false,
            _displayLabel: `approval needs a click`,
            _displayDetail: apr.command.slice(0, 110),
            executed: false,
            message: "Outside Trust Mode, host commands cannot be approved by voice. The approval card is on screen; ask the user to review it and click to run it.",
          };
        }

        case "commit_changes": {
          const msg = typeof args.message === "string" ? args.message.trim() : "";
          if (!msg) return { ok: false, error: "Commit message is required." };
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No active thread." };
          const thr = threadsRef.current.find((t) => t.id === tid);
          const target = thr ? `${thr.project_name} · ${thr.title}${thr.branch ? ` · ${thr.branch}` : ""}` : tid;
          return runOrAskForVoice({
            title: "Commit these changes?",
            target,
            detail: msg,
            confirmLabel: "Commit",
            run: async () => {
              const res = await api.commit(tid, msg);
              void refreshActiveDetails(tid);
              return `Committed ${res.sha}`;
            },
          });
        }

        case "open_pr": {
          const title = typeof args.title === "string" ? args.title.trim() : "";
          if (!title) return { ok: false, error: "PR title is required." };
          const tid = resolveThreadIdForVoice(args.thread_id);
          if (!tid) return { ok: false, error: "No active thread." };
          const draft = typeof args.draft === "boolean" ? args.draft : true;
          const thr = threadsRef.current.find((t) => t.id === tid);
          const target = thr ? `${thr.project_name} · ${thr.title}${thr.branch ? ` · ${thr.branch}` : ""}` : tid;
          return runOrAskForVoice({
            title: draft ? "Open a draft pull request?" : "Open a pull request?",
            target,
            detail: title,
            confirmLabel: draft ? "Open draft PR" : "Open PR",
            run: async () => {
              const res = await api.openPr(tid, title, draft);
              void refreshActiveDetails(tid);
              return `Opened PR: ${res.pr_url}`;
            },
          });
        }

        case "trigger_cloud_agent": {
          const slug = typeof args.slug === "string" ? args.slug.trim() : "";
          if (!slug) return { ok: false, error: "slug is required." };
          const taskNote = typeof args.task_note === "string" ? args.task_note : "";
          const agent = cloudAgentsRef.current.find((x) => x.slug === slug);
          return runOrAskForVoice({
            title: "Start this cloud agent?",
            target: agent ? `${agent.name} · ${agent.repo}` : slug,
            detail: taskNote || "No extra directive",
            confirmLabel: "Start cloud run",
            run: async () => {
              const run = await api.autopilotTrigger(slug, "daily", taskNote);
              void refreshCloud();
              return `Dispatched Cloud run ${String(run.id || slug)}`;
            },
          });
        }

        case "control_ui": {
          const action = String(args.action || "");
          const val = String(args.value || "");
          if (action === "open_inspector_tab") {
            if (val === "skills") {
              setSkillsOpen(true);
              return { ok: true, skills_open: true };
            }
            const validTabs: InspectorTab[] = ["diff", "artifacts", "apps", "browser", "context"];
            const tab = validTabs.includes(val as InspectorTab) ? (val as InspectorTab) : "artifacts";
            setInspectorOpen(true);
            setInspectorTab(tab);
            return { ok: true, inspector_tab: tab };
          }
          if (action === "toggle_inspector") {
            setInspectorOpen((v) => !v);
            return { ok: true };
          }
          if (action === "toggle_terminal") {
            setTerminalOpen((v) => !v);
            return { ok: true };
          }
          if (action === "toggle_sidebar") {
            setSidebarOpen((v) => !v);
            return { ok: true };
          }
          if (action === "toggle_theme") {
            await toggleTheme();
            return { ok: true };
          }
          if (action === "open_settings") {
            setSettingsOpen(true);
            return { ok: true };
          }
          return { ok: false, error: `Unknown UI action: ${action}` };
        }

        default:
          return { ok: false, error: `Unknown tool: ${call.name}` };
      }
    },
    [notify, openThread, refreshActiveDetails, refreshCloud, runOrAskForVoice, resolveThreadIdForVoice],
  );

  const voiceCopilot = useVoiceCopilot({
    config: voiceConfig,
    model: voiceModel,
    voice: voiceName,
    personality: voicePersonality,
    deviceId: voiceDeviceId,
    getWorkspaceSnapshot: getWorkspaceSnapshotForVoice,
    onExecuteTool: handleVoiceTool,
  });

  voiceAnnounceRef.current = voiceCopilot.announceAgentReport;
  const runningThreads = threads.filter((t) => t.status === "running");

  const targetForkTurn =
    selectedTurn && activeThread && selectedTurn <= activeThread.turns
      ? selectedTurn
      : activeThread?.turns || 0;

  const updater = useUpdater(runningThreads.length);
  const isRunning = activeThread?.status === "running";
  const isWaiting = !isRunning && (activeThread?.timers || []).length > 0;
  const isFocusSplit = !sidebarOpen && !inspectorOpen && !voiceOpen;
  const savingsConfig = useMemo(() => resolveSavingsConfig(cloudStatus, settings), [cloudStatus, settings]);
  const titlebarSavings = activeThread ? formatSavingsCompact(activeThread.cost_usd || 0, savingsConfig) : "";

  const handleSelectThreadFromSidebar = useCallback(
    (tid: string) => {
      setActiveAgent(null);
      void openThread(tid);
    },
    [openThread],
  );
  const handleNewThreadFromSidebar = useCallback(
    async (pid: string) => {
      setActiveAgent(null);
      await handleNewThread(pid);
    },
    [handleNewThread],
  );
  const handleRenameThreadFromSidebar = useCallback(
    async (id: string, title: string) => {
      await api.patchThread(id, { title });
      threadCacheRef.current.invalidate(id);
      setThreads(await api.listThreads());
      if (activeIdRef.current === id) await refreshActiveDetails(id, { force: true });
      notify("Thread renamed");
    },
    [refreshActiveDetails, notify],
  );
  const handleTogglePinThreadFromSidebar = useCallback(
    async (id: string, pinned: boolean) => {
      await api.patchThread(id, { pinned });
      threadCacheRef.current.invalidate(id);
      setThreads(await api.listThreads());
      if (activeIdRef.current === id) await refreshActiveDetails(id, { force: true });
      notify(pinned ? "Pinned thread to top" : "Unpinned thread");
    },
    [refreshActiveDetails, notify],
  );
  const handleToggleArchiveThreadFromSidebar = useCallback(
    async (id: string, archived: boolean) => {
      await api.patchThread(id, { archived });
      threadCacheRef.current.invalidate(id);
      const next = await api.listThreads();
      setThreads(next);
      if (archived && activeIdRef.current === id) {
        const nextActive = next.find((t) => !t.archived && t.id !== id);
        if (nextActive) {
          await openThread(nextActive.id);
        } else {
          closeThread();
        }
      } else if (activeIdRef.current === id) {
        await refreshActiveDetails(id, { force: true });
      }
      notify(archived ? "Archived thread (session preserved)" : "Restored thread from archive");
    },
    [openThread, closeThread, refreshActiveDetails, notify],
  );
  const handleCopyTextFromSidebar = useCallback(
    (text: string, label: string) => {
      navigator.clipboard?.writeText(text).catch(() => {});
      notify(label);
    },
    [notify],
  );
  const handleDeleteThreadFromSidebar = useCallback(
    async (id: string) => {
      await api.deleteThread(id);
      threadCacheRef.current.invalidate(id);
      transcriptCacheRef.current.delete(id);
      diffCacheRef.current.delete(id);
      const next = await api.listThreads();
      setThreads(next);
      if (activeIdRef.current === id) {
        closeThread();
        const nextActive = next.find((t) => !t.archived) || next[0];
        if (nextActive) await openThread(nextActive.id);
      }
    },
    [closeThread, openThread],
  );
  const handleBulkDeleteThreadsFromSidebar = useCallback((selected: Thread[]) => {
    setPendingDeleteThreads(selected);
  }, []);
  const handlePromoteProjectFromSidebar = useCallback(
    (proj: Project | null) => {
      if (!cloudStatus?.signed_in) {
        notify("Sign in to One AI Cloud first to promote a repo");
        openSignInScreen();
      } else {
        setPromoteProject(proj);
      }
    },
    [cloudStatus?.signed_in, notify, openSignInScreen],
  );

  const handleStreamAbort = useCallback(async () => {
    const tid = activeIdRef.current;
    if (!tid) return;
    await api.abortThread(tid);
    notify("Stopping run…");
  }, [notify]);
  const handleStreamContinue = useCallback(async () => {
    const thr = activeThreadRef.current;
    if (!thr) return;
    stickToBottomRef.current = true;
    try {
      await api.sendMessage(thr.id, {
        prompt: "Continue from where the previous run stopped.",
        mode: "send",
        model: activeModelRef.current || thr.model,
        effort: activeEffortRef.current || thr.effort,
      });
      await refreshActiveDetails(thr.id, { force: true });
      requestAnimationFrame(() => scrollToBottom(true));
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to continue run");
    }
  }, [refreshActiveDetails, scrollToBottom, notify]);
  const handleStreamCopyCode = useCallback(() => notify("Copied to clipboard"), [notify]);
  const handleStreamOpenArtifact = useCallback((name: string) => {
    setSelectedArtifact(name);
    setInspectorOpen(true);
    setInspectorTab("artifacts");
  }, []);
  const handleStreamOpenMcpApp = useCallback((viewId: string) => {
    setSelectedMcpAppId(viewId);
    setInspectorOpen(true);
    setInspectorTab("apps");
  }, []);
  const handleStreamStarterPrompt = useCallback((txt: string) => setPrompt(txt), []);
  const handleStreamWakeTimer = useCallback(
    async (timerId: string) => {
      const tid = activeIdRef.current;
      if (!tid) return;
      try {
        await api.wakeTimer(tid, timerId);
        notify("Waking agent now…");
        await refreshActiveDetails(tid, { force: true });
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed waking timer");
      }
    },
    [notify, refreshActiveDetails],
  );
  const handleStreamCancelTimer = useCallback(
    async (timerId: string) => {
      const tid = activeIdRef.current;
      if (!tid) return;
      try {
        await api.cancelTimer(tid, timerId);
        notify("Timer cancelled");
        await refreshActiveDetails(tid, { force: true });
        setThreads(await api.listThreads());
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed cancelling timer");
      }
    },
    [notify, refreshActiveDetails],
  );
  const activeOnboarding =
    !daemonError && settings && cloudLoaded && !onboardingDismissed
      ? computeOnboardingState(settings, cloudStatus, {
          requireProviderConfirmation: confirmProviderChoice,
        })
      : null;
  const showOnboarding = Boolean(activeOnboarding?.needsOnboarding);
  const fullscreenOverlayOpen = Boolean((settingsOpen && settings) || showOnboarding);

  return (
    <div className="app-shell">
      {/* ── Titlebar ──────────────────────────────────────────────────────── */}
      <header
        className={`titlebar ${isTauri() ? "" : "is-browser"}`}
        data-slot="titlebar"
        data-tauri-drag-region
        aria-hidden={fullscreenOverlayOpen || undefined}
        inert={fullscreenOverlayOpen || undefined}
      >
        <div className="titlebar-left">
          <button
            type="button"
            className={`tb-btn ${sidebarOpen ? "is-active" : ""}`}
            onClick={() => setSidebarOpen((v) => !v)}
            title="Toggle Threads Sidebar (⌘T / ⌘B)"
          >
            <PanelLeft size={16} />
            <span className="kbd">⌘T</span>
          </button>

          <button
            type="button"
            className="brand-lockup"
            onClick={() => openExternalUrl("https://oneai.company")}
            title="Visit One AI Company"
            style={{ cursor: "pointer" }}
          >
            <span className="brand-badge">1</span>
            <span className="brand-name">{brandName}</span>
          </button>
        </div>

        {activeThread && (
          <button
            type="button"
            className="titlebar-meter"
            onClick={() => {
              setInspectorOpen(true);
              setInspectorTab("context");
            }}
            title={
              titlebarSavings
                ? `${formatSavingsTooltip(activeThread.cost_usd || 0, savingsConfig)}\nClick to inspect context & transcript.json`
                : "Inspect context & transcript.json"
            }
          >
            <span className={`meter-dot ${isRunning ? "is-pulse" : ""}`} />
            <span>T{activeThread.turns}</span>
            <span>·</span>
            <span>
              {activeThread.ctx_tokens ? `${(activeThread.ctx_tokens / 1000).toFixed(1)}k` : "0"}{" "}
              (<strong style={{ color: "var(--accent-pine)" }}>{Math.round(activeThread.cache_pct || 0)}% cached</strong>)
            </span>
            <span>·</span>
            <span>
              ${(activeThread.cost_usd || 0).toFixed(3)}
              {(() => {
                const cap = settings?.cost_caps_enabled
                  ? activeThread.max_cost_usd > 0
                    ? activeThread.max_cost_usd
                    : settings.default_max_cost_usd || 0
                  : 0;
                return cap > 0 ? ` / $${cap.toFixed(2)}` : "";
              })()}
            </span>
            {titlebarSavings && (
              <>
                <span>·</span>
                <strong style={{ color: "var(--accent-pine)", fontWeight: 600 }}>{titlebarSavings}</strong>
              </>
            )}
          </button>
        )}

        <div className="titlebar-right">
          <button
            type="button"
            className={`tb-btn voice-tb-btn ${voiceOpen ? "is-active" : ""} ${voiceCopilot.status === "live" ? "is-live" : ""}`}
            onClick={() => setVoiceOpen((v) => !v)}
            title="Hands-Free Voice Director (⌘⇧V)"
          >
            <span className={`voice-status-dot is-${voiceCopilot.status}`} />
            <Mic size={15} />
            <span>{voiceCopilot.status === "live" ? `Live · ${voiceName}` : "Voice"}</span>
          </button>
          <button
            type="button"
            className={`tb-btn ${remoteModalOpen ? "is-active" : ""}`}
            onClick={() => {
              api.remoteStatus().then(setRemoteStatus).catch(() => {});
              setRemoteModalOpen(true);
            }}
            title={
              remoteStatus?.connected
                ? `Remote Mobile (${remoteStatus.connected_clients} connected)`
                : "Pair Mobile Companion (iOS & Android)"
            }
          >
            {remoteStatus?.connected && (
              <span
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: "50%",
                  background: "var(--accent-pine)",
                  display: "inline-block",
                }}
              />
            )}
            <Smartphone size={15} />
            {(remoteStatus?.connected_clients ?? 0) > 0 && (
              <span className="kbd">{remoteStatus?.connected_clients}</span>
            )}
          </button>
          <button type="button" className="tb-btn" onClick={() => setCmdkOpen(true)} title="Command Palette (⌘K)">
            <Search size={15} />
            <span className="kbd">⌘K</span>
          </button>
          <button
            type="button"
            className={`tb-btn ${zenMode ? "is-active" : ""}`}
            onClick={toggleZenMode}
            title={zenMode ? "Exit Zen Mode (⌘⇧Z)" : "Zen Mode — hide all panels (⌘⇧Z)"}
          >
            <Maximize2 size={14} />
            {zenMode && <span className="kbd">Zen</span>}
          </button>
          <button
            type="button"
            className={`tb-btn ${terminalOpen ? "is-active" : ""}`}
            onClick={() => {
              setZenMode(false);
              setTerminalOpen((v) => !v);
            }}
            title="Terminal Drawer (⌘J)"
          >
            <Terminal size={16} />
            <span className="kbd">⌘J</span>
          </button>
          <button
            type="button"
            className={`tb-btn ${inspectorOpen ? "is-active" : ""}`}
            onClick={() => {
              setZenMode(false);
              setInspectorOpen((v) => !v);
            }}
            title="Inspector: Diff / Artifacts / Browser / Context (⌘D)"
          >
            <PanelRight size={16} />
            <span className="kbd">⌘D</span>
          </button>
          <button type="button" className="tb-btn" onClick={() => openSettings("general")} title="Settings (⌘,)">
            <Settings size={16} />
          </button>
          <ThemePopover
            activeThemeId={effectiveActiveTheme.id}
            appearanceMode={settings?.appearance_mode || effectiveActiveTheme.mode}
            customThemes={settings?.custom_themes || []}
            isModified={hasNonDefaultAppearance(settings)}
            onSelectTheme={(id) => void selectTheme(id)}
            onChangeAppearance={(mode) => void setAppearanceMode(mode)}
            onOpenQuickPicker={() => setQuickThemeOpen(true)}
            onResetDefaults={() => void resetAppearanceToDefault()}
            onOpenThemeStudio={() => openSettings("themes")}
          />
        </div>
      </header>

      {/* ── 3-Pane Workspace ──────────────────────────────────────────────── */}
      <div
        className="workspace"
        aria-hidden={fullscreenOverlayOpen || undefined}
        inert={fullscreenOverlayOpen || undefined}
      >
        {sidebarOpen && (
          <Sidebar
            projects={projects}
            threads={threads}
            loading={!workspaceLoaded}
            activeThreadId={
              activeAgent
                ? null
                : activeThread?.id || (!workspaceLoaded ? initialShellRef.current?.activeThreadId ?? null : null)
            }
            cloudStatus={cloudStatus}
            cloudAgents={cloudAgents}
            activeAgentSlug={activeAgent?.slug || null}
            search={search}
            todaySpend={todaySpend}
            dailyCap={dailyCap}
            savingsConfig={savingsConfig}
            rowLayout={settings?.sidebar_row_layout}
            onSearchChange={setSearch}
            onAddProject={handleAddProject}
            onDeleteProject={handleRequestDeleteProject}
            onAddReadonlyFolder={handleAddReadonlyFolder}
            onRemoveReadonlyFolder={handleRemoveReadonlyFolder}
            onNewThread={handleNewThreadFromSidebar}
            onSelectThread={handleSelectThreadFromSidebar}
            onHoverThread={prefetchThread}
            onRenameThread={handleRenameThreadFromSidebar}
            onTogglePinThread={handleTogglePinThreadFromSidebar}
            onToggleArchiveThread={handleToggleArchiveThreadFromSidebar}
            onCopyText={handleCopyTextFromSidebar}
            onDeleteThread={handleDeleteThreadFromSidebar}
            onBulkPinThreads={handleBulkPinThreads}
            onBulkArchiveThreads={handleBulkArchiveThreads}
            onBulkDeleteThreads={handleBulkDeleteThreadsFromSidebar}
            onOpenCloudLogin={openSignInScreen}
            onPromoteProject={handlePromoteProjectFromSidebar}
            onSelectCloudAgent={selectCloudAgent}
          />
        )}
        {sidebarOpen && (
          <div
            className="pane-resizer is-vertical"
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize threads sidebar"
            title="Drag to resize sidebar · Double-click to reset"
            onPointerDown={(e) => startPaneResize("sidebar", e)}
            onDoubleClick={() => resetPaneSize("sidebar")}
          />
        )}

        <main className="center-col">
          {daemonError ? (
            <div className="empty-hero">
              <h1>Starting local harness…</h1>
              <p>{daemonError}</p>
            </div>
          ) : activeAgent ? (
            <CloudAgentStage
              agent={activeAgent}
              prs={agentPrs}
              prError={agentPrError}
              adminUrl={cloudStatus?.admin_url || "https://ofch.oneai.company/admin"}
              onReviewPr={async (pr, action) => {
                const view = agentRequestRef.current;
                try {
                  await api.autopilotReviewPr(activeAgent.slug, pr.number, action);
                  notify(`PR #${pr.number}: ${action.replace("_", " ")} succeeded`);
                  if (view === agentRequestRef.current) await selectCloudAgent(activeAgent.slug);
                } catch (err) {
                  notify(err instanceof Error ? err.message : "PR review failed");
                }
              }}
              onTriggerRun={async (taskNote) => {
                const view = agentRequestRef.current;
                try {
                  const run = await api.autopilotTrigger(activeAgent.slug, "daily", taskNote);
                  notify(`Dispatched Cloud run ${String(run.id || "")}`);
                } catch (err) {
                  notify(err instanceof Error ? err.message : "Could not start the Cloud run");
                  throw err; // keeps the typed directive
                }
                if (view === agentRequestRef.current) await selectCloudAgent(activeAgent.slug);
                await refreshCloud();
              }}
              onToggleStatus={async () => {
                const next = activeAgent.status === "paused" ? "active" : "paused";
                const view = agentRequestRef.current;
                try {
                  await api.autopilotPatchAgent(activeAgent.slug, { status: next });
                } catch (err) {
                  notify(err instanceof Error ? err.message : `Could not set the agent to ${next}`);
                  return;
                }
                notify(`Autopilot agent ${next}`);
                if (view === agentRequestRef.current) await selectCloudAgent(activeAgent.slug);
                await refreshCloud();
              }}
              onRefresh={() => selectCloudAgent(activeAgent.slug)}
            />
          ) : !activeThread ? (
            !workspaceLoaded ? (
              <div className="boot-skeleton" aria-busy="true" aria-label="Loading workspace">
                <div className="boot-skel-bar boot-skel-kicker" />
                <div className="boot-skel-bar boot-skel-title" />
                <div className="boot-skel-card">
                  <div className="boot-skel-bar boot-skel-line-lg" />
                  <div className="boot-skel-bar boot-skel-line-md" />
                  <div className="boot-skel-bar boot-skel-line-sm" />
                </div>
              </div>
            ) : (
            <div className="empty-hero">
              <span
                style={{
                  fontFamily: "var(--font-mono)",
                  fontSize: 12.5,
                  fontWeight: 600,
                  color: "var(--accent-pine)",
                  letterSpacing: "0.05em",
                }}
              >
                {showFullBrand ? "ONE FUCKING CHEAP HARNESS" : "OFCH"} · DIRECT API · ZERO TELEMETRY
              </span>
              <h1>A calm local workbench for any task.</h1>
              <p>
                Connect your GCP Vertex AI, Anthropic, or OpenAI API directly, no CLI wrappers, no
                hidden prompt bloat. Pick a local folder or Git repo to begin.
              </p>
              <div style={{ display: "flex", gap: 10, marginTop: 4 }}>
                <button type="button" className="primary-btn" onClick={handleAddProject}>
                  <span>Add project folder</span>
                  <span className="pill-muted">→</span>
                </button>
                <button type="button" className="ghost-btn" style={{ height: 42 }} onClick={() => setSettingsOpen(true)}>
                  Configure API providers
                </button>
              </div>
            </div>
            )
          ) : (
            <>
              <div className="thread-banner-strip" data-slot="chat-header">
                {activeThread.archived && (
                  <div className="thread-kicker" style={{ minWidth: 0 }}>
                    <button
                      type="button"
                      className="thread-archived-pill"
                      title="Restore this archived thread to the sidebar"
                      onClick={async () => {
                        await api.patchThread(activeThread.id, { archived: false });
                        setThreads(await api.listThreads());
                        await refreshActiveDetails(activeThread.id);
                        notify("Restored thread from archive");
                      }}
                    >
                      ARCHIVED · Restore
                    </button>
                  </div>
                )}
                <ProjectScriptsBar
                  thread={activeThread}
                  onRunScript={handleRunProjectScript}
                  onOpenPreviewUrl={(url) => {
                    setInspectorOpen(true);
                    setInspectorTab("browser");
                    void api.browserAction(activeThread.id, "navigate", { url }).catch(() => {});
                    notify(`Opening ${url} in Browser pane`);
                  }}
                  onConfigLoaded={setActiveProjectConfig}
                  onNotify={notify}
                />
              </div>

              <div
                className={`thread-stage ${isFocusSplit ? "is-split" : ""} ${isDraggingFiles ? "is-drop-active" : ""}`}
                data-workspace-area="conversation"
                onDragOver={(e) => {
                  if (e.dataTransfer?.types?.includes("Files")) {
                    e.preventDefault();
                    setIsDraggingFiles(true);
                  }
                }}
                onDragLeave={(e) => {
                  if (e.currentTarget === e.target) setIsDraggingFiles(false);
                }}
                onDrop={(e) => {
                  const files = Array.from(e.dataTransfer?.files || []);
                  if (files.length > 0) {
                    e.preventDefault();
                    setIsDraggingFiles(false);
                    void uploadBrowserFiles(files);
                  }
                }}
              >
                {isDraggingFiles && (
                  <div className="drop-overlay" aria-hidden="true">
                    <div className="drop-overlay-card">
                      <Paperclip size={20} />
                      <span>Drop files or images to attach to this thread</span>
                    </div>
                  </div>
                )}
                <div className="stream-col">
                  <div className="stream-scroll" ref={streamRef} onScroll={handleStreamScroll}>
                    <Stream
                      thread={activeThread}
                      showReasoning={Boolean(settings?.show_reasoning)}
                      showToolTurns={Boolean(settings?.show_tool_turns)}
                      liveActivity={liveActivity}
                      mcpApps={mcpApps}
                      onAbort={handleStreamAbort}
                      onContinue={handleStreamContinue}
                      signedIn={Boolean(cloudStatus?.signed_in)}
                      onSignIn={openSignInScreen}
                      onRunCommand={handleRunInTerminal}
                      onCopyCode={handleStreamCopyCode}
                      onOpenArtifact={handleStreamOpenArtifact}
                      onOpenMcpApp={handleStreamOpenMcpApp}
                      onMcpAppSendMessage={handleMcpAppSendMessage}
                      onMcpAppUpdateContext={handleMcpAppUpdateContext}
                      onNotify={notify}
                      onStarterPrompt={handleStreamStarterPrompt}
                      onWakeTimer={handleStreamWakeTimer}
                      onCancelTimer={handleStreamCancelTimer}
                    />
                  </div>
                  {showJumpBottom && (
                    <button
                      type="button"
                      className="jump-bottom-btn"
                      onClick={() => {
                        stickToBottomRef.current = true;
                        setShowJumpBottom(false);
                        scrollToBottom(false);
                      }}
                    >
                      ↓ Jump to latest
                    </button>
                  )}
                </div>

                {/* ── Composer (Concept 02: Floating Paper Capsule) ───────── */}
                <div className="composer-wrap">
                  <div className="composer-box" data-slot="composer" ref={composerBoxRef}>
                    {composerMenuOpen && composerTrigger && (
                      <ComposerSlashMenu
                        items={composerMenuItems}
                        triggerKind={composerTrigger.kind}
                        activeIdx={clampedSlashIdx}
                        containerRef={composerBoxRef}
                        onHighlight={setSlashActiveIdx}
                        onSelect={handleSelectComposerMenuItem}
                        onDismiss={() => setDismissedTriggerKey(composerTriggerKey)}
                      />
                    )}
                    <StepChecklist
                      steps={activeThread.steps || []}
                      isRunning={isRunning}
                      onClear={async () => {
                        const tid = activeThread.id;
                        setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, steps: [] } : prev));
                        await api.clearSteps(tid).catch(() => {});
                      }}
                    />
                    {activeThread.pending_approval && (
                      <div
                        style={{
                          margin: "0 14px 10px",
                          padding: "11px 14px",
                          borderRadius: 10,
                          border: "1px solid var(--accent-pine)",
                          background: "var(--accent-pine-soft)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                          <span
                            style={{
                              fontFamily: "var(--font-mono)",
                              fontSize: 11,
                              fontWeight: 600,
                              color: "var(--accent-pine)",
                              letterSpacing: "0.04em",
                            }}
                          >
                            {activeThread.pending_approval.kind === "mcp" ? "MCP CHANGE" : "HOST APPROVAL"} ·{" "}
                            {activeThread.pending_approval.blocked_path}
                          </span>
                        </div>
                        <div style={{ fontSize: 13, color: "var(--ink-primary)", lineHeight: 1.4 }}>
                          {activeThread.pending_approval.reason}
                        </div>
                        <code
                          style={{
                            display: "block",
                            fontFamily: "var(--font-mono)",
                            fontSize: 12,
                            padding: "6px 9px",
                            borderRadius: 6,
                            background: "var(--bg-white)",
                            border: "1px solid var(--border-secondary)",
                            color: "var(--ink-primary)",
                            whiteSpace: "pre-wrap",
                            wordBreak: "break-all",
                            maxHeight: activeThread.pending_approval.kind === "mcp" ? 220 : 84,
                            overflowY: "auto",
                          }}
                        >
                          {activeThread.pending_approval.kind === "mcp"
                            ? `${activeThread.pending_approval.tool} ${visibleText(JSON.stringify(activeThread.pending_approval.args, null, 2))}`
                            : activeThread.pending_approval.command}
                        </code>
                        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
                          <button
                            type="button"
                            className="ghost-btn"
                            disabled={approvingId === activeThread.pending_approval.id}
                            style={{ height: 30, fontSize: 12.5 }}
                            onClick={async () => {
                              const apr = activeThread.pending_approval;
                              if (!apr) return;
                              await api.denyHostCommand(activeThread.id, apr.id).catch(() => {});
                              setActiveThread((prev) =>
                                prev?.pending_approval?.id === apr.id ? { ...prev, pending_approval: null } : prev,
                              );
                              notify(apr.kind === "mcp" ? "Change dismissed" : "Host approval dismissed");
                            }}
                          >
                            Dismiss
                          </button>
                          {activeThread.pending_approval.kind === "mcp" ? (
                            <button
                              type="button"
                              className="ghost-btn"
                              disabled={approvingId === activeThread.pending_approval.id}
                              style={{ height: 30, fontSize: 12.5 }}
                              title={`Run it, and don't ask again for ${activeThread.pending_approval.tool} in this chat`}
                              onClick={() => void approveMcpChange(activeThread.id, activeThread.pending_approval, true)}
                            >
                              Always in this chat
                            </button>
                          ) : (
                          <button
                            type="button"
                            className="ghost-btn"
                            disabled={approvingId === activeThread.pending_approval.id}
                            style={{ height: 30, fontSize: 12.5 }}
                            title="Enable Trust Mode globally so future gh/gcloud/ssh/aws commands run without asking, then run this command now"
                            onClick={async () => {
                              const apr = activeThread.pending_approval;
                              if (!apr) return;
                              setApprovingId(apr.id);
                              try {
                                await toggleTrustMode(true);
                                const res = await api.approveHostCommand(activeThread.id, apr.id);
                                notify(
                                  res.running
                                    ? "Trust Mode enabled: command still running, Stop ends it"
                                    : res.ok
                                      ? "Trust Mode enabled & command ran: continuing"
                                      : `Trust Mode enabled (command exited ${res.exit_code}): continuing`,
                                );
                                await refreshActiveDetails(activeThread.id);
                              } catch (err) {
                                notify(err instanceof Error ? err.message : "Failed enabling Trust Mode");
                              } finally {
                                setApprovingId(null);
                              }
                            }}
                          >
                            <Zap size={12} />
                            <span>Enable Trust &amp; run</span>
                          </button>
                          )}
                          <button
                            type="button"
                            className="send-btn"
                            disabled={approvingId === activeThread.pending_approval.id}
                            style={{ height: 30, fontSize: 12.5, padding: "0 12px" }}
                            onClick={async () => {
                              const apr = activeThread.pending_approval;
                              if (!apr) return;
                              if (apr.kind === "mcp") return approveMcpChange(activeThread.id, apr, false);
                              setApprovingId(apr.id);
                              try {
                                const res = await api.approveHostCommand(activeThread.id, apr.id);
                                notify(
                                  res.running
                                    ? "Still running on host: Stop ends it"
                                    : res.ok
                                      ? "Ran once on host: agent continuing"
                                      : `Host command exited ${res.exit_code}: agent continuing`,
                                );
                                await refreshActiveDetails(activeThread.id);
                              } catch (err) {
                                notify(err instanceof Error ? err.message : "Approval failed");
                              } finally {
                                setApprovingId(null);
                              }
                            }}
                          >
                            {approvingId === activeThread.pending_approval.id
                              ? "Running…"
                              : activeThread.pending_approval.kind === "mcp"
                                ? "Allow once"
                                : "Approve & run once on host"}
                          </button>
                        </div>
                      </div>
                    )}

                    {(activeThread.queued_prompts || []).length > 0 && (
                      <div className="queued-tray">
                        <div className="queued-tray-head">
                          <span>
                            Queued ({activeThread.queued_prompts!.length}) ·{" "}
                            {isRunning
                              ? "Waiting on active run"
                              : isWaiting
                                ? "Waiting on timer"
                                : "On hold until your next message"}
                          </span>
                        </div>
                        {activeThread.queued_prompts!.map((qp, qIdx) => (
                          <div key={qIdx} className="queued-tray-row">
                            <span className="queued-tray-text">{qp}</span>
                            {!isRunning && !isWaiting && (
                              <button
                                type="button"
                                className="queued-tray-send"
                                title="Send this message now"
                                onClick={async () => {
                                  if (!cloudStatus?.signed_in) return openSignInScreen();
                                  try {
                                    await api.sendQueuedMessage(activeThread.id, qIdx);
                                  } catch (err) {
                                    notify(err instanceof Error ? err.message : "Failed sending message");
                                  }
                                  await refreshActiveDetails(activeThread.id);
                                }}
                              >
                                Send
                              </button>
                            )}
                            <button
                              type="button"
                              className="queued-tray-rm"
                              title="Remove queued message"
                              onClick={async () => {
                                await api.deleteQueuedMessage(activeThread.id, qIdx);
                                await refreshActiveDetails(activeThread.id);
                              }}
                            >
                              ×
                            </button>
                          </div>
                        ))}
                      </div>
                    )}

                    {(activeThread.pending_shell_events || []).length > 0 && (() => {
                      const evs = activeThread.pending_shell_events || [];
                      const last = evs[evs.length - 1];
                      const hasErr = evs.some((e) => e.exit_code !== 0);
                      const shortCmd = (last?.command || "shell").slice(0, 44);
                      return (
                        <div className={`shell-ctx-pill ${hasErr ? "is-err" : ""}`}>
                          <span className="shell-ctx-dot" />
                          <span className="shell-ctx-text">
                            Terminal {hasErr ? "error" : "output"} attached to next message
                            {evs.length > 1 ? ` (${evs.length} cmds)` : ` · ${shortCmd}`}
                            {last ? ` (exit ${last.exit_code})` : ""}
                          </span>
                          <button
                            type="button"
                            className="shell-ctx-x"
                            title="Don't attach terminal output to next message"
                            onClick={async () => {
                              const tid = activeThread.id;
                              setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, pending_shell_events: [] } : prev));
                              await api.clearPendingShell(tid).catch(() => {});
                            }}
                          >
                            ×
                          </button>
                        </div>
                      );
                    })()}

                    {(attachments.length > 0 || Object.keys(mcpAppContexts).length > 0) && (
                      <div style={{ display: "flex", flexWrap: "wrap", gap: 6, padding: "12px 16px 0" }}>
                        {Object.entries(mcpAppContexts).flatMap(([viewId, items]) =>
                          items.map((ctx, cIdx) => (
                            <span
                              key={`mcpctx-${viewId}-${cIdx}`}
                              className="mcp-ctx-pill"
                              title={ctx.description || ctx.text}
                            >
                              <span>{ctx.label}</span>
                              <button
                                type="button"
                                title="Remove app context"
                                onClick={() =>
                                  setMcpAppContexts((prev) => {
                                    const nextItems = (prev[viewId] || []).filter((_, i) => i !== cIdx);
                                    if (nextItems.length === 0) {
                                      const { [viewId]: _, ...rest } = prev;
                                      return rest;
                                    }
                                    return { ...prev, [viewId]: nextItems };
                                  })
                                }
                              >
                                ×
                              </button>
                            </span>
                          )),
                        )}
                        {attachments.map((a, idx) => (
                          <span
                            key={idx}
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 6,
                              padding: "3px 10px",
                              borderRadius: 999,
                              background: "var(--accent-pine-soft)",
                              color: "var(--accent-pine)",
                              fontFamily: "var(--font-mono)",
                              fontSize: 12,
                            }}
                          >
                            <span>{a}</span>
                            <button type="button" onClick={() => setAttachments((p) => p.filter((_, i) => i !== idx))}>
                              ×
                            </button>
                          </span>
                        ))}
                      </div>
                    )}

                    {attachedFiles.length > 0 && (
                      <div className="composer-img-strip">
                        {attachedFiles.map((att) =>
                          att.kind === "image" && att.data_url ? (
                            <div key={att.name} className="composer-img-thumb" title={`${att.display_name} (${fmtBytes(att.size_bytes)})`}>
                              <img src={att.data_url} alt={att.display_name} />
                              <button
                                type="button"
                                className="composer-img-x"
                                title={`Remove ${att.display_name}`}
                                onClick={() => setAttachedFiles((prev) => prev.filter((x) => x.name !== att.name))}
                              >
                                ×
                              </button>
                            </div>
                          ) : (
                            <div key={att.name} className="composer-file-chip" title={`${att.path}\n${att.mime_type} · ${fmtBytes(att.size_bytes)}`}>
                              <FileText size={13} />
                              <span className="composer-file-name">{att.display_name}</span>
                              <span className="composer-file-sz">{fmtBytes(att.size_bytes)}</span>
                              <button
                                type="button"
                                className="composer-file-x"
                                title={`Remove ${att.display_name}`}
                                onClick={() => setAttachedFiles((prev) => prev.filter((x) => x.name !== att.name))}
                              >
                                ×
                              </button>
                            </div>
                          ),
                        )}
                      </div>
                    )}

                    <ThreadFoldersChips
                      thread={activeThread}
                      onToggleAccess={handleToggleThreadFolderAccess}
                      onRemoveFolder={handleRemoveThreadFolder}
                    />

                    {!cloudStatus?.signed_in && (
                      <div className="signed-out-bar">
                        <span>
                          <strong>{cloudStatus?.session_expired ? "Sign-in expired" : "Preview mode"}</strong> · Sign in
                          to One AI Company to run agents in this workspace.
                        </span>
                        <button
                          type="button"
                          className="send-btn"
                          style={{ height: 30, padding: "0 14px", fontSize: 12.5, whiteSpace: "nowrap", flexShrink: 0 }}
                          onClick={() => setOnboardingDismissed(false)}
                        >
                          Sign in →
                        </button>
                      </div>
                    )}
                    <textarea
                      ref={composerRef}
                      className="composer-textarea"
                      data-slot="composer-input"
                      rows={2}
                      value={prompt}
                      onChange={(e) => {
                        setPrompt(e.target.value);
                        setComposerCursor(e.target.selectionStart ?? e.target.value.length);
                        setDismissedTriggerKey(null);
                      }}
                      onClick={(e) => setComposerCursor(e.currentTarget.selectionStart ?? prompt.length)}
                      onSelect={(e) => setComposerCursor(e.currentTarget.selectionStart ?? prompt.length)}
                      onKeyUp={(e) => setComposerCursor(e.currentTarget.selectionStart ?? prompt.length)}
                      onPaste={(e) => {
                        const items = Array.from(e.clipboardData?.items || []);
                        const pastedFiles = items
                          .filter((it) => it.kind === "file")
                          .map((it) => it.getAsFile())
                          .filter((f): f is File => f !== null);
                        if (pastedFiles.length > 0) {
                          e.preventDefault();
                          void uploadBrowserFiles(pastedFiles);
                          return;
                        }
                        const plain = e.clipboardData?.getData("text/plain") || "";
                        if (plain.length >= 32 * 1024 && new Blob([plain]).size >= 32 * 1024) {
                          e.preventDefault();
                          void attachLargeTextPaste(plain);
                        }
                      }}
                      placeholder={
                        isWaiting
                          ? "Queue a follow-up for when the timer fires…"
                          : isRunning
                            ? "Queue a follow-up or steer the active run… (/ or $ for skills)"
                            : settings?.send_shortcut === "mod_enter"
                              ? "Ask anything in this workspace… (/ or $ for skills · ⌘↵ to send)"
                              : "Ask anything in this workspace… (/ for skills & commands, $ for skills)"
                      }
                      onKeyDown={(e) => {
                        if (e.nativeEvent.isComposing) return;
                        const modEnterSend = settings?.send_shortcut === "mod_enter";
                        if (composerMenuOpen) {
                          if (e.key === "ArrowDown" || (e.key === "n" && e.ctrlKey && !e.metaKey && !e.altKey)) {
                            if (composerMenuItems.length > 0) {
                              e.preventDefault();
                              setSlashActiveIdx((idx) => (idx + 1) % composerMenuItems.length);
                            }
                            return;
                          }
                          if (e.key === "ArrowUp" || (e.key === "p" && e.ctrlKey && !e.metaKey && !e.altKey)) {
                            if (composerMenuItems.length > 0) {
                              e.preventDefault();
                              setSlashActiveIdx((idx) => (idx + composerMenuItems.length - 1) % composerMenuItems.length);
                            }
                            return;
                          }
                          if (e.key === "Escape") {
                            e.preventDefault();
                            setDismissedTriggerKey(composerTriggerKey);
                            return;
                          }
                          if (e.key === "Tab" && composerMenuItems.length > 0) {
                            e.preventDefault();
                            handleSelectComposerMenuItem(composerMenuItems[clampedSlashIdx]);
                            return;
                          }
                          if (e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey && composerMenuItems.length > 0) {
                            e.preventDefault();
                            handleSelectComposerMenuItem(composerMenuItems[clampedSlashIdx]);
                            return;
                          }
                        }
                        if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                          e.preventDefault();
                          handleSend(isRunning ? "steer" : "send");
                        } else if (e.key === "Enter" && !e.shiftKey && !modEnterSend) {
                          e.preventDefault();
                          handleSend(isRunning || isWaiting ? "queue" : "send");
                        }
                      }}
                    />

                    <div className="composer-bar">
                      <div className="composer-controls">
                        <div className="capsule-pill">
                          <FlatSelect
                            value={activeThread.model}
                            direction="up"
                            minMenuWidth={256}
                            options={models.map((m) => ({
                              value: m.id,
                              label: m.label,
                              meta: m.provider,
                            }))}
                            onChange={async (val) => {
                              const tid = activeThread.id;
                              activeModelRef.current = val;
                              setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, model: val } : prev));
                              const updated = await api.patchThread(tid, { model: val });
                              setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, ...updated } : prev));
                              await refreshActiveDetails(tid);
                              notify(`Model: ${val}`);
                            }}
                          />
                        </div>

                        <div className={`capsule-pill ${(activeThread.effort || "auto") === "auto" ? "is-pine" : ""}`}>
                          <FlatSelect
                            value={activeThread.effort || "auto"}
                            direction="up"
                            minMenuWidth={230}
                            options={[
                              { value: "auto", label: "Auto", meta: showFullBrand ? "fucking trust us" : "adaptive · max savings" },
                              { value: "low", label: "Low", meta: "fastest" },
                              { value: "medium", label: "Medium", meta: "balanced" },
                              { value: "high", label: "High", meta: "deep" },
                              { value: "xhigh", label: "XHigh", meta: "max depth" },
                            ]}
                            onChange={async (val) => {
                              const tid = activeThread.id;
                              activeEffortRef.current = val;
                              setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, effort: val } : prev));
                              const updated = await api.patchThread(tid, { effort: val });
                              setActiveThread((prev) => (prev && prev.id === tid ? { ...prev, ...updated } : prev));
                              await refreshActiveDetails(tid);
                            }}
                          />
                        </div>

                        <button
                          type="button"
                          className={`capsule-chip ${skillsOpen ? "is-open" : ""}`}
                          onClick={() => {
                            const next = !skillsOpen;
                            setSkillsOpen(next);
                            if (next) refreshThreadSkillsIfStale(activeThread.id, true);
                          }}
                          title="Inspect or insert discovered SKILL.md files (or type / or $ in the composer)"
                        >
                          Skills {skills.filter((s) => s.loaded).length}/{skills.length}
                        </button>

                        <input
                          ref={fileInputRef}
                          type="file"
                          multiple
                          style={{ display: "none" }}
                          onChange={(e) => {
                            const files = Array.from(e.target.files || []);
                            e.target.value = "";
                            if (files.length > 0) void uploadBrowserFiles(files);
                          }}
                        />
                        <button
                          type="button"
                          className="capsule-chip"
                          onClick={() => fileInputRef.current?.click()}
                          title="Attach any file or image (or drag & drop / paste ⌘V)"
                        >
                          <Paperclip size={12} />
                          <span>Attach</span>
                        </button>

                        <button
                          type="button"
                          className={`capsule-chip ${settings?.trust_mode ? "is-trust" : ""}`}
                          onClick={() => void toggleTrustMode()}
                          title={
                            settings?.trust_mode
                              ? "Trust Mode ON: bash uses your Mac's gh/gcloud/aws/ssh credentials without approval prompts (read-only folders & secret redaction stay enforced). Click to switch back to Sandboxed."
                              : "Sandboxed Mode: host credentials require per-command approval. Click to enable Trust / Bypass Mode."
                          }
                        >
                          {settings?.trust_mode ? <Zap size={12} /> : <Shield size={12} />}
                          <span>{settings?.trust_mode ? "Trust" : "Sandboxed"}</span>
                        </button>

                        <ThreadFoldersTrigger
                          thread={activeThread}
                          onAddFolder={handleAddThreadFolder}
                        />

                        {skillsOpen && (
                          <div
                            style={{
                              position: "absolute",
                              bottom: 42,
                              left: isFocusSplit ? "auto" : 0,
                              right: isFocusSplit ? 0 : "auto",
                              width: 340,
                              maxWidth: "calc(100vw - 48px)",
                              maxHeight: 280,
                              overflowY: "auto",
                              background: "var(--bg-white)",
                              border: "1px solid var(--border-primary)",
                              borderRadius: 12,
                              boxShadow: "0 16px 36px rgba(20,25,23,0.14)",
                              padding: 12,
                              zIndex: 60,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                justifyContent: "space-between",
                                alignItems: "center",
                                fontFamily: "var(--font-mono)",
                                fontSize: 11.5,
                                color: "var(--accent-pine)",
                                fontWeight: 600,
                                paddingBottom: 8,
                                borderBottom: "1px solid var(--border-secondary)",
                              }}
                            >
                              <span>DISCOVERED SKILLS ({skills.length})</span>
                              <span style={{ color: "var(--ink-soft)", fontWeight: 400, fontSize: 10.5 }}>
                                Click or type / / $
                              </span>
                            </div>
                            {skills.length === 0 ? (
                              <div style={{ padding: "10px 0", fontSize: 13, color: "var(--ink-muted)" }}>
                                No SKILL.md files found in .agents/skills, .claude/skills, .skills, skills, ~/.agents/skills, or ~/.claude/skills.
                              </div>
                            ) : (
                              skills.map((s) => {
                                const scope = normalizeSkillScope(s);
                                const invocable = s.user_invocable !== false;
                                return (
                                  <button
                                    key={s.name}
                                    type="button"
                                    className="skills-popover-row"
                                    disabled={!invocable}
                                    title={invocable ? `Insert /${s.name} into composer` : "Agent-only skill (user-invocable: false)"}
                                    onClick={() => insertSkillFromPopover(s)}
                                  >
                                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, fontFamily: "var(--font-mono)", fontSize: 12.5 }}>
                                      <strong style={{ color: "var(--ink-primary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                        {invocable ? `/${s.name}` : s.name}
                                      </strong>
                                      <span style={{ display: "inline-flex", alignItems: "center", gap: 5, flexShrink: 0, fontSize: 10.5 }}>
                                        {s.user_invocation_only ? (
                                          <span className="composer-slash-manual">manual</span>
                                        ) : null}
                                        {!invocable ? (
                                          <span className="composer-slash-manual">agent-only</span>
                                        ) : null}
                                        <span className={`composer-slash-badge is-${scope}`}>{scope}</span>
                                        {s.loaded ? (
                                          <span style={{ color: "var(--accent-pine)", fontWeight: 600 }}>LOADED</span>
                                        ) : null}
                                      </span>
                                    </div>
                                    {s.description ? (
                                      <div style={{ fontSize: 12, color: "var(--ink-muted)", marginTop: 2 }}>{s.description}</div>
                                    ) : null}
                                  </button>
                                );
                              })
                            )}
                          </div>
                        )}
                      </div>

                      <div className="composer-actions">
                        {isRunning ? (
                          <>
                            <button
                              type="button"
                              className="capsule-action-ghost"
                              onClick={() => handleSend("queue")}
                              title="Queue for next turn (Enter)"
                            >
                              Queue
                            </button>
                            <button
                              type="button"
                              className="capsule-action-pine"
                              onClick={() => handleSend("steer")}
                              title="Steer current run (⌘Enter)"
                            >
                              Steer
                            </button>
                            <button
                              type="button"
                              className="capsule-stop-circle"
                              onClick={async () => {
                                await api.abortThread(activeThread.id);
                                notify("Stopping run…");
                              }}
                              title="Stop active run"
                              aria-label="Stop active run"
                            >
                              <Square size={12} fill="currentColor" />
                            </button>
                          </>
                        ) : isWaiting ? (
                          <>
                            <button
                              type="button"
                              className="capsule-action-ghost"
                              onClick={() => handleSend("send")}
                              title="Wake timer and send now (⌘Enter)"
                            >
                              Wake
                            </button>
                            <button
                              type="button"
                              className="capsule-action-pine"
                              onClick={() => handleSend("queue")}
                              title="Queue for when timer fires (Enter)"
                            >
                              Queue
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            className={`capsule-send-circle ${prompt.trim() || attachedFiles.length > 0 ? "is-ready" : ""}`}
                            onClick={() => handleSend("send")}
                            title="Send (Enter)"
                            aria-label="Send message"
                          >
                            <ArrowUp size={16} strokeWidth={2.2} />
                          </button>
                        )}
                      </div>
                    </div>
                  </div>
                </div>
              </div>

              {/* ── Collapsible Terminal Drawer (Bottom Dock) ────────────── */}
              {terminalOpen && (settings?.terminal_position || "bottom") === "bottom" && (() => {
                const pendingEvs = activeThread.pending_shell_events || [];
                const lastEv = pendingEvs[pendingEvs.length - 1];
                const lastFailed = pendingEvs.some((e) => e.exit_code !== 0);
                const canSendTerm =
                  !shellRunning &&
                  (pendingEvs.length > 0 ||
                    (termTab === "shell" && terminalText.trim().length > 0 && !terminalText.startsWith("# Local shell in")));
                return (
                <>
                <div
                  className="pane-resizer is-horizontal"
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label="Resize terminal drawer height"
                  title="Drag to resize terminal · Double-click to reset"
                  onPointerDown={(e) => startPaneResize("terminal", e)}
                  onDoubleClick={() => resetPaneSize("terminal")}
                />
                <section className="term-drawer" data-slot="terminal" data-terminal-dock="bottom">
                  <div className="term-bar">
                    <div style={{ display: "flex", gap: 16, alignItems: "center" }}>
                      {(["shell", "bash", "logs", "events"] as const).map((t) => (
                        <button
                          key={t}
                          type="button"
                          onClick={() => setTermTab(t)}
                          style={{
                            color: termTab === t ? "var(--accent-pine)" : "var(--ink-muted)",
                            fontWeight: termTab === t ? 600 : 400,
                          }}
                        >
                          {t === "shell"
                            ? "local shell"
                            : t === "bash"
                              ? "agent bash"
                              : t === "logs"
                                ? "session/logs/"
                                : "events.jsonl"}
                        </button>
                      ))}
                      {shellRunning && (
                        <span style={{ color: "var(--accent-pine)", fontSize: 12 }}>running…</span>
                      )}
                    </div>
                    <div style={{ display: "flex", gap: 10, alignItems: "center" }}>
                      {canSendTerm && (
                        <button
                          type="button"
                          className={`term-send-btn ${lastFailed ? "is-err" : ""}`}
                          title="Feed this local shell output directly to the agent now"
                          onClick={async () => {
                            const tid = activeThread.id;
                            const mode: "send" | "queue" | "steer" = isRunning ? "steer" : "send";
                            let nextPrompt: string;
                            if (pendingEvs.length > 0) {
                              nextPrompt = lastFailed
                                ? `Fix the error from my recent local shell run (${lastEv?.command || "command"}, exit ${lastEv?.exit_code ?? 1}).`
                                : `Review the output from my recent local shell run (${lastEv?.command || "command"}) and continue.`;
                            } else {
                              const snippet = terminalText.slice(-2200);
                              nextPrompt = `Here is the recent local shell output:\n\`\`\`\n${snippet}\n\`\`\`\nPlease inspect and fix any issue.`;
                            }
                            try {
                              await api.sendMessage(tid, {
                                prompt: nextPrompt,
                                mode,
                                model: activeModelRef.current || activeThread.model,
                                effort: activeEffortRef.current || activeThread.effort,
                              });
                              notify(lastFailed ? "Sent terminal error to agent" : "Sent terminal output to agent");
                              await refreshActiveDetails(tid);
                              requestAnimationFrame(() => scrollToBottom(true));
                            } catch (err) {
                              notify(err instanceof Error ? err.message : "Failed sending terminal output");
                            }
                          }}
                        >
                          {lastFailed ? "Fix with agent →" : "Send to agent →"}
                        </button>
                      )}
                      <button
                        type="button"
                        className="term-dock-btn"
                        title="Dock terminal on the right side"
                        onClick={async () => {
                          const updated = await api.patchSettings({ terminal_position: "right" });
                          setSettings(updated);
                          notify("Terminal docked right");
                        }}
                      >
                        <PanelRight size={13} />
                      </button>
                      <button type="button" onClick={() => setTerminalOpen(false)} aria-label="Close terminal">
                        ✕
                      </button>
                    </div>
                  </div>
                  <div className="term-body" ref={termBodyRef}>
                    {terminalText}
                  </div>
                  {termTab === "shell" && (
                    <form
                      className="term-input-row"
                      onSubmit={(e) => {
                        e.preventDefault();
                        const cmd = shellInput.trim();
                        if (!cmd || shellRunning) return;
                        setShellInput("");
                        handleRunInTerminal(cmd);
                      }}
                    >
                      <span className="term-prompt">$</span>
                      <input
                        className="term-input"
                        value={shellInput}
                        disabled={shellRunning}
                        onChange={(e) => setShellInput(e.target.value)}
                        placeholder={`Run command in ${activeThread.branch || activeThread.project_name}…`}
                      />
                    </form>
                  )}
                </section>
                </>
                );
              })()}
            </>
          )}
        </main>

        {/* ── Collapsible Terminal Drawer (Right Dock) ──────────────────── */}
        {terminalOpen && activeThread && !activeAgent && (settings?.terminal_position || "bottom") === "right" && (() => {
          const pendingEvs = activeThread.pending_shell_events || [];
          const lastEv = pendingEvs[pendingEvs.length - 1];
          const lastFailed = pendingEvs.some((e) => e.exit_code !== 0);
          const canSendTerm =
            !shellRunning &&
            (pendingEvs.length > 0 ||
              (termTab === "shell" && terminalText.trim().length > 0 && !terminalText.startsWith("# Local shell in")));
          return (
            <>
              <div
                className="pane-resizer is-vertical"
                role="separator"
                aria-orientation="vertical"
                aria-label="Resize right terminal pane"
                title="Drag to resize terminal · Double-click to reset"
                onPointerDown={(e) => startPaneResize("terminal", e)}
                onDoubleClick={() => resetPaneSize("terminal")}
              />
              <section className="term-drawer term-drawer--right" data-slot="terminal" data-terminal-dock="right">
                <div className="term-bar">
                  <div style={{ display: "flex", gap: 12, alignItems: "center", minWidth: 0, overflow: "hidden" }}>
                    {(["shell", "bash", "logs", "events"] as const).map((t) => (
                      <button
                        key={t}
                        type="button"
                        onClick={() => setTermTab(t)}
                        style={{
                          color: termTab === t ? "var(--accent-pine)" : "var(--ink-muted)",
                          fontWeight: termTab === t ? 600 : 400,
                          whiteSpace: "nowrap",
                        }}
                      >
                        {t === "shell" ? "shell" : t === "bash" ? "bash" : t === "logs" ? "logs" : "events"}
                      </button>
                    ))}
                  </div>
                  <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                    {canSendTerm && (
                      <button
                        type="button"
                        className={`term-send-btn ${lastFailed ? "is-err" : ""}`}
                        title="Feed this local shell output directly to the agent now"
                        onClick={async () => {
                          const tid = activeThread.id;
                          const mode: "send" | "queue" | "steer" = isRunning ? "steer" : "send";
                          let nextPrompt: string;
                          if (pendingEvs.length > 0) {
                            nextPrompt = lastFailed
                              ? `Fix the error from my recent local shell run (${lastEv?.command || "command"}, exit ${lastEv?.exit_code ?? 1}).`
                              : `Review the output from my recent local shell run (${lastEv?.command || "command"}) and continue.`;
                          } else {
                            const snippet = terminalText.slice(-2200);
                            nextPrompt = `Here is the recent local shell output:\n\`\`\`\n${snippet}\n\`\`\`\nPlease inspect and fix any issue.`;
                          }
                          try {
                            await api.sendMessage(tid, {
                              prompt: nextPrompt,
                              mode,
                              model: activeModelRef.current || activeThread.model,
                              effort: activeEffortRef.current || activeThread.effort,
                            });
                            notify(lastFailed ? "Sent terminal error to agent" : "Sent terminal output to agent");
                            await refreshActiveDetails(tid);
                            requestAnimationFrame(() => scrollToBottom(true));
                          } catch (err) {
                            notify(err instanceof Error ? err.message : "Failed sending terminal output");
                          }
                        }}
                      >
                        {lastFailed ? "Fix →" : "Send →"}
                      </button>
                    )}
                    <button
                      type="button"
                      className="term-dock-btn"
                      title="Dock terminal at the bottom"
                      onClick={async () => {
                        const updated = await api.patchSettings({ terminal_position: "bottom" });
                        setSettings(updated);
                        notify("Terminal docked bottom");
                      }}
                    >
                      <PanelBottom size={13} />
                    </button>
                    <button type="button" onClick={() => setTerminalOpen(false)} aria-label="Close terminal">
                      ✕
                    </button>
                  </div>
                </div>
                <div className="term-body" ref={termBodyRef}>
                  {terminalText}
                </div>
                {termTab === "shell" && (
                  <form
                    className="term-input-row"
                    onSubmit={(e) => {
                      e.preventDefault();
                      const cmd = shellInput.trim();
                      if (!cmd || shellRunning) return;
                      setShellInput("");
                      handleRunInTerminal(cmd);
                    }}
                  >
                    <span className="term-prompt">$</span>
                    <input
                      className="term-input"
                      value={shellInput}
                      disabled={shellRunning}
                      onChange={(e) => setShellInput(e.target.value)}
                      placeholder={`Run command in ${activeThread.branch || activeThread.project_name}…`}
                    />
                  </form>
                )}
              </section>
            </>
          );
        })()}

        {inspectorOpen && activeThread && !activeAgent && (
          <>
          <div
            className="pane-resizer is-vertical"
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize inspector panel"
            title="Drag to resize inspector · Double-click to reset"
            onPointerDown={(e) => startPaneResize("inspector", e)}
            onDoubleClick={() => resetPaneSize("inspector")}
          />
          <Inspector
            thread={activeThread}
            transcript={transcript}
            artifacts={artifacts}
            diff={diffPayload}
            diffLoading={diffLoading}
            onRefreshDiff={() => refreshDiff(activeThread.id)}
            diffLayout={settings?.diff_layout || "unified"}
            diffColorScheme={settings?.diff_color_scheme || "standard"}
            diffIgnoreWhitespace={Boolean(settings?.diff_ignore_whitespace)}
            diffDefaultExpanded={settings?.diff_default_expanded !== false}
            onPatchSettings={(patch) => {
              void api.patchSettings(patch).then(setSettings).catch(() => {});
            }}
            selectedArtifact={selectedArtifact}
            onSelectArtifact={setSelectedArtifact}
            onRefreshArtifacts={() => {
              const tid = activeThread.id;
              api
                .listArtifacts(tid)
                .then((r) => {
                  threadCacheRef.current.setArtifacts(tid, r.artifacts);
                  if (wantedThreadRef.current === tid) setArtifacts(r.artifacts);
                })
                .catch(() => {});
            }}
            mcpApps={mcpApps}
            selectedMcpAppId={selectedMcpAppId}
            onSelectMcpApp={setSelectedMcpAppId}
            onMcpAppsChanged={(nextViews) => {
              if (nextViews) {
                setMcpApps(nextViews);
              } else {
                api
                  .listMcpApps(activeThread.id)
                  .then((r) => setMcpApps(r.views || []))
                  .catch(() => {});
              }
            }}
            onMcpAppSendMessage={handleMcpAppSendMessage}
            onMcpAppUpdateContext={handleMcpAppUpdateContext}
            activeTab={inspectorTab}
            onTabChange={(tab) => {
              setInspectorTab(tab);
              if (tab === "diff") refreshDiff(activeThread.id);
            }}
            onAddNote={(note) => {
              setAttachments((p) => [...p, note]);
              notify("Added note to composer");
            }}
            onOpenEditor={() => nativeOpenEditor(activeThread.workspace_path)}
            onCommit={async (msg) => {
              try {
                const res = await api.commit(activeThread.id, msg);
                diffCacheRef.current.delete(activeThread.id);
                notify(`Committed ${res.sha}`);
                await refreshActiveDetails(activeThread.id, { force: true });
                if (inspectorOpenRef.current && inspectorTabRef.current === "diff") {
                  refreshDiff(activeThread.id);
                }
              } catch (err) {
                notify(err instanceof Error ? err.message : "Commit failed");
              }
            }}
            onOpenPr={async () => {
              try {
                const res = await api.openPr(activeThread.id, activeThread.title, true);
                notify(`Opened Draft PR: ${res.pr_url}`);
                await refreshActiveDetails(activeThread.id);
              } catch (err) {
                notify(err instanceof Error ? err.message : "Open PR failed");
              }
            }}
            onPrune={async (index) => {
              const tid = activeThread.id;
              const res = await api.pruneTranscript(tid, index);
              transcriptCacheRef.current.set(tid, { entries: res.entries, turns: activeThread.turns });
              setTranscript(res.entries);
              notify(`Pruned ${(res.bytes_saved / 1000).toFixed(1)} KB from transcript.json`);
            }}
            onRollback={async () => {
              const tid = activeThread.id;
              const res = await api.rollbackTranscript(tid);
              transcriptCacheRef.current.set(tid, { entries: res.entries, turns: activeThread.turns });
              setTranscript(res.entries);
              notify("Rolled back to transcript.last_good.json");
            }}
            onNotify={notify}
            savingsConfig={savingsConfig}
            selectedTurn={selectedTurn}
            targetForkTurn={targetForkTurn}
            turnPickerOpenSignal={turnPickerOpenSignal}
            onTurnPickerSignalConsumed={consumeTurnPickerSignal}
            onSelectTurn={(n) => {
              setSelectedTurn(n);
              const node = document.getElementById(`turn-${n}`);
              if (node) {
                stickToBottomRef.current = n === activeThread.turns;
                node.scrollIntoView({ behavior: "smooth", block: "start" });
                node.classList.remove("is-jumped");
                void node.offsetWidth;
                node.classList.add("is-jumped");
              }
            }}
            onCopyConversation={async () => {
              const parts: string[] = [];
              if (activeThread.title) parts.push(`# ${activeThread.title}`);
              let count = 0;
              for (const item of activeThread.history || []) {
                if (item.kind === "user" && item.text?.trim()) {
                  parts.push(`## User\n\n${item.text.trim()}`);
                  count++;
                } else if (item.kind === "turn" && item.text?.trim()) {
                  parts.push(`## Assistant\n\n${item.text.trim()}`);
                  count++;
                }
              }
              if (parts.length === 0) {
                notify("Nothing to copy yet");
                return;
              }
              await navigator.clipboard.writeText(parts.join("\n\n---\n\n"));
              notify(`Copied full conversation (${count} messages)`);
            }}
            onForkThread={async () => {
              const forked = await api.forkThread(activeThread.id, targetForkTurn);
              setThreads(await api.listThreads());
              await openThread(forked.id);
              notify(`Forked thread at T${targetForkTurn}`);
            }}
            onSwitchWorkspaceMode={async (mode) => {
              try {
                await api.patchThread(activeThread.id, { workspace_mode: mode });
              } catch (err) {
                notify(err instanceof Error ? err.message : "Failed creating worktree");
              }
              await refreshActiveDetails(activeThread.id);
            }}
            onRestoreArchived={async () => {
              await api.patchThread(activeThread.id, { archived: false });
              setThreads(await api.listThreads());
              await refreshActiveDetails(activeThread.id);
              notify("Restored thread from archive");
            }}
          />
          </>
        )}

        {voiceOpen && (
          <VoiceCopilotPane
            config={voiceConfig}
            status={voiceCopilot.status}
            errorMessage={voiceCopilot.errorMessage}
            micMuted={voiceCopilot.micMuted}
            vadEnabled={voiceCopilot.vadEnabled}
            vadStats={voiceCopilot.vadStats}
            usage={voiceCopilot.usage}
            speaking={voiceCopilot.speaking}
            acting={voiceCopilot.acting}
            autoReport={voiceAutoReport}
            onToggleAutoReport={() => setVoiceAutoReport((v) => !v)}
            onToggleVad={voiceCopilot.toggleVad}
            model={voiceModel}
            onModelChange={setVoiceModel}
            voice={voiceName}
            onVoiceChange={setVoiceName}
            personality={voicePersonality}
            onPersonalityChange={(p) => {
              setVoicePersonality(p);
              try {
                localStorage.setItem("ofch_voice_personality", p);
                if (p === "gloves_off") localStorage.setItem("ofch_voice_easter_unlocked", "1");
              } catch {
                /* ignore */
              }
              if (p === "gloves_off") {
                if (voiceName === "Aoede") setVoiceName("Fenrir");
                notify("Gloves are off, baby! R-Rated Voice Director active.");
              } else {
                notify("Voice Director switched back to Default.");
              }
            }}
            deviceId={voiceDeviceId}
            onDeviceIdChange={setVoiceDeviceId}
            devices={voiceDevices}
            transcript={voiceCopilot.transcript}
            metrics={voiceCopilot.metrics}
            runningThreads={runningThreads}
            onSelectThread={(tid) => {
              setActiveAgent(null);
              void openThread(tid);
            }}
            onConnect={() => void voiceCopilot.connect()}
            onDisconnect={voiceCopilot.disconnect}
            onToggleMute={voiceCopilot.toggleMute}
            onSendText={voiceCopilot.sendText}
            onClearTranscript={voiceCopilot.clearTranscript}
            getAudioLevel={voiceCopilot.getAudioLevel}
            onClose={() => setVoiceOpen(false)}
          />
        )}
      </div>

      {/* ── Add Folder Fallback Modal (Browser mode) ──────────────────────── */}
      {addFolderOpen && (
        <div className="modal-backdrop" onClick={(e) => e.target === e.currentTarget && setAddFolderOpen(false)}>
          <div className="modal-card">
            <h2 style={{ margin: 0, fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 26 }}>
              Add project folder
            </h2>
            <input
              autoFocus
              className="field-input"
              value={folderPathInput}
              onChange={(e) => setFolderPathInput(e.target.value)}
              placeholder="/Users/you/path/to/repo"
              onKeyDown={(e) => e.key === "Enter" && folderPathInput.trim() && finishAddProject(folderPathInput)}
            />
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="ghost-btn" onClick={() => setAddFolderOpen(false)}>
                Cancel
              </button>
              <button type="button" className="send-btn" onClick={() => folderPathInput.trim() && finishAddProject(folderPathInput)}>
                Add folder
              </button>
            </div>
          </div>
        </div>
      )}

      {pendingDeleteProject && (
        <div
          className="modal-backdrop"
          onClick={(e) => e.target === e.currentTarget && setPendingDeleteProject(null)}
        >
          <div className="modal-card" style={{ maxWidth: 440 }}>
            <h2 style={{ margin: 0, fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 25 }}>
              Remove “{pendingDeleteProject.project.name}”?
            </h2>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-muted)", lineHeight: 1.55 }}>
              This removes <strong>{pendingDeleteProject.project.name}</strong> and its{" "}
              <strong>
                {pendingDeleteProject.threadCount} thread{pendingDeleteProject.threadCount === 1 ? "" : "s"}
              </strong>{" "}
              from the sidebar. Your local files at{" "}
              <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>{pendingDeleteProject.project.path}</code>{" "}
              are never modified or deleted.
            </p>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
              <button type="button" className="ghost-btn" onClick={() => setPendingDeleteProject(null)}>
                Cancel
              </button>
              <button
                type="button"
                className="danger-btn"
                onClick={() => void finishDeleteProject(pendingDeleteProject.project)}
              >
                Remove folder
              </button>
            </div>
          </div>
        </div>
      )}

      {pendingDeleteThreads && pendingDeleteThreads.length > 0 && (() => {
        const count = pendingDeleteThreads.length;
        const runningCount = pendingDeleteThreads.filter((t) => t.status === "running").length;
        const preview = pendingDeleteThreads.slice(0, 5);
        const remaining = count - preview.length;
        return (
          <div
            className="modal-backdrop"
            onClick={(e) => !deletingThreads && e.target === e.currentTarget && setPendingDeleteThreads(null)}
          >
            <div
              className="modal-card"
              style={{ maxWidth: 450 }}
              role="dialog"
              aria-modal="true"
              aria-label={`Delete ${count} ${count === 1 ? "thread" : "threads"} permanently`}
            >
              <h2 style={{ margin: 0, fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 25 }}>
                Delete {count} {count === 1 ? "thread" : "threads"} permanently?
              </h2>
              <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-muted)", lineHeight: 1.55 }}>
                This permanently removes{" "}
                <strong>
                  {count} selected {count === 1 ? "thread" : "threads"}
                </strong>{" "}
                and {count === 1 ? "its" : "their"} local session history. Your project files are never modified or
                deleted.
                {runningCount > 0 && (
                  <>
                    {" "}
                    <strong style={{ color: "var(--accent-error)" }}>
                      {runningCount} running {runningCount === 1 ? "task" : "tasks"} will be stopped.
                    </strong>
                  </>
                )}
              </p>
              <div className="bulk-del-list">
                {preview.map((t) => (
                  <div key={t.id} className="bulk-del-item">
                    <span className="bulk-del-title">{t.title}</span>
                    <span className="bulk-del-proj">{t.project_name}</span>
                  </div>
                ))}
                {remaining > 0 && (
                  <div className="bulk-del-more">
                    + {remaining} more {remaining === 1 ? "thread" : "threads"}
                  </div>
                )}
              </div>
              <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
                <button
                  type="button"
                  className="ghost-btn"
                  disabled={deletingThreads}
                  onClick={() => setPendingDeleteThreads(null)}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="danger-btn"
                  disabled={deletingThreads}
                  onClick={() => void finishBulkDeleteThreads(pendingDeleteThreads)}
                >
                  {deletingThreads
                    ? "Deleting…"
                    : `Delete ${count} ${count === 1 ? "thread" : "threads"}`}
                </button>
              </div>
            </div>
          </div>
        );
      })()}

      {settingsOpen && settings && (
        <SettingsModal
          settings={settings}
          models={models}
          cloudStatus={cloudStatus}
          initialTab={settingsTab}
          updater={updater}
          keybindings={keybindings}
          keybindingsPath={keybindingsPath}
          onSaveKeybindings={async (nextRules) => {
            const saved = await api.putKeybindings(nextRules);
            setKeybindings(saved.rules || []);
            setKeybindingsPath(saved.path || "");
          }}
          onSave={async (patch) => {
            const updated = await api.patchSettings(patch);
            setSettings(updated);
            setDailyCap(updated.cost_caps_enabled ? Math.max(0, updated.daily_cost_cap_usd || 0) : 0);
            applyThemeToDocument(resolveEffectiveTheme(updated, osPrefersDark));
            await refreshCloud();
            notify("Settings saved locally");
          }}
          onThemePatch={async (patch) => {
            const updated = await api.patchSettings(patch);
            setSettings(updated);
            applyThemeToDocument(resolveEffectiveTheme(updated, osPrefersDark));
            applyTypographyAndDensity({
              fontSans: updated.font_sans,
              fontMono: updated.font_mono,
              fontComposer: updated.font_composer,
              fontSizeUi: updated.font_size_ui,
              fontSizeCode: updated.font_size_code,
              fontSizeComposer: updated.font_size_composer,
              density: updated.ui_density,
              chatWidth: updated.chat_width,
              sidebarWidth: updated.sidebar_width,
              inspectorWidth: updated.inspector_width,
              terminalHeight: updated.terminal_height,
            });
          }}
          onResetDefaults={resetAppearanceToDefault}
          onReloadThemes={async () => {
            const fresh = await api.reloadThemes();
            setSettings(fresh);
          }}
          onNotify={notify}
          onOpenCloudLogin={openSignInScreen}
          onCloudSignOut={async () => {
            await api.cloudSignOut();
            setSettings(await api.getSettings());
            setSettingsOpen(false);
            setOnboardingDismissed(false);
            setConfirmProviderChoice(false);
            await refreshCloud();
            notify("Signed out of One AI Cloud");
          }}
          onSyncCloudSkills={async () => {
            try {
              const r = await api.cloudSyncSkills();
              skillsCacheRef.current.clear();
              if (activeThread) {
                syncSkillsForThread(activeThread, true);
                await refreshActiveDetails(activeThread.id);
              }
              notify(`Synced ${r.count} company skills`);
            } catch (err) {
              notify(err instanceof Error ? err.message : "Skill sync failed");
            }
          }}
          onClose={() => setSettingsOpen(false)}
        />
      )}

      {showOnboarding && activeOnboarding && settings && (
        <OnboardingScreen
          onboarding={activeOnboarding}
          settings={settings}
          cloudStatus={cloudStatus}
          hasExistingThreads={threads.length > 0}
          onSignInStarted={() => setConfirmProviderChoice(true)}
          onAuthComplete={async () => {
            setConfirmProviderChoice(true);
            setSettings(await api.getSettings());
            await refreshCloud();
            notify("Signed in to One AI Cloud");
          }}
          onRefreshCloud={async () => {
            setSettings(await api.getSettings());
            await refreshCloud();
          }}
          onSaveSettings={async (patch) => {
            const updated = await api.patchSettings(patch);
            setSettings(updated);
            setConfirmProviderChoice(false);
            await refreshCloud();
            const liveModels = await api.models().catch(() => null);
            if (liveModels && liveModels.length > 0) setModels(liveModels);
            notify("Provider configured: ready to run");
          }}
          onSignOut={async () => {
            setConfirmProviderChoice(false);
            await api.cloudSignOut();
            setSettings(await api.getSettings());
            await refreshCloud();
            notify("Signed out");
          }}
          onSkip={() => {
            setConfirmProviderChoice(false);
            setOnboardingDismissed(true);
          }}
        />
      )}

      {promoteProject !== undefined && (
        <PromoteAutopilotModal
          project={promoteProject}
          models={models}
          onPromoted={async (slug) => {
            await refreshCloud();
            await selectCloudAgent(slug);
            notify("Promoted repo to 24/7 Cloud Autopilot");
          }}
          onClose={() => setPromoteProject(undefined)}
        />
      )}

      {remoteModalOpen && (
        <RemoteModal
          status={remoteStatus}
          onStatusChange={setRemoteStatus}
          onOpenCloudLogin={openSignInScreen}
          onNotify={notify}
          onClose={() => setRemoteModalOpen(false)}
        />
      )}

      {quickThemeOpen && (
        <QuickThemePicker
          activeTheme={effectiveActiveTheme}
          appearanceMode={settings?.appearance_mode || effectiveActiveTheme.mode}
          customThemes={settings?.custom_themes || []}
          onSelectTheme={(t: CustomTheme) => void selectTheme(t.id)}
          onChangeAppearance={(mode) => void setAppearanceMode(mode)}
          onClearActiveCss={effectiveActiveTheme.css ? () => void clearActiveThemeCss() : undefined}
          onResetDefaults={() => void resetAppearanceToDefault()}
          onOpenStudio={() => openSettings("themes")}
          onClose={() => setQuickThemeOpen(false)}
        />
      )}

      {cmdkOpen && (
        <CommandPalette
          actions={paletteActions}
          activeThreadId={activeThread?.id || null}
          activeThreadTitle={activeThread?.title}
          onJumpToSessionMatch={(m) => void handleJumpToSessionMatch(m)}
          onClose={() => setCmdkOpen(false)}
        />
      )}

      {voiceRequest && (
        <div className="modal-backdrop">
          <div className="modal-card" style={{ maxWidth: 480 }} role="dialog" aria-label={voiceRequest.title}>
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)", fontWeight: 600 }}>
              REQUESTED BY VOICE
            </div>
            <h2 style={{ margin: 0, fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 25 }}>
              {voiceRequest.title}
            </h2>
            <div style={{ fontSize: 13.5, color: "var(--ink-muted)", overflowWrap: "anywhere" }}>{voiceRequest.target}</div>
            <div
              style={{
                maxHeight: 220,
                overflowY: "auto",
                padding: "10px 12px",
                borderRadius: 8,
                border: "1px solid var(--border-secondary)",
                fontSize: 14,
                lineHeight: 1.5,
                whiteSpace: "pre-wrap",
                overflowWrap: "anywhere",
              }}
            >
              {voiceRequest.detail}
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
              <button
                type="button"
                className="ghost-btn"
                disabled={voiceRequestBusy}
                onClick={() => void settleVoiceRequest(false)}
              >
                Dismiss
              </button>
              <button
                type="button"
                className="send-btn"
                disabled={voiceRequestBusy}
                onClick={() => void settleVoiceRequest(true)}
              >
                {voiceRequestBusy ? "Working…" : voiceRequest.confirmLabel}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Settings has its own update row, and the card would cover its save button. */}
      {!settingsOpen && <UpdateCard updater={updater} runningTasks={runningThreads.length} />}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
