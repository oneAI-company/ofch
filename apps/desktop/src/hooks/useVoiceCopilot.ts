import { useCallback, useEffect, useRef, useState } from "react";
import { api, ensureIpcToken } from "../lib/api";
import { AudioPlayer, MicCapture, type VadStats } from "../lib/voiceAudio";
import { buildHarnessVoiceClientInit, type VoiceAuthMode, type VoicePersonality } from "../lib/voiceTools";

export type VoiceConnectionStatus = "disconnected" | "connecting" | "live" | "error";

export interface VoiceConfig {
  default_auth_mode: VoiceAuthMode;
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
}

export interface VoiceTranscriptItem {
  id: string;
  role: "user" | "assistant" | "tool" | "report" | "system";
  text: string;
  detail?: string;
  timestamp: number;
  latencyMs?: number;
  streaming?: boolean;
}

export interface VoiceToolInvocation {
  id: string;
  name: string;
  args: Record<string, unknown>;
}

export interface VoiceMetrics {
  lastToolMs: number | null;
  avgToolMs: number | null;
  lastTtfaMs: number | null;
  setupMs: number | null;
}

export interface VoiceUsageStats {
  audioInputTokens: number;
  textInputTokens: number;
  audioOutputTokens: number;
  textOutputTokens: number;
  thoughtsTokens: number;
  totalTokens: number;
  lastPromptTokens: number;
  recyclesCount: number;
  costUsd: number;
  turnsReported: number;
}

const EMPTY_USAGE: VoiceUsageStats = {
  audioInputTokens: 0,
  textInputTokens: 0,
  audioOutputTokens: 0,
  textOutputTokens: 0,
  thoughtsTokens: 0,
  totalTokens: 0,
  lastPromptTokens: 0,
  recyclesCount: 0,
  costUsd: 0,
  turnsReported: 0,
};

const EMPTY_VAD_STATS: VadStats = {
  engine: "silero-v6",
  gateOpen: false,
  speechProb: 0,
  gatedMs: 0,
  streamedMs: 0,
  savedAudioTokens: 0,
};

// Standard Gemini Live API rates (USD per 1M tokens)
const LIVE_AUDIO_IN_PER_1M = 3.0;
const LIVE_TEXT_IN_PER_1M = 0.75;
const LIVE_AUDIO_OUT_PER_1M = 12.0;
const LIVE_TEXT_OUT_PER_1M = 4.5;

function parseUsageMetadata(um: Record<string, any>): VoiceUsageStats {
  let audioIn = 0;
  let textIn = 0;
  for (const d of Array.isArray(um.promptTokensDetails) ? um.promptTokensDetails : []) {
    const mod = String(d?.modality || "").toUpperCase();
    const count = Number(d?.tokenCount || 0) || 0;
    if (mod === "AUDIO") audioIn += count;
    else textIn += count;
  }
  const promptTotal = Number(um.promptTokenCount || 0) || 0;
  if (promptTotal > audioIn + textIn) {
    textIn += promptTotal - (audioIn + textIn);
  }

  let audioOut = 0;
  let textOut = 0;
  const outDetails = Array.isArray(um.candidatesTokensDetails)
    ? um.candidatesTokensDetails
    : Array.isArray(um.responseTokensDetails)
      ? um.responseTokensDetails
      : [];
  for (const d of outDetails) {
    const mod = String(d?.modality || "").toUpperCase();
    const count = Number(d?.tokenCount || 0) || 0;
    if (mod === "AUDIO") audioOut += count;
    else textOut += count;
  }
  const respTotal = Number(um.responseTokenCount ?? um.candidatesTokenCount ?? 0) || 0;
  if (respTotal > audioOut + textOut) {
    if (audioOut > 0) audioOut += respTotal - (audioOut + textOut);
    else textOut += respTotal - (audioOut + textOut);
  }

  const thoughts = Number(um.thoughtsTokenCount || 0) || 0;
  const total = Math.max(
    Number(um.totalTokenCount || 0) || 0,
    audioIn + textIn + audioOut + textOut + thoughts,
  );
  const costUsd =
    (audioIn * LIVE_AUDIO_IN_PER_1M +
      textIn * LIVE_TEXT_IN_PER_1M +
      audioOut * LIVE_AUDIO_OUT_PER_1M +
      (textOut + thoughts) * LIVE_TEXT_OUT_PER_1M) /
    1_000_000;

  return {
    audioInputTokens: audioIn,
    textInputTokens: textIn,
    audioOutputTokens: audioOut,
    textOutputTokens: textOut,
    thoughtsTokens: thoughts,
    totalTokens: total,
    lastPromptTokens: Math.max(promptTotal, audioIn + textIn),
    recyclesCount: 0,
    costUsd,
    turnsReported: 1,
  };
}

