/**
 * SEP-1865 MCP Apps Host Bridge (`io.modelcontextprotocol/ui`, protocol 2026-01-26).
 *
 * Implements the host side of the `@modelcontextprotocol/ext-apps` JSON-RPC 2.0
 * `postMessage` protocol between OFCH Desktop and sandboxed `ui://` iframes:
 * - Handshake: `ui/initialize` -> `ui/notifications/initialized`
 * - Host -> View: `ui/notifications/tool-input`, `ui/notifications/tool-result`,
 *   `ui/notifications/tool-cancelled`, `ui/notifications/host-context-changed`,
 *   `ui/resource-teardown`
 * - View -> Host: `tools/call`, `tools/list`, `resources/list`,
 *   `resources/templates/list`, `resources/read`, `prompts/list`,
 *   `ui/open-link`, `ui/download-file`, `ui/message`, `ui/update-model-context`,
 *   `ui/request-display-mode`, `ui/notifications/size-changed`,
 *   `ui/notifications/request-teardown`, `notifications/message`, `ping`
 */

import { api, openExternalUrl } from "./api";
import type { McpAppContextAttachment, McpAppPrepared, McpAppView } from "./types";

declare const __OFCH_APP_VERSION__: string | undefined;

export const MCP_APP_PROTOCOL_VERSION = "2026-01-26";
export const SUPPORTED_MCP_APP_VERSIONS = ["2026-01-26", "2025-11-21"];
export const HOST_INFO = {
  name: "ofch-desktop",
  version: typeof __OFCH_APP_VERSION__ === "string" ? __OFCH_APP_VERSION__ : "0.0.0",
} as const;

export type McpUiDisplayMode = "inline" | "fullscreen" | "pip";

interface JsonRpcRequest {
  jsonrpc: "2.0";
  id?: string | number | null;
  method: string;
  params?: Record<string, unknown>;
}

interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: string | number | null;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
}

const SERVER_PROXY_METHODS = new Set([
  "tools/call",
  "tools/list",
  "resources/list",
  "resources/templates/list",
  "resources/read",
  "prompts/list",
]);

function cssVar(cs: CSSStyleDeclaration, name: string, fallback: string): string {
  return cs.getPropertyValue(name).trim() || fallback;
}

export function getDocumentThemeMode(): "light" | "dark" {
  if (typeof document === "undefined") return "light";
  return document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light";
}

