import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import {
  buildIframeAllowAttribute,
  buildMcpUiHostContext,
  buildMcpUiStyleVariables,
  createMcpAppBridge,
  getDocumentThemeMode,
  type McpAppBridgeHandle,
  type McpUiDisplayMode,
} from "../lib/mcpAppHost";
import { THEME_CHANGE_EVENT } from "../lib/themes";
import type { McpAppContextAttachment, McpAppPrepared, McpAppView } from "../lib/types";

export interface McpAppFrameProps {
  threadId: string;
  view: McpAppView;
  surface: "inline" | "pane" | "fullscreen";
  reloadKey?: number;
  onRequestDisplayMode?: (mode: McpUiDisplayMode) => McpUiDisplayMode;
  onRequestTeardown?: () => void;
  onSendMessage?: (text: string) => Promise<boolean>;
  onUpdateModelContext?: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  onNotify?: (msg: string) => void;
}

/**
 * Sandboxed SEP-1865 MCP App iframe with full JSON-RPC `postMessage` host bridge.
 *
 * Security invariants:
 * - Rendered from `/api/mcp/apps/render/:id?view_token=...` with strict HTTP CSP headers.
 * - `sandbox="allow-scripts allow-forms"` WITHOUT `allow-same-origin` or `allow-top-navigation`
 *   so the app executes in an opaque `null` origin with zero access to the host WebView or IPC token.
 * - All `postMessage` traffic is strictly pinned to `iframeRef.current.contentWindow`.
 */