function addUsage(a: VoiceUsageStats, b: VoiceUsageStats | null): VoiceUsageStats {
  if (!b) return a;
  return {
    audioInputTokens: a.audioInputTokens + b.audioInputTokens,
    textInputTokens: a.textInputTokens + b.textInputTokens,
    audioOutputTokens: a.audioOutputTokens + b.audioOutputTokens,
    textOutputTokens: a.textOutputTokens + b.textOutputTokens,
    thoughtsTokens: a.thoughtsTokens + b.thoughtsTokens,
    totalTokens: a.totalTokens + b.totalTokens,
    lastPromptTokens: b.lastPromptTokens > 0 ? b.lastPromptTokens : a.lastPromptTokens,
    recyclesCount: a.recyclesCount + b.recyclesCount,
    costUsd: a.costUsd + b.costUsd,
    turnsReported: a.turnsReported + b.turnsReported,
  };
}

function buildCompactMemorySummary(items: VoiceTranscriptItem[]): string {
  // Factual past-tense summary only — never echo raw assistant "I've instructed..." phrases
  // so Gemini Live doesn't replay already-completed actions after compaction.
  const recent = items
    .filter((i) => i.role === "user" || i.role === "tool" || i.role === "report")
    .slice(-6)
    .map((i) => {
      const tag = i.role === "user" ? "User asked" : i.role === "tool" ? "Ran tool" : "Completed";
      const snippet = (i.detail ? `${i.text} (${i.detail})` : i.text).replace(/\s+/g, " ").trim().slice(0, 90);
      return `- ${tag}: ${snippet}`;
    });
  if (recent.length === 0) return "";
  return (`[ALREADY COMPLETED — do not repeat or re-run]:\n` + recent.join("\n")).slice(0, 560);
}

