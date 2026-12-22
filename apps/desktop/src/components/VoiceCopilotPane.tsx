import { useEffect, useRef, useState } from "react";
import {
  Bell,
  BellOff,
  ChevronDown,
  Mic,
  MicOff,
  PhoneOff,
  Send,
  X,
  Zap,
} from "lucide-react";
import type { Thread } from "../lib/types";
import type { AudioLevel, VadStats } from "../lib/voiceAudio";
import type {
  VoiceConfig,
  VoiceConnectionStatus,
  VoiceMetrics,
  VoiceTranscriptItem,
  VoiceUsageStats,
} from "../hooks/useVoiceCopilot";
import { VoiceOrb, type VoiceOrbState } from "./VoiceOrb";

interface VoiceCopilotPaneProps {
  config: VoiceConfig | null;
  status: VoiceConnectionStatus;
  errorMessage: string | null;
  micMuted: boolean;
  vadEnabled: boolean;
  vadStats: VadStats;
  usage: VoiceUsageStats;
  speaking: boolean;
  acting: boolean;
  autoReport: boolean;
  onToggleAutoReport: () => void;
  onToggleVad: () => void;
  model: string;
  onModelChange: (m: string) => void;
  voice: string;
  onVoiceChange: (v: string) => void;
  personality?: "default" | "gloves_off";
  onPersonalityChange?: (p: "default" | "gloves_off") => void;
  deviceId: string;
  onDeviceIdChange: (id: string) => void;
  devices: MediaDeviceInfo[];
  transcript: VoiceTranscriptItem[];
  metrics: VoiceMetrics;
  runningThreads: Thread[];
  onSelectThread: (threadId: string) => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onToggleMute: () => void;
  onSendText: (text: string) => void;
  onClearTranscript: () => void;
  getAudioLevel: () => AudioLevel;
  onClose: () => void;
}

const VOICE_HINTS = [
  "What agents are running right now?",
  "Check the active thread status",
  "Run the test suite in terminal",
  "Commit these changes and open a draft PR",
];