/** Maps OFCH's live CSS tokens onto the SEP-1865 `McpUiStyles` variable contract. */
export function buildMcpUiStyleVariables(): Record<string, string> {
  if (typeof document === "undefined") return {};
  const cs = getComputedStyle(document.documentElement);
  const dark = getDocumentThemeMode() === "dark";

  const bgPrimary = cssVar(cs, "--bg-page", dark ? "#121514" : "#f6f6f2");
  const bgSecondary = cssVar(cs, "--bg-paper", dark ? "#191d1b" : "#fbfbf8");
  const bgTertiary = cssVar(cs, "--bg-white", dark ? "#202623" : "#ffffff");
  const inkPrimary = cssVar(cs, "--ink-primary", dark ? "#eef2ef" : "#141917");
  const inkSecondary = cssVar(cs, "--ink-secondary", dark ? "#c4ccc7" : "#3a4440");
  const inkMuted = cssVar(cs, "--ink-muted", dark ? "#8f9a94" : "#67726d");
  const borderPrimary = cssVar(cs, "--border-primary", dark ? "#2e3733" : "#d9ddd8");
  const borderSecondary = cssVar(cs, "--border-secondary", dark ? "#252d29" : "#e5e8e4");
  const accentPine = cssVar(cs, "--accent-pine", dark ? "#3f9c82" : "#154236");
  const accentError = cssVar(cs, "--accent-error", dark ? "#f07167" : "#b9382c");
  const fontSans = cssVar(cs, "--font-sans", '"Plus Jakarta Sans", -apple-system, BlinkMacSystemFont, sans-serif');
  const fontMono = cssVar(cs, "--font-mono", '"IBM Plex Mono", ui-monospace, SFMono-Regular, monospace');

  return {
    "--color-background-primary": bgPrimary,
    "--color-background-secondary": bgSecondary,
    "--color-background-tertiary": bgTertiary,
    "--color-background-inverse": inkPrimary,
    "--color-background-ghost": "transparent",
    "--color-background-info": dark ? "rgba(63, 156, 130, 0.16)" : "rgba(21, 66, 54, 0.08)",
    "--color-background-danger": dark ? "rgba(240, 113, 103, 0.16)" : "rgba(185, 56, 44, 0.09)",
    "--color-background-success": dark ? "rgba(63, 156, 130, 0.18)" : "rgba(21, 66, 54, 0.10)",
    "--color-background-warning": dark ? "rgba(234, 179, 8, 0.16)" : "rgba(180, 120, 18, 0.10)",
    "--color-background-disabled": bgSecondary,

    "--color-text-primary": inkPrimary,
    "--color-text-secondary": inkSecondary,
    "--color-text-tertiary": inkMuted,
    "--color-text-inverse": bgPrimary,
    "--color-text-ghost": inkMuted,
    "--color-text-info": accentPine,
    "--color-text-danger": accentError,
    "--color-text-success": accentPine,
    "--color-text-warning": dark ? "#eab308" : "#9a6700",
    "--color-text-disabled": inkMuted,

    "--color-border-primary": borderPrimary,
    "--color-border-secondary": borderSecondary,
    "--color-border-tertiary": borderSecondary,
    "--color-border-inverse": inkPrimary,
    "--color-border-ghost": "transparent",
    "--color-border-info": accentPine,
    "--color-border-danger": accentError,
    "--color-border-success": accentPine,
    "--color-border-warning": dark ? "#eab308" : "#b47812",
    "--color-border-disabled": borderSecondary,

    "--color-ring-primary": accentPine,
    "--color-ring-secondary": borderPrimary,
    "--color-ring-inverse": inkPrimary,
    "--color-ring-info": accentPine,
    "--color-ring-danger": accentError,
    "--color-ring-success": accentPine,
    "--color-ring-warning": dark ? "#eab308" : "#b47812",

    "--font-sans": fontSans,
    "--font-mono": fontMono,
    "--border-radius-xs": "4px",
    "--border-radius-sm": "6px",
    "--border-radius-md": "8px",
    "--border-radius-lg": "12px",
    "--border-radius-xl": "16px",
    "--border-radius-full": "9999px",
    "--border-width-regular": "1px",
  };
}

export function buildIframeAllowAttribute(permissions?: McpAppPrepared["permissions"]): string {
  if (!permissions) return "";
  const list: string[] = [];
  if (permissions.camera) list.push("camera");
  if (permissions.microphone) list.push("microphone");
  if (permissions.geolocation) list.push("geolocation");
  if (permissions.clipboardWrite) list.push("clipboard-write");
  return list.join("; ");
}

export interface HostContextOptions {
  view: McpAppView;
  displayMode: McpUiDisplayMode;
  availableDisplayModes: McpUiDisplayMode[];
  surface: "inline" | "pane" | "fullscreen";
  scrollable: boolean;
  containerWidth?: number;
  containerHeight?: number;
}