function joinStreamingChunk(existing: string, chunk: string): string {
  if (!existing || !chunk) return existing + chunk;
  const endsSentence = /[.!?,;:]$/.test(existing);
  const startsWord = /^[A-Za-z0-9"'(]/.test(chunk);
  return endsSentence && startsWord ? `${existing} ${chunk}` : existing + chunk;
}

interface UseVoiceCopilotOptions {
  config: VoiceConfig | null;
  model: string;
  voice: string;
  personality?: VoicePersonality;
  deviceId: string;
  getWorkspaceSnapshot: () => string;
  onExecuteTool: (call: VoiceToolInvocation) => Promise<Record<string, unknown>>;
}

function makeId(prefix: string): string {
  return `${prefix}_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
}

async function decodeWsData(data: unknown): Promise<string> {
  if (typeof data === "string") return data;
  if (data instanceof Blob) return await data.text();
  if (data instanceof ArrayBuffer) return new TextDecoder().decode(data);
  return String(data ?? "");
}

export function useVoiceCopilot({
  config,
  model,
  voice,
  personality = "default",
  deviceId,
  getWorkspaceSnapshot,
  onExecuteTool,
}: UseVoiceCopilotOptions) {
  const [status, setStatus] = useState<VoiceConnectionStatus>("disconnected");
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [micMuted, setMicMuted] = useState(false);
  const [vadEnabled, setVadEnabled] = useState<boolean>(() => {
    try {
      const saved = window.localStorage.getItem("oneai.voice.vad");
      if (saved === "false") return false;
    } catch {
      /* ignore */
    }
    return true;
  });
  const [vadStats, setVadStats] = useState<VadStats>(EMPTY_VAD_STATS);
  const [usage, setUsage] = useState<VoiceUsageStats>(EMPTY_USAGE);
  const [speaking, setSpeaking] = useState(false);
  const [acting, setActing] = useState(false);
  const [transcript, setTranscript] = useState<VoiceTranscriptItem[]>([]);
  const [metrics, setMetrics] = useState<VoiceMetrics>({
    lastToolMs: null,
    avgToolMs: null,
    lastTtfaMs: null,
    setupMs: null,
  });

  const wsRef = useRef<WebSocket | null>(null);
  const micRef = useRef<MicCapture | null>(null);
  const micMutedRef = useRef(false);
  const vadEnabledRef = useRef(vadEnabled);
  const committedUsageRef = useRef<VoiceUsageStats>(EMPTY_USAGE);
  const pendingTurnUsageRef = useRef<VoiceUsageStats | null>(null);
  const playerRef = useRef<AudioPlayer | null>(null);
  const resumptionHandleRef = useRef<string | null>(null);
  const pendingPromptRef = useRef<string | null>(null);
  const intentionalCloseRef = useRef(false);
  // Bumped by every connect and disconnect so an older, still pending connect gives up
  const connectAttemptRef = useRef(0);
  const setupCompletedRef = useRef(false);
  const reconnectAttemptsRef = useRef(0);
  const reconnectTimerRef = useRef<number | null>(null);
  const connectStartRef = useRef(0);
  const lastPromptAtRef = useRef<number | null>(null);
  const awaitingFirstAudioRef = useRef(false);
  const activeUserIdRef = useRef<string | null>(null);
  const activeAssistantIdRef = useRef<string | null>(null);
  const toolHistoryRef = useRef<number[]>([]);
  const transcriptRef = useRef<VoiceTranscriptItem[]>([]);
  const speakingRef = useRef(false);
  const actingRef = useRef(false);
  const gateOpenRef = useRef(false);
  const turnsSinceRecycleRef = useRef(0);
  const lastTurnEndAtRef = useRef(0);
  const lastUserActivityAtRef = useRef(0);
  const pendingReportsRef = useRef<Array<{ prompt: string; shortLabel: string }>>([]);
  const lastPromptTokensRef = useRef(0);
  const recyclingRef = useRef(false);
  const connectFnRef = useRef<(initialPrompt?: string, isAutoReconnect?: boolean) => Promise<void>>(
    async () => {},
  );
  const handleServerMessageRef = useRef<(raw: unknown) => Promise<void>>(async () => {});

  useEffect(() => {
    transcriptRef.current = transcript;
  }, [transcript]);
  useEffect(() => {
    speakingRef.current = speaking;
  }, [speaking]);
  useEffect(() => {
    actingRef.current = acting;
  }, [acting]);
  useEffect(() => {
    gateOpenRef.current = vadStats.gateOpen;
    if (vadStats.gateOpen) {
      lastUserActivityAtRef.current = Date.now();
    }
  }, [vadStats.gateOpen]);

  const onExecuteToolRef = useRef(onExecuteTool);
  const getWorkspaceSnapshotRef = useRef(getWorkspaceSnapshot);
  useEffect(() => {
    onExecuteToolRef.current = onExecuteTool;
    getWorkspaceSnapshotRef.current = getWorkspaceSnapshot;
  }, [onExecuteTool, getWorkspaceSnapshot]);

  const addEntry = useCallback((entry: Omit<VoiceTranscriptItem, "id" | "timestamp">) => {
    setTranscript((prev) => [
      ...prev.slice(-119),
      { ...entry, id: makeId(entry.role), timestamp: Date.now() },
    ]);
  }, []);

  const appendBubble = useCallback(
    (role: "user" | "assistant", chunk: string, bubbleRef: React.MutableRefObject<string | null>) => {
      if (!chunk) return;
      if (!bubbleRef.current) {
        const id = makeId(role);
        bubbleRef.current = id;
        setTranscript((prev) => [
          ...prev.slice(-119),
          { id, role, text: chunk, timestamp: Date.now(), streaming: true },
        ]);
      } else {
        const id = bubbleRef.current;
        setTranscript((prev) =>
          prev.map((item) => (item.id === id ? { ...item, text: joinStreamingChunk(item.text, chunk) } : item)),
        );
      }
    },
    [],
  );

  const finalizeBubble = useCallback((bubbleRef: React.MutableRefObject<string | null>) => {
    if (!bubbleRef.current) return;
    const id = bubbleRef.current;
    bubbleRef.current = null;
    setTranscript((prev) =>
      prev.map((item) => (item.id === id ? { ...item, streaming: false } : item)),
    );
  }, []);

  const sendJson = useCallback((payload: unknown): boolean => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return false;
    ws.send(JSON.stringify(payload));
    return true;
  }, []);

  const sendTextDirect = useCallback(
    (text: string, displayRole: "user" | "report" = "user", displayText?: string) => {
      const cleaned = text.trim();
      if (!cleaned) return false;
      finalizeBubble(activeUserIdRef);
      finalizeBubble(activeAssistantIdRef);
      addEntry({ role: displayRole, text: displayText || cleaned });
      lastPromptAtRef.current = performance.now();
      awaitingFirstAudioRef.current = true;
      return sendJson({ realtimeInput: { text: cleaned } });
    },
    [addEntry, finalizeBubble, sendJson],
  );

  const handleServerMessage = useCallback(
    async (raw: unknown) => {
      const txt = await decodeWsData(raw);
      let msg: Record<string, any>;
      try {
        msg = JSON.parse(txt);
      } catch {
        return;
      }

      if (msg.relayError) {
        setErrorMessage(String(msg.relayError));
        setStatus("error");
        micRef.current?.stop();
        micRef.current = null;
        addEntry({ role: "system", text: `Voice relay error: ${msg.relayError}` });
        return;
      }
      if (msg.relayMeta) return;

      if (msg.setupComplete) {
        setupCompletedRef.current = true;
        reconnectAttemptsRef.current = 0;
        const setupMs = Math.round(performance.now() - connectStartRef.current);
        setMetrics((prev) => ({ ...prev, setupMs }));
        setStatus("live");
        setErrorMessage(null);
        if (pendingPromptRef.current) {
          const queued = pendingPromptRef.current;
          pendingPromptRef.current = null;
          sendTextDirect(queued);
        }
        return;
      }

      if (msg.sessionResumptionUpdate?.newHandle) {
        resumptionHandleRef.current = msg.sessionResumptionUpdate.newHandle;
      }

      if (msg.usageMetadata && typeof msg.usageMetadata === "object") {
        const snap = parseUsageMetadata(msg.usageMetadata);
        if (snap.totalTokens > 0) {
          if (snap.lastPromptTokens > 0) {
            lastPromptTokensRef.current = snap.lastPromptTokens;
          }
          const prevPending = pendingTurnUsageRef.current;
          // If token count dropped vs previous snapshot, Gemini began a fresh turn — commit previous first.
          if (prevPending && snap.totalTokens < prevPending.totalTokens) {
            committedUsageRef.current = addUsage(committedUsageRef.current, prevPending);
          }
          pendingTurnUsageRef.current = snap;
          setUsage(addUsage(committedUsageRef.current, pendingTurnUsageRef.current));
        }
      }

      if (msg.toolCall?.functionCalls?.length) {
        if (pendingTurnUsageRef.current) {
          committedUsageRef.current = addUsage(committedUsageRef.current, pendingTurnUsageRef.current);
          pendingTurnUsageRef.current = null;
          setUsage(committedUsageRef.current);
        }
        const calls: VoiceToolInvocation[] = msg.toolCall.functionCalls.map((fc: any) => ({
          id: String(fc.id || makeId("call")),
          name: String(fc.name),
          args: (fc.args ?? {}) as Record<string, unknown>,
        }));

        setActing(true);
        const functionResponses: Array<Record<string, unknown>> = [];

        for (const call of calls) {
          const t0 = performance.now();
          let result: Record<string, unknown>;
          try {
            result = await onExecuteToolRef.current(call);
          } catch (err) {
            result = { ok: false, error: err instanceof Error ? err.message : String(err) };
          }
          const elapsed = Math.round((performance.now() - t0) * 10) / 10;
          toolHistoryRef.current = [...toolHistoryRef.current.slice(-19), elapsed];
          const avg =
            Math.round(
              (toolHistoryRef.current.reduce((s, v) => s + v, 0) / toolHistoryRef.current.length) * 10,
            ) / 10;
          setMetrics((prev) => ({ ...prev, lastToolMs: elapsed, avgToolMs: avg }));

          const argHint =
            call.args.title ||
            call.args.thread ||
            call.args.thread_id ||
            call.args.command ||
            call.args.action ||
            call.args.slug ||
            "";
          const displayLabel =
            typeof result._displayLabel === "string" && result._displayLabel.trim()
              ? result._displayLabel.trim()
              : `${call.name}${argHint ? ` · ${String(argHint).slice(0, 42)}` : ""}`;
          const displayDetail =
            typeof result._displayDetail === "string" && result._displayDetail.trim()
              ? result._displayDetail.trim()
              : undefined;
          // Strip internal UI display hints before returning clean JSON to Gemini Live
          const wireResult: Record<string, unknown> = { ...result };
          delete wireResult._displayLabel;
          delete wireResult._displayDetail;

          addEntry({
            role: "tool",
            latencyMs: elapsed,
            text: displayLabel,
            detail: displayDetail,
          });

          functionResponses.push({
            id: call.id,
            name: call.name,
            response: wireResult,
          });
        }

        window.setTimeout(() => setActing(false), 320);
        sendJson({ toolResponse: { functionResponses } });
      }

      const content = msg.serverContent;
      if (!content) return;

      if (content.interrupted) {
        playerRef.current?.interrupt();
        finalizeBubble(activeAssistantIdRef);
      }

      if (content.inputTranscription?.text) {
        finalizeBubble(activeAssistantIdRef);
        appendBubble("user", content.inputTranscription.text, activeUserIdRef);
        lastUserActivityAtRef.current = Date.now();
        lastPromptAtRef.current = performance.now();
        awaitingFirstAudioRef.current = true;
      }

      if (content.modelTurn?.parts) {
        for (const part of content.modelTurn.parts) {
          if (part.inlineData?.data && String(part.inlineData.mimeType || "").startsWith("audio/")) {
            if (awaitingFirstAudioRef.current && lastPromptAtRef.current !== null) {
              const ttfa = Math.round(performance.now() - lastPromptAtRef.current);
              awaitingFirstAudioRef.current = false;
              setMetrics((prev) => ({ ...prev, lastTtfaMs: ttfa }));
            }
            playerRef.current?.enqueuePcm24k(part.inlineData.data);
          }
          if (part.text && !content.outputTranscription) {
            finalizeBubble(activeUserIdRef);
            appendBubble("assistant", part.text, activeAssistantIdRef);
          }
        }
      }

      if (content.outputTranscription?.text) {
        finalizeBubble(activeUserIdRef);
        appendBubble("assistant", content.outputTranscription.text, activeAssistantIdRef);
      }

      if (content.turnComplete) {
        finalizeBubble(activeUserIdRef);
        finalizeBubble(activeAssistantIdRef);
        turnsSinceRecycleRef.current += 1;
        lastTurnEndAtRef.current = Date.now();
        if (pendingTurnUsageRef.current) {
          committedUsageRef.current = addUsage(committedUsageRef.current, pendingTurnUsageRef.current);
          pendingTurnUsageRef.current = null;
          setUsage(committedUsageRef.current);
        }
      }
    },
    [addEntry, appendBubble, finalizeBubble, sendJson, sendTextDirect],
  );

  useEffect(() => {
    handleServerMessageRef.current = handleServerMessage;
  }, [handleServerMessage]);

  const disconnect = useCallback(() => {
    connectAttemptRef.current += 1;
    intentionalCloseRef.current = true;
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    resumptionHandleRef.current = null;
    reconnectAttemptsRef.current = 0;
    pendingPromptRef.current = null;
    turnsSinceRecycleRef.current = 0;
    lastTurnEndAtRef.current = 0;
    lastUserActivityAtRef.current = 0;
    pendingReportsRef.current = [];
    lastPromptTokensRef.current = 0;
    recyclingRef.current = false;
    if (wsRef.current) {
      try {
        wsRef.current.close(1000);
      } catch {
        /* ignore */
      }
      wsRef.current = null;
    }
    micRef.current?.stop();
    micRef.current = null;
    playerRef.current?.interrupt();
    finalizeBubble(activeUserIdRef);
    finalizeBubble(activeAssistantIdRef);
    setActing(false);
    setSpeaking(false);
    setStatus("disconnected");
  }, [finalizeBubble]);

  const connect = useCallback(
    async (initialPrompt?: string, isAutoReconnect = false) => {
      if (!isAutoReconnect && (status === "connecting" || status === "live")) {
        if (initialPrompt) sendTextDirect(initialPrompt);
        return;
      }

      const attempt = ++connectAttemptRef.current;
      intentionalCloseRef.current = false;
      setupCompletedRef.current = false;
      if (reconnectTimerRef.current !== null) {
        window.clearTimeout(reconnectTimerRef.current);
        reconnectTimerRef.current = null;
      }
      if (initialPrompt) pendingPromptRef.current = initialPrompt;
      if (!isAutoReconnect) {
        committedUsageRef.current = EMPTY_USAGE;
        pendingTurnUsageRef.current = null;
        turnsSinceRecycleRef.current = 0;
        lastTurnEndAtRef.current = 0;
        lastPromptTokensRef.current = 0;
        recyclingRef.current = false;
        setUsage(EMPTY_USAGE);
        setVadStats({ ...EMPTY_VAD_STATS, engine: vadEnabledRef.current ? "silero-v6" : "off" });
      }
      setErrorMessage(null);
      setStatus("connecting");
      connectStartRef.current = performance.now();

      if (!playerRef.current) {
        playerRef.current = new AudioPlayer((isSpeaking) => setSpeaking(isSpeaking));
      }
      playerRef.current.unlock();

      let wsUrl: string;
      try {
        await ensureIpcToken();
        if (attempt !== connectAttemptRef.current) return;
        wsUrl = api.voiceWsUrl("cloud", config?.vertex_location || "us-central1");
      } catch (err) {
        if (attempt !== connectAttemptRef.current) return;
        const message = err instanceof Error ? err.message : String(err);
        setErrorMessage(message);
        setStatus("error");
        addEntry({ role: "system", text: message });
        return;
      }

      const ws = new WebSocket(wsUrl);
      wsRef.current = ws;

      const connectGuard = window.setTimeout(() => {
        if (wsRef.current === ws && !setupCompletedRef.current) {
          setErrorMessage("Timed out waiting for One AI Cloud Voice handshake (15s). Sign in to One AI Cloud and retry.");
          setStatus("error");
          try {
            ws.close(1000);
          } catch {
            /* ignore */
          }
        }
      }, 15000);

      ws.onopen = async () => {
        if (wsRef.current !== ws) return;
        const initFrame = buildHarnessVoiceClientInit({
          model,
          voice,
          personality,
          resumptionHandle: isAutoReconnect ? resumptionHandleRef.current : null,
          workspaceContextSummary: getWorkspaceSnapshotRef.current(),
        });
        ws.send(JSON.stringify(initFrame));

        // Registered before it starts so hang-up and mute reach a microphone that is still opening
        const mic = new MicCapture();
        micRef.current?.stop();
        micRef.current = mic;
        mic.setMuted(micMutedRef.current);
        try {
          await mic.start(
            deviceId || undefined,
            (base64Pcm16) => {
              const activeWs = wsRef.current;
              if (activeWs && activeWs.readyState === WebSocket.OPEN) {
                activeWs.send(
                  JSON.stringify({
                    realtimeInput: {
                      audio: { data: base64Pcm16, mimeType: "audio/pcm;rate=16000" },
                    },
                  }),
                );
              }
            },
            {
              vadEnabled: vadEnabledRef.current,
              onVadStats: (st) => setVadStats(st),
            },
          );
        } catch {
          mic.stop();
          if (micRef.current !== mic) return;
          micRef.current = null;
          addEntry({
            role: "system",
            text: "Microphone unavailable. Continuing in text + voice speaker mode.",
          });
        }
      };

      ws.onmessage = (ev) => {
        void handleServerMessage(ev.data);
      };

      ws.onerror = () => {
        setErrorMessage("Voice WebSocket connection error.");
      };

      ws.onclose = (ev) => {
        window.clearTimeout(connectGuard);
        if (wsRef.current === ws) {
          wsRef.current = null;
          micRef.current?.stop();
          micRef.current = null;
          setActing(false);
          setSpeaking(false);

          const transientCodes = new Set([1001, 1006, 1011, 1012, 1013]);
          if (
            !intentionalCloseRef.current &&
            transientCodes.has(ev.code) &&
            reconnectAttemptsRef.current < 3
          ) {
            if (!setupCompletedRef.current) resumptionHandleRef.current = null;
            reconnectAttemptsRef.current += 1;
            const attempt = reconnectAttemptsRef.current;
            setStatus("connecting");
            addEntry({
              role: "system",
              text: `Session closed (${ev.code}), auto-reconnecting (${attempt}/3)…`,
            });
            reconnectTimerRef.current = window.setTimeout(() => {
              void connectFnRef.current(undefined, true);
            }, 350 * attempt);
            return;
          }

          if (ev.code !== 1000) {
            const detail = ev.reason ? ` (${ev.reason})` : "";
            setErrorMessage(`Disconnected: ${ev.code}${detail}`);
            setStatus("error");
            addEntry({ role: "system", text: `Disconnected (${ev.code})${detail}` });
          } else {
            setStatus("disconnected");
          }
        }
      };
    },
    [
      addEntry,
      config,
      deviceId,
      handleServerMessage,
      model,
      sendTextDirect,
      status,
      voice,
    ],
  );

  useEffect(() => {
    connectFnRef.current = connect;
  }, [connect]);

  // Reconnects the voice session during idle pauses and carries over a text summary.
  useEffect(() => {
    if (status !== "live") return;
    const timer = window.setInterval(() => {
      if (
        recyclingRef.current ||
        speakingRef.current ||
        actingRef.current ||
        gateOpenRef.current ||
        !wsRef.current ||
        wsRef.current.readyState !== WebSocket.OPEN
      ) {
        return;
      }
      const turns = turnsSinceRecycleRef.current;
      const idleMs = lastTurnEndAtRef.current > 0 ? Date.now() - lastTurnEndAtRef.current : 0;
      const ctxTok = lastPromptTokensRef.current;
      const shouldRecycle =
        (turns >= 7 && idleMs >= 4500) ||
        (ctxTok >= 3800 && turns >= 2 && idleMs >= 4500) ||
        (turns >= 2 && idleMs >= 65000);
      if (!shouldRecycle) return;

      recyclingRef.current = true;
      void (async () => {
        try {
          await ensureIpcToken();
          const wsUrl = api.voiceWsUrl("cloud", config?.vertex_location || "us-central1");
          const nextWs = new WebSocket(wsUrl);
          const summary = buildCompactMemorySummary(transcriptRef.current);

          await new Promise<void>((resolve, reject) => {
            const guard = window.setTimeout(() => {
              try {
                nextWs.close(1000);
              } catch {
                /* ignore */
              }
              reject(new Error("recycle timeout"));
            }, 12000);

            nextWs.onopen = () => {
              nextWs.send(
                JSON.stringify(
                  buildHarnessVoiceClientInit({
                    model,
                    voice,
                    personality,
                    resumptionHandle: null,
                    workspaceContextSummary: getWorkspaceSnapshotRef.current(),
                    memorySummary: summary,
                  }),
                ),
              );
            };
            nextWs.onerror = () => {
              window.clearTimeout(guard);
              reject(new Error("recycle ws error"));
            };
            nextWs.onmessage = async (ev) => {
              const txt = await decodeWsData(ev.data);
              try {
                const parsed = JSON.parse(txt);
                if (parsed.relayError) {
                  window.clearTimeout(guard);
                  reject(new Error(String(parsed.relayError)));
                  return;
                }
                if (parsed.setupComplete) {
                  window.clearTimeout(guard);
                  resolve();
                }
              } catch {
                /* ignore */
              }
            };
          });

          // Abort swap if user ended the call or started speaking mid-handshake
          if (intentionalCloseRef.current || !wsRef.current || speakingRef.current || gateOpenRef.current) {
            try {
              nextWs.close(1000);
            } catch {
              /* ignore */
            }
            return;
          }

          const oldWs = wsRef.current;
          nextWs.onmessage = (ev) => {
            void handleServerMessageRef.current(ev.data);
          };
          nextWs.onerror = () => {
            setErrorMessage("Voice WebSocket connection error.");
          };
          nextWs.onclose = (ev) => {
            if (wsRef.current === nextWs) {
              wsRef.current = null;
              micRef.current?.stop();
              micRef.current = null;
              setActing(false);
              setSpeaking(false);
              const transientCodes = new Set([1001, 1006, 1011, 1012, 1013]);
              if (!intentionalCloseRef.current && transientCodes.has(ev.code) && reconnectAttemptsRef.current < 3) {
                reconnectAttemptsRef.current += 1;
                const attempt = reconnectAttemptsRef.current;
                setStatus("connecting");
                addEntry({ role: "system", text: `Session closed (${ev.code}), auto-reconnecting (${attempt}/3)…` });
                reconnectTimerRef.current = window.setTimeout(() => {
                  void connectFnRef.current(undefined, true);
                }, 350 * attempt);
                return;
              }
              if (ev.code !== 1000) {
                const detail = ev.reason ? ` (${ev.reason})` : "";
                setErrorMessage(`Disconnected: ${ev.code}${detail}`);
                setStatus("error");
                addEntry({ role: "system", text: `Disconnected (${ev.code})${detail}` });
              } else {
                setStatus("disconnected");
              }
            }
          };
          wsRef.current = nextWs;
          resumptionHandleRef.current = null;
          turnsSinceRecycleRef.current = 0;
          lastPromptTokensRef.current = 0;
          committedUsageRef.current = {
            ...committedUsageRef.current,
            recyclesCount: committedUsageRef.current.recyclesCount + 1,
          };
          setUsage(addUsage(committedUsageRef.current, pendingTurnUsageRef.current));
          try {
            oldWs.onclose = null;
            oldWs.onmessage = null;
            oldWs.close(1000);
          } catch {
            /* ignore */
          }
          addEntry({ role: "system", text: "Refreshed voice session" });
        } catch {
          // Non-fatal: keep existing live socket running seamlessly
        } finally {
          recyclingRef.current = false;
        }
      })();
    }, 5000);
    return () => window.clearInterval(timer);
  }, [addEntry, config?.vertex_location, model, status, voice]);

  const sendText = useCallback(
    (text: string) => {
      if (!text.trim()) return;
      lastUserActivityAtRef.current = Date.now();
      if (status === "live") {
        sendTextDirect(text);
      } else {
        void connect(text);
      }
    },
    [connect, sendTextDirect, status],
  );

  // Never interrupt the user mid-sentence with proactive [AGENT REPORT]s.
  // If user/AI is active or user spoke within 3.5s, show the badge immediately and defer spoken delivery until quiet.
  const announceAgentReport = useCallback(
    (reportPrompt: string, shortLabel: string): boolean => {
      if (wsRef.current?.readyState !== WebSocket.OPEN) return false;
      const sinceUserMs = lastUserActivityAtRef.current > 0 ? Date.now() - lastUserActivityAtRef.current : 999999;
      const isQuiet =
        !speakingRef.current &&
        !actingRef.current &&
        !gateOpenRef.current &&
        !recyclingRef.current &&
        !activeUserIdRef.current &&
        sinceUserMs > 3500;
      if (isQuiet) {
        return sendTextDirect(reportPrompt, "report", shortLabel);
      }
      addEntry({ role: "report", text: `${shortLabel} (queued until quiet)` });
      pendingReportsRef.current = [...pendingReportsRef.current.slice(-4), { prompt: reportPrompt, shortLabel }];
      return true;
    },
    [addEntry, sendTextDirect],
  );

  // Flush queued agent reports once both user speech and AI playback are quiet for >= 3.5s.
  useEffect(() => {
    if (status !== "live") return;
    const flusher = window.setInterval(() => {
      if (pendingReportsRef.current.length === 0) return;
      const ws = wsRef.current;
      if (!ws || ws.readyState !== WebSocket.OPEN) return;
      const sinceUserMs = lastUserActivityAtRef.current > 0 ? Date.now() - lastUserActivityAtRef.current : 999999;
      const sinceTurnMs = lastTurnEndAtRef.current > 0 ? Date.now() - lastTurnEndAtRef.current : 999999;
      if (
        speakingRef.current ||
        actingRef.current ||
        gateOpenRef.current ||
        recyclingRef.current ||
        activeUserIdRef.current ||
        sinceUserMs < 3500 ||
        sinceTurnMs < 2000
      ) {
        return;
      }
      const queued = pendingReportsRef.current;
      pendingReportsRef.current = [];
      const combined = queued.map((q) => q.prompt).join("\n\n---\n\n");
      finalizeBubble(activeUserIdRef);
      finalizeBubble(activeAssistantIdRef);
      lastPromptAtRef.current = performance.now();
      awaitingFirstAudioRef.current = true;
      sendJson({ realtimeInput: { text: combined } });
    }, 1500);
    return () => window.clearInterval(flusher);
  }, [finalizeBubble, sendJson, status]);

  const toggleMute = useCallback(() => {
    setMicMuted((prev) => {
      const next = !prev;
      micMutedRef.current = next;
      // Strictly local microphone mute: silences the local audio track and drops
      // outgoing mic PCM frames without ending/interrupting the live Gemini session.
      micRef.current?.setMuted(next);
      return next;
    });
  }, []);

  const toggleVad = useCallback(() => {
    setVadEnabled((prev) => {
      const next = !prev;
      vadEnabledRef.current = next;
      try {
        window.localStorage.setItem("oneai.voice.vad", String(next));
      } catch {
        /* ignore */
      }
      micRef.current?.setVadEnabled(next);
      setVadStats((cur) => ({
        ...cur,
        engine: next ? (cur.engine === "energy-fallback" ? "energy-fallback" : "silero-v6") : "off",
        gateOpen: next ? false : !micMutedRef.current,
      }));
      return next;
    });
  }, []);

  const clearTranscript = useCallback(() => {
    setTranscript([]);
  }, []);

  const getAudioLevel = useCallback(() => {
    if (playerRef.current?.isSpeaking()) return playerRef.current.getLevel();
    return micRef.current?.getLevel() ?? { rms: 0, low: 0, mid: 0, high: 0 };
  }, []);

  useEffect(() => {
    return () => {
      disconnect();
      playerRef.current?.dispose();
    };
  }, [disconnect]);

  return {
    status,
    errorMessage,
    micMuted,
    vadEnabled,
    vadStats,
    usage,
    speaking,
    acting,
    transcript,
    metrics,
    connect,
    disconnect,
    sendText,
    announceAgentReport,
    toggleMute,
    toggleVad,
    clearTranscript,
    getAudioLevel,
  };
}
