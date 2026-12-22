import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  ExternalLink,
  Globe,
  LogIn,
  Monitor,
  Power,
  RotateCw,
  TerminalSquare,
} from "lucide-react";
import { api } from "../lib/api";
import type { BrowserConsoleEntry, BrowserNetworkError, BrowserStatusPayload } from "../lib/types";

interface BrowserPaneProps {
  threadId: string;
  onAttachErrors: (note: string) => void;
  onNotify: (msg: string) => void;
  onStatusChange?: (running: boolean, errorCount: number) => void;
}

const QUICK_URLS = [
  { label: "localhost:3000", url: "http://localhost:3000" },
  { label: "localhost:5173", url: "http://localhost:5173" },
  { label: "oneai.company", url: "https://oneai.company" },
];

function isAuthBlockedHost(url: string): boolean {
  const u = (url || "").toLowerCase();
  if (!u || u === "about:blank") return false;
  return [
    "accounts.google.com",
    "/v3/signin/rejected",
    "login.microsoftonline.com",
    "login.live.com",
    "appleid.apple.com",
    "idmsa.apple.com",
    ".okta.com",
    ".auth0.com",
  ].some((h) => u.includes(h));
}

export function BrowserPane({ threadId, onAttachErrors, onNotify, onStatusChange }: BrowserPaneProps) {
  const [status, setStatus] = useState<BrowserStatusPayload>({
    running: false,
    headed: false,
    url: "",
    title: "",
    viewport: { width: 1280, height: 840 },
    frame: "",
    console: [],
    network_errors: [],
    error_count: 0,
  });
  const [urlInput, setUrlInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [consoleOpen, setConsoleOpen] = useState(false);
  const [canvasFocused, setCanvasFocused] = useState(false);

  const wsRef = useRef<WebSocket | null>(null);
  const imgRef = useRef<HTMLImageElement>(null);

  useEffect(() => {
    onStatusChange?.(status.running, status.error_count);
  }, [status.running, status.error_count, onStatusChange]);

  useEffect(() => {
    let closed = false;
    let reconnectTimer: number | null = null;

    // Initial HTTP status snapshot
    api
      .browserStatus(threadId)
      .then((s) => {
        if (!closed) {
          setStatus(s);
          if (s.url && s.url !== "about:blank") setUrlInput(s.url);
        }
      })
      .catch(() => {});

    const connect = () => {
      if (closed) return;
      const ws = new WebSocket(api.browserWsUrl(threadId));
      wsRef.current = ws;

      ws.onmessage = (ev) => {
        try {
          const msg = JSON.parse(ev.data);
          if (msg.type === "status") {
            setStatus(msg as BrowserStatusPayload);
            if (msg.url && msg.url !== "about:blank") setUrlInput(msg.url);
          } else if (msg.type === "frame") {
            setStatus((prev) => ({
              ...prev,
              running: true,
              frame: msg.data || prev.frame,
              url: msg.url || prev.url,
              title: msg.title ?? prev.title,
            }));
          } else if (msg.type === "meta") {
            setStatus((prev) => ({
              ...prev,
              url: msg.url || prev.url,
              title: msg.title ?? prev.title,
            }));
            if (msg.url && msg.url !== "about:blank") setUrlInput(msg.url);
          } else if (msg.type === "console" && msg.entry) {
            const entry = msg.entry as BrowserConsoleEntry;
            setStatus((prev) => {
              const nextConsole = [...prev.console.slice(-39), entry];
              const isErr = entry.level === "error" || entry.level === "assert";
              return {
                ...prev,
                console: nextConsole,
                error_count: prev.error_count + (isErr ? 1 : 0),
              };
            });
          } else if (msg.type === "network_error" && msg.entry) {
            const entry = msg.entry as BrowserNetworkError;
            setStatus((prev) => ({
              ...prev,
              network_errors: [...prev.network_errors.slice(-29), entry],
              error_count: prev.error_count + 1,
            }));
          } else if (msg.type === "ack" && !msg.ok && msg.error) {
            onNotify(String(msg.error));
          }
        } catch {
          /* ignore */
        }
      };

      ws.onclose = () => {
        if (!closed) {
          reconnectTimer = window.setTimeout(connect, 2000);
        }
      };
    };

    connect();
    return () => {
      closed = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      try {
        wsRef.current?.close();
      } catch {
        /* ignore */
      }
      wsRef.current = null;
    };
  }, [threadId, onNotify]);

  const sendAction = useCallback(
    async (action: string, params: Record<string, unknown> = {}, useHttp = false) => {
      const ws = wsRef.current;
      if (!useHttp && ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ action, params }));
        return;
      }
      setBusy(true);
      try {
        await api.browserAction(threadId, action, params);
        const s = await api.browserStatus(threadId);
        setStatus(s);
        if (s.url && s.url !== "about:blank") setUrlInput(s.url);
      } catch (err) {
        onNotify(err instanceof Error ? err.message : "Browser action failed");
      } finally {
        setBusy(false);
      }
    },
    [threadId, onNotify]
  );

  const navigate = async (rawUrl: string) => {
    const target = rawUrl.trim();
    if (!target) return;
    setBusy(true);
    try {
      await api.browserAction(threadId, "open", { url: target });
      const s = await api.browserStatus(threadId);
      setStatus(s);
      if (s.url && s.url !== "about:blank") setUrlInput(s.url);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to open URL");
    } finally {
      setBusy(false);
    }
  };

  const toViewportCoords = (clientX: number, clientY: number) => {
    const el = imgRef.current;
    if (!el) return null;
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return null;
    const x = ((clientX - r.left) / r.width) * (status.viewport?.width || 1280);
    const y = ((clientY - r.top) / r.height) * (status.viewport?.height || 840);
    return {
      x: Math.max(0, Math.min(status.viewport?.width || 1280, Math.round(x))),
      y: Math.max(0, Math.min(status.viewport?.height || 840, Math.round(y))),
    };
  };

  const handleAttachErrors = () => {
    const errs = status.console
      .filter((c) => c.level === "error" || c.level === "assert" || c.level === "warning")
      .slice(-8)
      .map((c) => `[console.${c.level}] ${c.text}`);
    const nets = status.network_errors
      .slice(-6)
      .map((n) => (n.status ? `[HTTP ${n.status}] ${n.url}` : `[net] ${n.error}`));
    const lines = [...errs, ...nets];
    if (lines.length === 0) {
      onNotify("No browser errors captured");
      return;
    }
    onAttachErrors(`Browser errors on ${status.url || "page"}:\n${lines.join("\n")}`);
  };

  return (
    <div className="browser-pane">
      {/* Compact flat address & navigation bar */}
      <div className="browser-bar">
        <div className="browser-nav-btns">
          <button
            type="button"
            className="art-icon-btn"
            disabled={!status.running}
            onClick={() => sendAction("back")}
            title="Back"
          >
            <ArrowLeft size={14} />
          </button>
          <button
            type="button"
            className="art-icon-btn"
            disabled={!status.running}
            onClick={() => sendAction("forward")}
            title="Forward"
          >
            <ArrowRight size={14} />
          </button>
          <button
            type="button"
            className="art-icon-btn"
            disabled={!status.running || busy}
            onClick={() => sendAction("reload")}
            title="Reload"
          >
            <RotateCw size={13} className={busy ? "is-spin" : ""} />
          </button>
        </div>

        <form
          className="browser-url-form"
          onSubmit={(e) => {
            e.preventDefault();
            navigate(urlInput);
          }}
        >
          <input
            className="browser-url-input"
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="Enter URL (e.g. localhost:3000 or oneai.company)…"
          />
        </form>

        <div className="browser-nav-btns">
          <button
            type="button"
            className={`art-icon-btn ${status.manual_auth ? "is-active" : ""}`}
            disabled={busy}
            title="Sign in with Real Chrome (passes Google / 2FA / Passkey checks; session carries back to Harness)"
            onClick={() =>
              sendAction(
                status.manual_auth ? "resume_auth" : "manual_auth",
                urlInput.trim() ? { url: urlInput.trim() } : {},
                true,
              )
            }
          >
            <LogIn size={14} />
          </button>
          <button
            type="button"
            className={`art-icon-btn ${status.headed ? "is-active" : ""}`}
            title={status.headed ? "Switch back to embedded headless mode" : "Pop out visible Chrome window (for DevTools)"}
            onClick={() => sendAction("set_mode", { headed: !status.headed }, true)}
          >
            {status.headed ? <Monitor size={14} /> : <ExternalLink size={14} />}
          </button>
          {status.running && (
            <button
              type="button"
              className="art-icon-btn"
              title="Stop Chrome instance"
              onClick={() => sendAction("close", {}, true)}
            >
              <Power size={13} />
            </button>
          )}
        </div>
      </div>

      {/* Automatic Google / SSO Sign-In Handoff Banner */}
      {!status.manual_auth && status.running && isAuthBlockedHost(status.url) && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            padding: "9px 14px",
            borderBottom: "1px solid var(--border-secondary)",
            background: "var(--accent-pine-soft)",
            fontSize: 12.5,
          }}
        >
          <span style={{ color: "var(--ink-primary)", lineHeight: 1.4 }}>
            <strong>Google / SSO blocks automated browsers.</strong> Sign in once in real Chrome: cookies carry straight back.
          </span>
          <button
            type="button"
            className="send-btn"
            style={{ height: 30, padding: "0 12px", fontSize: 12, flexShrink: 0 }}
            disabled={busy}
            onClick={() => sendAction("manual_auth", {}, true)}
          >
            Sign in with Real Chrome ↗
          </button>
        </div>
      )}

      {/* Live interactive CDP canvas */}
      <div className="browser-stage">
        {status.manual_auth ? (
          <div className="browser-empty">
            <LogIn size={22} style={{ color: "var(--accent-pine)", opacity: 0.9 }} />
            <div className="browser-empty-title">Finish signing in via Real Chrome</div>
            <p className="browser-empty-copy">
              Opened stock Google Chrome (zero automation flags) on your isolated One AI workspace profile so Google,
              Passkeys, 2FA, and corporate SSO work natively. When signed in, click Resume to carry the session back here.
            </p>
            <div className="browser-quick-links" style={{ gap: 10 }}>
              <button
                type="button"
                className="send-btn"
                disabled={busy}
                onClick={() => sendAction("resume_auth", {}, true)}
              >
                {busy ? "Resuming…" : "Resume in Harness →"}
              </button>
              <button
                type="button"
                className="ghost-btn"
                disabled={busy}
                onClick={() => sendAction("manual_auth", {}, true)}
              >
                Re-open Chrome
              </button>
            </div>
          </div>
        ) : !status.running || !status.frame ? (
          <div className="browser-empty">
            <Globe size={22} style={{ color: "var(--accent-pine)", opacity: 0.85 }} />
            <div className="browser-empty-title">Live Embedded Chrome (CDP)</div>
            <p className="browser-empty-copy">
              Shared live between you and the agent (<code>oneai-browser</code> CLI + <code>view_image</code>).
              Uses an isolated workspace profile: zero access to your personal Chrome cookies.
            </p>
            <div className="browser-quick-links">
              {QUICK_URLS.map((q) => (
                <button
                  key={q.url}
                  type="button"
                  className="ghost-btn"
                  disabled={busy}
                  onClick={() => {
                    setUrlInput(q.url);
                    navigate(q.url);
                  }}
                >
                  {q.label}
                </button>
              ))}
            </div>
          </div>
        ) : (
          <div
            className={`browser-canvas-wrap ${canvasFocused ? "is-focused" : ""}`}
            tabIndex={0}
            onFocus={() => setCanvasFocused(true)}
            onBlur={() => setCanvasFocused(false)}
            onKeyDown={(e) => {
              if (!status.running) return;
              if (e.metaKey || e.ctrlKey) return;
              e.preventDefault();
              if (e.key.length === 1) {
                sendAction("type", { text: e.key });
              } else {
                sendAction("key", { key: e.key });
              }
            }}
            onWheel={(e) => {
              if (!status.running) return;
              const pt = toViewportCoords(e.clientX, e.clientY) || { x: 640, y: 420 };
              sendAction("scroll", { dx: Math.round(e.deltaX), dy: Math.round(e.deltaY), x: pt.x, y: pt.y });
            }}
          >
            <img
              ref={imgRef}
              className="browser-frame"
              src={`data:image/jpeg;base64,${status.frame}`}
              alt={status.title || status.url || "Live Chrome viewport"}
              draggable={false}
              onClick={(e) => {
                e.currentTarget.parentElement?.focus();
                const pt = toViewportCoords(e.clientX, e.clientY);
                if (pt) sendAction("click", pt);
              }}
            />
            <div className="browser-hint-strip">
              <span>
                {status.headed ? "Windowed Chrome" : "Headless CDP"} ·{" "}
                {canvasFocused ? "Interactive: click, scroll, or type directly" : "Click viewport to interact"}
              </span>
              {status.title && <span className="browser-page-title">{status.title}</span>}
            </div>
          </div>
        )}
      </div>

      {/* Collapsible Console & Network Errors footer */}
      <div className="browser-console-wrap">
        <div className="browser-console-bar">
          <button
            type="button"
            className="browser-console-toggle"
            onClick={() => setConsoleOpen((v) => !v)}
          >
            <TerminalSquare size={13} />
            <span>Console & Network</span>
            <span
              className="browser-err-count"
              style={{ color: status.error_count > 0 ? "var(--accent-error)" : "var(--ink-soft)" }}
            >
              {status.error_count} {status.error_count === 1 ? "error" : "errors"}
            </span>
          </button>

          {status.error_count > 0 && (
            <button type="button" className="ghost-btn" style={{ height: 24, fontSize: 11.5 }} onClick={handleAttachErrors}>
              Send errors to agent
            </button>
          )}
        </div>

        {consoleOpen && (
          <div className="browser-console-list">
            {status.console.length === 0 && status.network_errors.length === 0 ? (
              <div className="browser-console-empty">No console logs or failed requests yet.</div>
            ) : (
              <>
                {status.network_errors.map((n, i) => (
                  <div key={`net-${i}`} className="browser-log-line is-error">
                    <span className="browser-log-ts">{n.ts}</span>
                    <span>
                      {n.status ? `HTTP ${n.status} ${n.url}` : `NET ${n.error}`}
                    </span>
                  </div>
                ))}
                {status.console.map((c, i) => (
                  <div
                    key={`con-${i}`}
                    className={`browser-log-line ${c.level === "error" || c.level === "assert" ? "is-error" : ""}`}
                  >
                    <span className="browser-log-ts">{c.ts}</span>
                    <span>
                      [{c.level}] {c.text}
                    </span>
                  </div>
                ))}
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