export function VoiceCopilotPane({
  config,
  status,
  errorMessage,
  micMuted,
  vadEnabled,
  vadStats,
  usage,
  speaking,
  acting,
  autoReport,
  onToggleAutoReport,
  onToggleVad,
  model,
  onModelChange,
  voice,
  onVoiceChange,
  personality = "default",
  onPersonalityChange,
  deviceId,
  onDeviceIdChange,
  devices,
  transcript,
  metrics,
  runningThreads,
  onSelectThread,
  onConnect,
  onDisconnect,
  onToggleMute,
  onSendText,
  onClearTranscript,
  getAudioLevel,
  onClose,
}: VoiceCopilotPaneProps) {
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [easterUnlocked, setEasterUnlocked] = useState<boolean>(() => {
    try {
      return localStorage.getItem("ofch_voice_easter_unlocked") === "1" || personality === "gloves_off";
    } catch {
      return personality === "gloves_off";
    }
  });
  const titleTapRef = useRef<{ count: number; lastAt: number }>({ count: 0, lastAt: 0 });
  const handleTitleTap = () => {
    const now = Date.now();
    if (now - titleTapRef.current.lastAt > 2500) {
      titleTapRef.current = { count: 1, lastAt: now };
    } else {
      titleTapRef.current = { count: titleTapRef.current.count + 1, lastAt: now };
    }
    if (titleTapRef.current.count >= 5) {
      titleTapRef.current = { count: 0, lastAt: 0 };
      setEasterUnlocked(true);
      try {
        localStorage.setItem("ofch_voice_easter_unlocked", "1");
      } catch {
        /* ignore */
      }
      onPersonalityChange?.(personality === "gloves_off" ? "default" : "gloves_off");
    }
  };
  const [draft, setDraft] = useState("");
  const endRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [transcript]);

  useEffect(() => {
    if (status !== "live") return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "m") {
        e.preventDefault();
        onToggleMute();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [status, onToggleMute]);

  const orbState: VoiceOrbState = acting
    ? "acting"
    : speaking
      ? "speaking"
      : status === "live"
        ? "listening"
        : "idle";

  const orbLabel =
    orbState === "acting"
      ? "Controlling Harness…"
      : orbState === "speaking"
        ? "Speaking"
        : orbState === "listening"
          ? micMuted
            ? "Muted locally · Live"
            : "Listening hands-free"
          : status === "connecting"
            ? "Connecting…"
            : "Tap orb to talk";

  const isConnectedOrBusy = status === "live" || status === "connecting";
  const modelOptions = config?.models.cloud ?? [
    { id: "gemini-live-2.5-flash-native-audio", label: "Gemini 2.5 Flash Native Audio" },
  ];
  const voices = config?.voices ?? ["Aoede", "Puck", "Charon", "Kore", "Fenrir"];

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = draft.trim();
    if (!cleaned) return;
    setDraft("");
    onSendText(cleaned);
  };

  return (
    <aside className="voice-pane" aria-label="Voice Director">
      {/* Header */}
      <div className="voice-pane-head">
        <div
          className="voice-pane-title"
          onClick={handleTitleTap}
          style={{ cursor: "pointer", userSelect: "none" }}
          title="Voice Director"
        >
          <span className={`voice-status-dot is-${status}`} />
          <strong>Voice Director</strong>
          {personality === "gloves_off" ? (
            <span className="voice-chip" style={{ background: "var(--accent-error-soft)", color: "var(--accent-error)", fontWeight: 600 }}>
              Gloves Off
            </span>
          ) : (
            <span className="voice-chip">Cloud</span>
          )}
        </div>
        <div className="voice-head-actions">
          <button
            type="button"
            className="voice-pill-btn"
            onClick={() => setSettingsOpen((v) => !v)}
            title="Voice model, auth & speaker settings"
          >
            <span>{status === "live" ? `Live · ${voice}` : voice}</span>
            <ChevronDown size={12} />
          </button>
          <button type="button" className="voice-icon-btn" onClick={onClose} title="Hide Voice Director (⌘⇧V)">
            <X size={15} />
          </button>
        </div>
      </div>

      {/* Collapsible Voice Settings */}
      {settingsOpen && (
        <div className="voice-settings-box">
          {isConnectedOrBusy && (
            <div className="voice-settings-note">Disconnect to change model or voice.</div>
          )}

          <div className="voice-field">
            <label>Live Model</label>
            <select
              disabled={isConnectedOrBusy}
              value={model}
              onChange={(e) => onModelChange(e.target.value)}
              className="voice-select"
            >
              {modelOptions.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>

          <div className="voice-field">
            <label>Voice</label>
            <select
              disabled={isConnectedOrBusy}
              value={voice}
              onChange={(e) => onVoiceChange(e.target.value)}
              className="voice-select"
            >
              {voices.map((v) => (
                <option key={v} value={v}>
                  {v}
                </option>
              ))}
            </select>
          </div>

          {easterUnlocked && onPersonalityChange && (
            <div className="voice-field">
              <label>Personality (Easter Egg)</label>
              <div className="voice-seg">
                <button
                  type="button"
                  disabled={isConnectedOrBusy}
                  className={personality === "default" ? "is-active" : ""}
                  onClick={() => onPersonalityChange("default")}
                >
                  Executive
                </button>
                <button
                  type="button"
                  disabled={isConnectedOrBusy}
                  className={personality === "gloves_off" ? "is-active" : ""}
                  onClick={() => onPersonalityChange("gloves_off")}
                >
                  Gloves Off (R-Rated)
                </button>
              </div>
            </div>
          )}

          <div className="voice-field">
            <label>Local Silence Gate (Silero VAD v6)</label>
            <div className="voice-seg">
              <button
                type="button"
                className={vadEnabled ? "is-active" : ""}
                onClick={() => !vadEnabled && onToggleVad()}
              >
                Silero VAD On ($0 idle)
              </button>
              <button
                type="button"
                className={!vadEnabled ? "is-active" : ""}
                onClick={() => vadEnabled && onToggleVad()}
              >
                Continuous Mic
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Telemetry Strip */}
      <div className="voice-meter-bar">
        <span className="voice-meter-item">
          <Zap size={12} />
          Tool:{" "}
          <strong>{metrics.lastToolMs !== null ? `${metrics.lastToolMs.toFixed(1)}ms` : "-"}</strong>
        </span>
        <span className="voice-meter-item">
          TTFA: <strong>{metrics.lastTtfaMs !== null ? `${metrics.lastTtfaMs}ms` : "-"}</strong>
        </span>
        <button
          type="button"
          className={`voice-autoreport-btn ${autoReport ? "is-on" : ""}`}
          onClick={onToggleAutoReport}
          title="Proactively speak & summarize when any agent finishes or errors"
        >
          {autoReport ? <Bell size={11} /> : <BellOff size={11} />}
          <span>{autoReport ? "Auto-report On" : "Auto-report Off"}</span>
        </button>
      </div>

      {/* Live Cost (usageMetadata) + Silero VAD Gate Strip */}
      {(() => {
        const probPct = Math.round((vadStats.speechProb || 0) * 100);
        const gatedSecs = Math.floor((vadStats.gatedMs || 0) / 1000);
        const savedUsd = (vadStats.savedAudioTokens * 3.0) / 1_000_000;
        const costFmt = usage.costUsd < 0.1 ? `$${usage.costUsd.toFixed(4)}` : `$${usage.costUsd.toFixed(3)}`;
        const tokFmt =
          usage.totalTokens >= 1000
            ? `${(usage.totalTokens / 1000).toFixed(1)}k tok`
            : `${usage.totalTokens} tok`;
        const savedFmt =
          vadStats.savedAudioTokens >= 1000
            ? `${(vadStats.savedAudioTokens / 1000).toFixed(1)}k`
            : `${vadStats.savedAudioTokens}`;
        const costTooltip = [
          `Session usageMetadata (${usage.turnsReported} ${usage.turnsReported === 1 ? "turn" : "turns"}):`,
          `• Current ctx window: ${usage.lastPromptTokens.toLocaleString()} tok`,
          `• Audio in: ${usage.audioInputTokens.toLocaleString()} tok ($3.00/1M)`,
          `• Text in: ${usage.textInputTokens.toLocaleString()} tok ($0.75/1M)`,
          `• Audio out: ${usage.audioOutputTokens.toLocaleString()} tok ($12.00/1M)`,
          `• Text/thinking out: ${(usage.textOutputTokens + usage.thoughtsTokens).toLocaleString()} tok ($4.50/1M)`,
          `• Silero VAD gated: ${gatedSecs}s idle (~${vadStats.savedAudioTokens.toLocaleString()} audio tok / $${savedUsd.toFixed(4)} saved)`,
        ].join("\n");

        const vadTone =
          status !== "live"
            ? "is-idle"
            : micMuted
              ? "is-muted"
              : !vadEnabled
                ? "is-warn"
                : vadStats.gateOpen
                  ? "is-speech"
                  : "is-gated";

        const vadLabel =
          status !== "live"
            ? vadEnabled
              ? "Silero VAD ready"
              : "VAD off"
            : micMuted
              ? "Muted · 0 B/s"
              : !vadEnabled
                ? "Continuous mic"
                : vadStats.gateOpen
                  ? `Speech · ${probPct}%`
                  : `Gated · ${probPct}%`;

        return (
          <div className="voice-cost-bar" title={costTooltip}>
            <button
              type="button"
              className={`voice-vad-pill ${vadTone}`}
              onClick={onToggleVad}
              title={
                vadEnabled
                  ? `Silero VAD (${vadStats.engine}) blocking silence & keyboard noise: click to switch to Continuous Mic`
                  : "Streaming continuous mic audio: click to enable Silero VAD silence gate ($0/hr idle)"
              }
            >
              <span className="voice-vad-dot" />
              <span>{vadLabel}</span>
            </button>

            <div className="voice-cost-meta">
              <strong className="voice-cost-usd">{costFmt}</strong>
              <span className="voice-cost-tok">{tokFmt}</span>
              {vadEnabled && vadStats.savedAudioTokens > 0 && (
                <span className="voice-cost-saved">· −{savedFmt}</span>
              )}
            </div>
          </div>
        );
      })()}

      {/* Orb & Primary Controls */}
      <div className="voice-orb-stage">
        <VoiceOrb
          state={orbState}
          getAudioLevel={getAudioLevel}
          onClick={() => {
            if (status === "live") onToggleMute();
            else if (status === "connecting") onDisconnect();
            else onConnect();
          }}
          size={140}
        />
        <div className={`voice-orb-label is-${orbState}`}>{orbLabel}</div>
        <div className="voice-controls-row">
          {status === "live" ? (
            <>
              <button
                type="button"
                className={`voice-ctrl-btn ${micMuted ? "is-danger" : ""}`}
                onClick={onToggleMute}
                title={
                  micMuted
                    ? "Unmute microphone locally (⌘⇧M)"
                    : "Mute microphone locally: keeps session live (⌘⇧M)"
                }
              >
                {micMuted ? <MicOff size={13} /> : <Mic size={13} />}
                <span>{micMuted ? "Unmute" : "Mute"}</span>
              </button>
              <button type="button" className="voice-ctrl-btn is-danger" onClick={onDisconnect}>
                <PhoneOff size={13} />
                <span>End</span>
              </button>
            </>
          ) : (
            <button
              type="button"
              className="voice-start-btn"
              disabled={status === "connecting"}
              onClick={onConnect}
            >
              <Mic size={14} />
              <span>{status === "connecting" ? "Connecting…" : "Start Hands-Free Voice"}</span>
            </button>
          )}
        </div>
        {errorMessage && <div className="voice-error-banner">{errorMessage}</div>}
      </div>

      {/* Live Running Agents Strip */}
      {runningThreads.length > 0 && (
        <div className="voice-running-strip">
          <div className="voice-strip-label">
            <span className="meter-dot is-pulse" />
            <span>
              {runningThreads.length} active {runningThreads.length === 1 ? "agent" : "agents"}: will
              report when done
            </span>
          </div>
          <div className="voice-running-list">
            {runningThreads.map((t) => (
              <button
                key={t.id}
                type="button"
                className="voice-running-chip"
                onClick={() => onSelectThread(t.id)}
              >
                <span className="voice-running-proj">{t.project_name}</span>
                <span className="voice-running-title">{t.title}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Streaming Transcript */}
      <div className="voice-transcript-head">
        <span>CONVERSATION & REPORTS</span>
        {transcript.length > 0 && (
          <button type="button" onClick={onClearTranscript}>
            Clear
          </button>
        )}
      </div>

      <div className="voice-transcript-scroll">
        {transcript.length === 0 && (
          <div className="voice-empty-hint">
            <p>
              Talk to spin up worktree threads, steer running agents, check browser previews, run tests, or open PRs , 
              completely hands-free.
            </p>
            <div className="voice-hints-list">
              {VOICE_HINTS.map((hint) => (
                <button key={hint} type="button" className="voice-hint-chip" onClick={() => onSendText(hint)}>
                  “{hint}”
                </button>
              ))}
            </div>
          </div>
        )}

        {transcript.map((item) => {
          if (item.role === "tool") {
            return (
              <div key={item.id} className="voice-log-tool" style={{ flexDirection: "column", alignItems: "stretch", gap: 3 }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>⚡ {item.text}</span>
                  {item.latencyMs !== undefined && <strong style={{ flexShrink: 0 }}>{item.latencyMs.toFixed(0)}ms</strong>}
                </div>
                {item.detail && (
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--ink-secondary)",
                      lineHeight: 1.35,
                      paddingLeft: 14,
                      overflow: "hidden",
                      display: "-webkit-box",
                      WebkitLineClamp: 2,
                      WebkitBoxOrient: "vertical",
                    }}
                  >
                    {item.detail}
                  </div>
                )}
              </div>
            );
          }
          if (item.role === "report") {
            return (
              <div key={item.id} className="voice-log-report">
                <Bell size={12} />
                <span>{item.text}</span>
              </div>
            );
          }
          if (item.role === "system") {
            return (
              <div key={item.id} className="voice-log-sys">
                {item.text}
              </div>
            );
          }
          return (
            <div key={item.id} className={`voice-bubble is-${item.role}`}>
              <span className="voice-bubble-role">{item.role === "user" ? "YOU" : "DIRECTOR"}</span>
              <div className="voice-bubble-text">
                {item.text}
                {item.streaming && <span className="voice-caret" />}
              </div>
            </div>
          );
        })}
        <div ref={endRef} />
      </div>

      {/* Text Fallback & Mic Picker */}
      <div className="voice-foot">
        <form onSubmit={handleSubmit} className="voice-form">
          <input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            placeholder="Speak or type to Director…"
            className="voice-chat-input"
          />
          <button type="submit" disabled={!draft.trim()} className="voice-send-btn" title="Send">
            <Send size={14} />
          </button>
        </form>
        <div className="voice-mic-row">
          <Mic size={11} />
          <select
            value={deviceId}
            onChange={(e) => onDeviceIdChange(e.target.value)}
            className="voice-mic-select"
            aria-label="Microphone device"
          >
            <option value="">Default Microphone</option>
            {devices.map((d, i) => (
              <option key={d.deviceId || i} value={d.deviceId}>
                {d.label || `Microphone ${i + 1}`}
              </option>
            ))}
          </select>
        </div>
      </div>
    </aside>
  );
}