export function buildMcpUiHostContext(opts: HostContextOptions): Record<string, unknown> {
  const theme = getDocumentThemeMode();
  const timeZone = (() => {
    try {
      return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    } catch {
      return "UTC";
    }
  })();

  const containerDimensions: Record<string, number> = {};
  if (opts.surface === "inline") {
    containerDimensions.maxHeight = opts.scrollable ? 800 : 10000;
    if (opts.containerWidth && opts.containerWidth > 0) {
      containerDimensions.maxWidth = Math.round(opts.containerWidth);
    }
  } else {
    if (opts.containerWidth && opts.containerWidth > 0) {
      containerDimensions.width = Math.round(opts.containerWidth);
    }
    if (opts.containerHeight && opts.containerHeight > 0) {
      containerDimensions.height = Math.round(opts.containerHeight);
    }
  }

  const toolDef =
    opts.view.tool && typeof opts.view.tool === "object"
      ? opts.view.tool
      : { name: opts.view.tool_name, inputSchema: { type: "object", properties: {} } };

  return {
    toolInfo: {
      id: opts.view.id,
      tool: toolDef,
    },
    theme,
    styles: {
      variables: buildMcpUiStyleVariables(),
    },
    displayMode: opts.displayMode,
    availableDisplayModes: opts.availableDisplayModes,
    containerDimensions,
    locale: typeof navigator !== "undefined" ? navigator.language || "en-US" : "en-US",
    timeZone,
    userAgent: `${HOST_INFO.name}/${HOST_INFO.version}`,
    platform: "desktop",
    deviceCapabilities: {
      touch: false,
      hover: true,
    },
  };
}

/** Parses SEP-1865 `ui/update-model-context` payload into composer pills + prompt text. */
export function extractModelContextAttachments(
  viewId: string,
  appTitle: string,
  params: Record<string, unknown>,
): McpAppContextAttachment[] {
  const out: McpAppContextAttachment[] = [];
  const blocks = Array.isArray(params.content) ? params.content : [];

  for (const raw of blocks) {
    if (!raw || typeof raw !== "object") continue;
    const b = raw as Record<string, unknown>;
    const type = String(b.type || "");
    const meta = (b._meta && typeof b._meta === "object" ? b._meta : {}) as Record<string, unknown>;
    const agUi = (meta["com.google.antigravity/ui"] && typeof meta["com.google.antigravity/ui"] === "object"
      ? meta["com.google.antigravity/ui"]
      : {}) as Record<string, unknown>;

    if (type === "text" && typeof b.text === "string" && b.text.trim()) {
      const label =
        (typeof agUi.label === "string" && agUi.label.trim()) ||
        `${appTitle}: ${b.text.trim().slice(0, 40)}`;
      const description = typeof agUi.description === "string" ? agUi.description : undefined;
      out.push({
        viewId,
        appTitle,
        label,
        description,
        text: b.text.trim(),
      });
    } else if (type === "resource_link" && typeof b.uri === "string" && b.uri.trim()) {
      const title =
        (typeof b.title === "string" && b.title.trim()) ||
        (typeof b.name === "string" && b.name.trim()) ||
        b.uri.trim();
      const desc = typeof b.description === "string" ? b.description : undefined;
      out.push({
        viewId,
        appTitle,
        label: title,
        description: desc,
        text: `[MCP App resource link from ${appTitle}: ${title} (${b.uri.trim()})${desc ? ` — ${desc}` : ""}]`,
      });
    }
  }

  if (params.structuredContent && typeof params.structuredContent === "object") {
    const serialized = JSON.stringify(params.structuredContent);
    if (serialized && serialized !== "{}") {
      out.push({
        viewId,
        appTitle,
        label: `${appTitle} context`,
        text: `[MCP App structured context from ${appTitle}]:\n${serialized}`,
      });
    }
  }

  return out;
}

/** Parses SEP-1865 `ui/message` payload (`role: "user"`, `content: ContentBlock[]`). */
export function extractUiMessageText(params: Record<string, unknown>): string {
  if (params.role && params.role !== "user") return "";
  const blocks = Array.isArray(params.content) ? params.content : [];
  const parts: string[] = [];
  for (const raw of blocks) {
    if (!raw || typeof raw !== "object") continue;
    const b = raw as Record<string, unknown>;
    if (b.type === "text" && typeof b.text === "string" && b.text.trim()) {
      parts.push(b.text.trim());
    } else if (b.type === "resource_link" && typeof b.uri === "string") {
      parts.push(`[Resource: ${String(b.title || b.name || b.uri)} (${b.uri})]`);
    }
  }
  return parts.join("\n\n").trim();
}

function decodeBase64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    bytes[i] = bin.charCodeAt(i);
  }
  return bytes;
}