export function McpAppFrame({
  threadId,
  view,
  surface,
  reloadKey = 0,
  onRequestDisplayMode,
  onRequestTeardown,
  onSendMessage,
  onUpdateModelContext,
  onNotify,
}: McpAppFrameProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const bridgeRef = useRef<McpAppBridgeHandle | null>(null);
  const lastDeliveredRevRef = useRef<number>(-1);
  const viewRef = useRef<McpAppView>(view);
  viewRef.current = view;

  const [prepared, setPrepared] = useState<McpAppPrepared | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [inlineHeight, setInlineHeight] = useState(260);
  const [connected, setConnected] = useState(false);

  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;

  const callbacksRef = useRef({
    onRequestDisplayMode,
    onRequestTeardown,
    onSendMessage,
    onUpdateModelContext,
    onNotify,
  });
  callbacksRef.current = {
    onRequestDisplayMode,
    onRequestTeardown,
    onSendMessage,
    onUpdateModelContext,
    onNotify,
  };

  // 1. Fetch fresh ui:// HTML resource and scoped render URL whenever view/reload changes
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    setConnected(false);
    setPrepared(null);
    lastDeliveredRevRef.current = -1;

    api
      .prepareMcpApp(threadId, view.id)
      .then((res) => {
        if (cancelled) return;
        setPrepared(res);
        setLoading(false);
      })
      .catch((err) => {
        if (cancelled) return;
        setError(err instanceof Error ? err.message : "Failed loading MCP App UI");
        setLoading(false);
      });

    return () => {
      cancelled = true;
    };
  }, [threadId, view.id, reloadKey]);

  // 2. Mount SEP-1865 JSON-RPC postMessage host bridge for this prepared render
  useEffect(() => {
    if (!prepared) return;

    const deliverLatest = (bridge: McpAppBridgeHandle, cur: McpAppView) => {
      if (!bridge.isInitialized()) return;
      if (lastDeliveredRevRef.current === cur.revision) return;
      lastDeliveredRevRef.current = cur.revision;
      bridge.sendToolInput((cur.args as Record<string, unknown>) || {});
      if (cur.status === "cancelled") {
        bridge.sendToolCancelled(cur.cancel_reason || "cancelled");
      } else if (cur.result && typeof cur.result === "object") {
        bridge.sendToolResult(cur.result);
      }
    };

    const getHostContext = () => {
      const rect = containerRef.current?.getBoundingClientRect();
      const s = surfaceRef.current;
      return buildMcpUiHostContext({
        view: viewRef.current,
        displayMode: s === "fullscreen" ? "fullscreen" : "inline",
        availableDisplayModes: ["inline", "fullscreen"],
        surface: s,
        scrollable: prepared.scrollable,
        containerWidth: rect?.width,
        containerHeight: rect?.height,
      });
    };

    const bridge = createMcpAppBridge({
      threadId,
      view: viewRef.current,
      prepared,
      getIframe: () => iframeRef.current,
      getHostContext,
      onInitialized: () => {
        setConnected(true);
        deliverLatest(bridge, viewRef.current);
      },
      onSizeChange: ({ height }) => {
        if (surfaceRef.current !== "inline" || typeof height !== "number" || !Number.isFinite(height)) {
          return;
        }
        const ceiling = prepared.scrollable ? 800 : 10000;
        const clamped = Math.max(120, Math.min(ceiling, Math.ceil(height)));
        setInlineHeight(clamped);
      },
      onRequestDisplayMode: (mode) => {
        if (callbacksRef.current.onRequestDisplayMode) {
          return callbacksRef.current.onRequestDisplayMode(mode);
        }
        return surfaceRef.current === "fullscreen" ? "fullscreen" : "inline";
      },
      onRequestTeardown: () => {
        void bridge.teardown().finally(() => callbacksRef.current.onRequestTeardown?.());
      },
      onSendMessage: (text) =>
        callbacksRef.current.onSendMessage ? callbacksRef.current.onSendMessage(text) : Promise.resolve(false),
      onUpdateModelContext: (vid, items) => callbacksRef.current.onUpdateModelContext?.(vid, items),
      onNotify: (msg) => callbacksRef.current.onNotify?.(msg),
    });

    bridgeRef.current = bridge;

    const onThemeChange = () => {
      bridge.sendHostContextChanged({
        theme: getDocumentThemeMode(),
        styles: { variables: buildMcpUiStyleVariables() },
      });
    };
    window.addEventListener(THEME_CHANGE_EVENT, onThemeChange);

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && containerRef.current) {
      ro = new ResizeObserver((entries) => {
        const box = entries[0]?.contentRect;
        if (!box) return;
        const s = surfaceRef.current;
        if (s === "inline") {
          bridge.sendHostContextChanged({
            containerDimensions: {
              maxWidth: Math.round(box.width),
              maxHeight: prepared.scrollable ? 800 : 10000,
            },
          });
        } else {
          bridge.sendHostContextChanged({
            containerDimensions: {
              width: Math.round(box.width),
              height: Math.round(box.height),
            },
          });
        }
      });
      ro.observe(containerRef.current);
    }

    return () => {
      window.removeEventListener(THEME_CHANGE_EVENT, onThemeChange);
      ro?.disconnect();
      bridge.destroy();
      if (bridgeRef.current === bridge) {
        bridgeRef.current = null;
      }
    };
  }, [threadId, prepared]);

  // 3. Push live displayMode changes without reloading the iframe
  useEffect(() => {
    const bridge = bridgeRef.current;
    if (!bridge || !bridge.isInitialized() || !prepared) return;
    const rect = containerRef.current?.getBoundingClientRect();
    bridge.sendHostContextChanged({
      displayMode: surface === "fullscreen" ? "fullscreen" : "inline",
      containerDimensions:
        surface === "inline"
          ? { maxHeight: prepared.scrollable ? 800 : 10000, ...(rect ? { maxWidth: Math.round(rect.width) } : {}) }
          : rect
            ? { width: Math.round(rect.width), height: Math.round(rect.height) }
            : undefined,
    });
  }, [surface, prepared]);

  // 4. Push subsequent tool updates (same server + resourceUri) directly to the live iframe
  useEffect(() => {
    const bridge = bridgeRef.current;
    if (!bridge || !bridge.isInitialized()) return;
    if (lastDeliveredRevRef.current === view.revision) return;
    lastDeliveredRevRef.current = view.revision;

    bridge.sendToolInput((view.args as Record<string, unknown>) || {});
    if (view.status === "cancelled") {
      bridge.sendToolCancelled(view.cancel_reason || "cancelled");
    } else if (view.result && typeof view.result === "object") {
      bridge.sendToolResult(view.result);
    }
  }, [view.revision, view.status, view.args, view.result, view.cancel_reason]);

  if (loading) {
    return (
      <div className="mcp-app-status">
        Loading {view.tool_title}…
      </div>
    );
  }

  if (error || !prepared) {
    return (
      <div className="mcp-app-status is-error">
        <div>Could not load MCP App ({view.resource_uri})</div>
        {error && <div className="mcp-app-status-detail">{error}</div>}
      </div>
    );
  }

  const allowAttr = buildIframeAllowAttribute(prepared.permissions);
  const borderClass =
    surface === "inline"
      ? prepared.prefers_border === false
        ? "mcp-app-frame-inline no-border"
        : "mcp-app-frame-inline"
      : "mcp-app-frame-pane";

  return (
    <div
      ref={containerRef}
      className={`mcp-app-frame-wrap ${borderClass}`}
      style={surface === "inline" ? { height: inlineHeight } : undefined}
      data-mcp-connected={connected ? "1" : "0"}
    >
      <iframe
        ref={iframeRef}
        key={prepared.render_url}
        className="mcp-app-iframe"
        title={`${view.tool_title} (${view.server})`}
        src={prepared.render_url}
        sandbox="allow-scripts allow-forms"
        allow={allowAttr || undefined}
        scrolling={surface === "inline" && !prepared.scrollable ? "no" : "auto"}
      />
    </div>
  );
}