function triggerBrowserDownload(filename: string, data: BlobPart, mimeType: string): void {
  const safeName = filename.replace(/[^a-zA-Z0-9._-]+/g, "_").replace(/^_+/, "") || "download.bin";
  const blob = new Blob([data], { type: mimeType || "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = safeName;
  a.style.display = "none";
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

async function handleDownloadFile(
  appTitle: string,
  params: Record<string, unknown>,
  readResource: (uri: string) => Promise<unknown>,
  onNotify?: (msg: string) => void,
): Promise<{ isError?: boolean }> {
  const items = Array.isArray(params.contents) ? params.contents : [];
  if (items.length === 0) return { isError: true };

  const names = items.map((raw, idx) => {
    const item = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const resource = (item.resource && typeof item.resource === "object" ? item.resource : item) as Record<string, unknown>;
    const rawName = String(item.name || resource.uri || `file-${idx + 1}`);
    return rawName.split("/").pop() || `file-${idx + 1}`;
  });

  const confirmed = window.confirm(
    `${appTitle} wants to download ${names.length === 1 ? `"${names[0]}"` : `${names.length} files (${names.slice(0, 3).join(", ")})`}. Allow download?`,
  );
  if (!confirmed) return { isError: true };

  let downloaded = 0;
  for (let i = 0; i < items.length; i++) {
    const raw = items[i];
    if (!raw || typeof raw !== "object") continue;
    const item = raw as Record<string, unknown>;

    if (item.type === "resource" && item.resource && typeof item.resource === "object") {
      const r = item.resource as Record<string, unknown>;
      const mime = String(r.mimeType || "application/octet-stream");
      if (typeof r.text === "string") {
        triggerBrowserDownload(names[i], r.text, mime);
        downloaded += 1;
      } else if (typeof r.blob === "string") {
        triggerBrowserDownload(names[i], decodeBase64ToBytes(r.blob) as BlobPart, mime);
        downloaded += 1;
      }
    } else if (item.type === "resource_link" && typeof item.uri === "string") {
      try {
        const res = (await readResource(item.uri)) as Record<string, unknown>;
        const contents = Array.isArray(res?.contents) ? res.contents : [];
        const first = contents[0] as Record<string, unknown> | undefined;
        if (first) {
          const mime = String(first.mimeType || item.mimeType || "application/octet-stream");
          if (typeof first.text === "string") {
            triggerBrowserDownload(names[i], first.text, mime);
            downloaded += 1;
          } else if (typeof first.blob === "string") {
            triggerBrowserDownload(names[i], decodeBase64ToBytes(first.blob) as BlobPart, mime);
            downloaded += 1;
          }
        }
      } catch {
        /* continue to other items */
      }
    }
  }

  if (downloaded > 0) {
    onNotify?.(`Downloaded ${downloaded === 1 ? names[0] : `${downloaded} files`}`);
    return {};
  }
  return { isError: true };
}

export interface McpAppBridgeCallbacks {
  threadId: string;
  view: McpAppView;
  prepared: McpAppPrepared;
  getIframe: () => HTMLIFrameElement | null;
  getHostContext: () => Record<string, unknown>;
  onInitialized?: () => void;
  onSizeChange?: (size: { width?: number; height?: number }) => void;
  onRequestDisplayMode?: (mode: McpUiDisplayMode) => McpUiDisplayMode;
  onRequestTeardown?: () => void;
  onSendMessage?: (text: string) => Promise<boolean>;
  onUpdateModelContext?: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  onNotify?: (msg: string) => void;
}

export interface McpAppBridgeHandle {
  isInitialized: () => boolean;
  sendToolInput: (args?: Record<string, unknown>) => void;
  sendToolResult: (result: Record<string, unknown>) => void;
  sendToolCancelled: (reason?: string) => void;
  sendHostContextChanged: (partial: Record<string, unknown>) => void;
  teardown: () => Promise<void>;
  destroy: () => void;
}

/**
 * Creates a SEP-1865 JSON-RPC 2.0 `postMessage` host bridge strictly scoped to a single iframe.
 */
export function createMcpAppBridge(cb: McpAppBridgeCallbacks): McpAppBridgeHandle {
  let initialized = false;
  let destroyed = false;
  let nextHostReqId = 1;
  const pendingHostRequests = new Map<
    string | number,
    { resolve: (v: unknown) => void; timer: number }
  >();

  const postToIframe = (msg: unknown) => {
    if (destroyed) return;
    const win = cb.getIframe()?.contentWindow;
    if (!win) return;
    // Target origin MUST be "*" for sandboxed opaque-origin iframes (`origin === "null"`).
    win.postMessage(msg, "*");
  };

  const replyResult = (id: string | number | null, result: unknown) => {
    postToIframe({ jsonrpc: "2.0", id, result } satisfies JsonRpcResponse);
  };

  const replyError = (id: string | number | null, code: number, message: string) => {
    postToIframe({ jsonrpc: "2.0", id, error: { code, message } } satisfies JsonRpcResponse);
  };

  const sendNotification = (method: string, params: Record<string, unknown>) => {
    postToIframe({ jsonrpc: "2.0", method, params });
  };

  const handleRequest = async (req: JsonRpcRequest) => {
    const id = req.id ?? null;
    const params = (req.params && typeof req.params === "object" ? req.params : {}) as Record<string, unknown>;

    try {
      if (req.method === "ui/initialize") {
        const reqVersion = typeof params.protocolVersion === "string" ? params.protocolVersion : "";
        const negotiated = SUPPORTED_MCP_APP_VERSIONS.includes(reqVersion)
          ? reqVersion
          : MCP_APP_PROTOCOL_VERSION;

        const hostCapabilities: Record<string, unknown> = {
          openLinks: {},
          downloadFile: {},
          serverTools: { listChanged: false },
          serverResources: { listChanged: false },
          logging: {},
          sandbox: {
            permissions: cb.prepared.permissions || {},
            csp: cb.prepared.csp || {},
          },
        };
        if (cb.onUpdateModelContext) {
          hostCapabilities.updateModelContext = {
            text: {},
            resourceLink: {},
            structuredContent: {},
          };
        }
        if (cb.onSendMessage) {
          hostCapabilities.message = { text: {} };
        }

        replyResult(id, {
          protocolVersion: negotiated,
          hostInfo: HOST_INFO,
          hostCapabilities,
          hostContext: cb.getHostContext(),
        });
        return;
      }

      if (req.method === "ping") {
        replyResult(id, {});
        return;
      }

      if (SERVER_PROXY_METHODS.has(req.method)) {
        const res = await api.mcpAppRpc(cb.threadId, cb.view.id, req.method, params);
        replyResult(id, res.result);
        return;
      }

      if (req.method === "ui/open-link") {
        const url = typeof params.url === "string" ? params.url.trim() : "";
        if (!url.startsWith("https://") && !url.startsWith("http://")) {
          replyResult(id, { isError: true });
          return;
        }
        try {
          await openExternalUrl(url);
          replyResult(id, {});
        } catch {
          replyResult(id, { isError: true });
        }
        return;
      }

      if (req.method === "ui/download-file") {
        const result = await handleDownloadFile(
          cb.view.tool_title,
          params,
          async (uri) => (await api.mcpAppRpc(cb.threadId, cb.view.id, "resources/read", { uri })).result,
          cb.onNotify,
        );
        replyResult(id, result);
        return;
      }

      if (req.method === "ui/message") {
        if (!cb.onSendMessage) {
          replyResult(id, { isError: true });
          return;
        }
        const text = extractUiMessageText(params);
        if (!text) {
          replyResult(id, { isError: true });
          return;
        }
        const ok = await cb.onSendMessage(text);
        replyResult(id, ok ? {} : { isError: true });
        return;
      }

      if (req.method === "ui/update-model-context") {
        if (cb.onUpdateModelContext) {
          const items = extractModelContextAttachments(cb.view.id, cb.view.tool_title, params);
          cb.onUpdateModelContext(cb.view.id, items);
        }
        replyResult(id, {});
        return;
      }

      if (req.method === "ui/request-display-mode") {
        const requested = String(params.mode || "inline") as McpUiDisplayMode;
        const actual = cb.onRequestDisplayMode ? cb.onRequestDisplayMode(requested) : "inline";
        replyResult(id, { mode: actual });
        return;
      }

      // Unknown / host-specific extension method (e.g. com.google.antigravity/toggle-aux-pane)
      replyError(id, -32601, `Method not found: ${req.method}`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      replyError(id, -32000, msg);
    }
  };

  const handleNotification = (msg: JsonRpcRequest) => {
    const params = (msg.params && typeof msg.params === "object" ? msg.params : {}) as Record<string, unknown>;
    switch (msg.method) {
      case "ui/notifications/initialized":
        if (!initialized) {
          initialized = true;
          cb.onInitialized?.();
        }
        break;
      case "ui/notifications/size-changed":
        cb.onSizeChange?.({
          width: typeof params.width === "number" ? params.width : undefined,
          height: typeof params.height === "number" ? params.height : undefined,
        });
        break;
      case "ui/notifications/request-teardown":
        cb.onRequestTeardown?.();
        break;
      case "notifications/message":
        // App diagnostic log notification
        if (params.level === "error") {
          console.error(`[MCP App ${cb.view.server}]`, params.data ?? params);
        } else {
          console.debug(`[MCP App ${cb.view.server}]`, params.data ?? params);
        }
        break;
      default:
        break;
    }
  };

  const onMessage = (event: MessageEvent) => {
    if (destroyed) return;
    const expectedSource = cb.getIframe()?.contentWindow;
    if (!expectedSource || event.source !== expectedSource) return;

    const data = event.data;
    if (!data || typeof data !== "object" || data.jsonrpc !== "2.0") return;

    // Reply to a host-initiated request (e.g. ui/resource-teardown)
    if (typeof data.method !== "string" && data.id !== undefined) {
      const pending = pendingHostRequests.get(data.id);
      if (pending) {
        window.clearTimeout(pending.timer);
        pendingHostRequests.delete(data.id);
        pending.resolve(data.result);
      }
      return;
    }

    if (typeof data.method !== "string") return;
    if (data.id !== undefined) {
      void handleRequest(data as JsonRpcRequest);
    } else {
      handleNotification(data as JsonRpcRequest);
    }
  };

  window.addEventListener("message", onMessage);

  return {
    isInitialized: () => initialized,
    sendToolInput: (args) => {
      if (!initialized) return;
      sendNotification("ui/notifications/tool-input", { arguments: args ?? {} });
    },
    sendToolResult: (result) => {
      if (!initialized) return;
      sendNotification("ui/notifications/tool-result", result);
    },
    sendToolCancelled: (reason) => {
      if (!initialized) return;
      sendNotification("ui/notifications/tool-cancelled", reason ? { reason } : {});
    },
    sendHostContextChanged: (partial) => {
      if (!initialized) return;
      sendNotification("ui/notifications/host-context-changed", partial);
    },
    teardown: async () => {
      if (destroyed || !initialized) return;
      const reqId = `host-teardown-${nextHostReqId++}`;
      await new Promise<void>((resolve) => {
        const timer = window.setTimeout(() => {
          pendingHostRequests.delete(reqId);
          resolve();
        }, 250);
        pendingHostRequests.set(reqId, { resolve: () => resolve(), timer });
        postToIframe({ jsonrpc: "2.0", id: reqId, method: "ui/resource-teardown", params: {} });
      });
    },
    destroy: () => {
      if (destroyed) return;
      destroyed = true;
      window.removeEventListener("message", onMessage);
      for (const [, p] of pendingHostRequests) {
        window.clearTimeout(p.timer);
        p.resolve(undefined);
      }
      pendingHostRequests.clear();
    },
  };
}
