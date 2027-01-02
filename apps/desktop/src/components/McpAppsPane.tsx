import { useCallback, useEffect, useState } from "react";
import { Blocks, Maximize2, Minimize2, Plus, RefreshCw, X } from "lucide-react";
import { api } from "../lib/api";
import type { McpUiDisplayMode } from "../lib/mcpAppHost";
import type { McpAppCatalogItem, McpAppContextAttachment, McpAppView } from "../lib/types";
import { McpAppFrame } from "./McpAppFrame";

interface McpAppsPaneProps {
  threadId: string;
  views: McpAppView[];
  selectedViewId: string | null;
  onSelectView: (viewId: string) => void;
  onViewsChanged: (nextViews?: McpAppView[]) => void;
  onSendMessage: (text: string) => Promise<boolean>;
  onUpdateModelContext: (viewId: string, attachments: McpAppContextAttachment[]) => void;
  onNotify: (msg: string) => void;
}

export function McpAppsPane({
  threadId,
  views,
  selectedViewId,
  onSelectView,
  onViewsChanged,
  onSendMessage,
  onUpdateModelContext,
  onNotify,
}: McpAppsPaneProps) {
  const activeView =
    views.find((v) => v.id === selectedViewId) || views[views.length - 1] || null;

  const [reloadKeys, setReloadKeys] = useState<Record<string, number>>({});
  const [fullscreen, setFullscreen] = useState(false);
  const [launcherOpen, setLauncherOpen] = useState(false);
  const [catalog, setCatalog] = useState<McpAppCatalogItem[] | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [launchingKey, setLaunchingKey] = useState<string | null>(null);

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      const res = await api.mcpAppsCatalog();
      setCatalog(res.apps || []);
    } catch {
      setCatalog([]);
    } finally {
      setCatalogLoading(false);
    }
  }, []);

  // Load available MCP App entrypoints when empty or when the launcher opens
  useEffect(() => {
    if (views.length === 0 || launcherOpen) {
      void loadCatalog();
    }
  }, [views.length, launcherOpen, loadCatalog]);

  // Escape exits fullscreen overlay
  useEffect(() => {
    if (!fullscreen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setFullscreen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [fullscreen]);

  const handleLaunch = async (item: McpAppCatalogItem) => {
    const key = `${item.server}:${item.tool}`;
    setLaunchingKey(key);
    try {
      const { view } = await api.launchMcpApp(threadId, {
        server: item.server,
        tool: item.tool,
        arguments: {},
      });
      setLauncherOpen(false);
      onSelectView(view.id);
      onViewsChanged();
      onNotify(`Opened ${view.tool_title}`);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : `Failed opening ${item.title}`);
    } finally {
      setLaunchingKey(null);
    }
  };

  const handleCloseView = async (view: McpAppView) => {
    try {
      await api.deleteMcpApp(threadId, view.id);
      onUpdateModelContext(view.id, []);
      if (fullscreen && activeView?.id === view.id) setFullscreen(false);
      onViewsChanged(views.filter((v) => v.id !== view.id));
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed closing MCP App");
    }
  };

  const handleRequestDisplayMode = (mode: McpUiDisplayMode): McpUiDisplayMode => {
    if (mode === "fullscreen") {
      setFullscreen(true);
      return "fullscreen";
    }
    setFullscreen(false);
    return "inline";
  };

  if (!activeView) {
    return (
      <div className="insp-scroll">
        <div className="art-empty-state">
          <div className="art-kicker">MCP APPS (SEP-1865)</div>
          <p>
            Interactive MCP App UIs (such as <code>open-3d-builds</code>, charts, or CAD studios
            using <code>ui://</code> resources) render live right here when invoked by the agent or
            launched below.
          </p>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginTop: 6 }}>
            <span className="art-kicker" style={{ color: "var(--ink-muted)" }}>
              AVAILABLE APPS
            </span>
            <button
              type="button"
              className="ghost-btn"
              style={{ height: 26, fontSize: 12, padding: "0 8px" }}
              disabled={catalogLoading}
              onClick={() => void loadCatalog()}
            >
              {catalogLoading ? "Scanning…" : "Refresh"}
            </button>
          </div>
          {catalogLoading && catalog === null ? (
            <div style={{ fontSize: 13, color: "var(--ink-muted)" }}>Discovering MCP Apps…</div>
          ) : catalog && catalog.length > 0 ? (
            <div className="mcp-catalog-list">
              {catalog.map((item) => {
                const key = `${item.server}:${item.tool}`;
                const busy = launchingKey === key;
                return (
                  <button
                    key={key}
                    type="button"
                    className="mcp-catalog-item"
                    disabled={launchingKey !== null}
                    onClick={() => void handleLaunch(item)}
                  >
                    <div className="mcp-catalog-item-main">
                      <Blocks size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
                      <div style={{ minWidth: 0 }}>
                        <div className="mcp-catalog-title">{item.title}</div>
                        <div className="mcp-catalog-meta">
                          {item.server} · {item.tool}
                        </div>
                      </div>
                    </div>
                    <span className="stream-artifact-cta">{busy ? "Opening…" : "Open →"}</span>
                  </button>
                );
              })}
            </div>
          ) : (
            <p style={{ fontSize: 13, color: "var(--ink-muted)", margin: 0 }}>
              No SEP-1865 UI apps detected yet. Add an MCP server with <code>ui://</code> resources under{" "}
              <strong>Settings &gt; MCP servers</strong>.
            </p>
          )}
        </div>
      </div>
    );
  }

  const surface = fullscreen ? "fullscreen" : "pane";

  return (
    <div className={`art-pane ${fullscreen ? "mcp-app-fullscreen" : ""}`}>
      {/* View tabs strip + Launcher button */}
      <div className="art-strip mcp-app-strip">
        <div className="mcp-app-pills">
          {views.map((v) => {
            const isSel = v.id === activeView.id;
            return (
              <button
                key={v.id}
                type="button"
                className={`art-pill ${isSel ? "is-active" : ""}`}
                onClick={() => onSelectView(v.id)}
                title={`${v.tool_title} (${v.server} · ${v.resource_uri})`}
              >
                <span
                  className="mcp-status-dot"
                  data-status={v.status}
                  aria-hidden="true"
                />
                <span className="art-pill-name">{v.tool_title}</span>
              </button>
            );
          })}
        </div>

        <div className="mcp-launcher-wrap">
          <button
            type="button"
            className={`art-icon-btn ${launcherOpen ? "is-active" : ""}`}
            title="Launch an MCP App"
            onClick={() => setLauncherOpen((o) => !o)}
          >
            <Plus size={14} />
          </button>

          {launcherOpen && (
            <div className="mcp-launcher-menu">
              <div className="mcp-launcher-head">
                <span>Launch MCP App</span>
                <button
                  type="button"
                  className="art-icon-btn"
                  title="Refresh catalog"
                  disabled={catalogLoading}
                  onClick={() => void loadCatalog()}
                >
                  <RefreshCw size={12} />
                </button>
              </div>
              {catalogLoading && (!catalog || catalog.length === 0) ? (
                <div className="mcp-launcher-empty">Scanning MCP servers…</div>
              ) : catalog && catalog.length > 0 ? (
                catalog.map((item) => {
                  const key = `${item.server}:${item.tool}`;
                  return (
                    <button
                      key={key}
                      type="button"
                      className="mcp-launcher-row"
                      disabled={launchingKey !== null}
                      onClick={() => void handleLaunch(item)}
                    >
                      <span className="mcp-launcher-row-title">{item.title}</span>
                      <span className="mcp-launcher-row-sub">
                        {launchingKey === key ? "Opening…" : `${item.server} · ${item.tool}`}
                      </span>
                    </button>
                  );
                })
              ) : (
                <div className="mcp-launcher-empty">No MCP Apps found.</div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Active app toolbar */}
      <div className="art-toolbar">
        <div className="art-toolbar-left" style={{ minWidth: 0 }}>
          <span className="art-kind-tag">{activeView.server}</span>
          <span
            style={{
              fontFamily: "var(--font-mono)",
              fontSize: 12,
              color: "var(--ink-muted)",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
            title={activeView.resource_uri}
          >
            {activeView.tool_name}
          </span>
        </div>

        <div className="art-toolbar-right">
          <button
            type="button"
            className="art-icon-btn"
            title="Reload app UI"
            onClick={() =>
              setReloadKeys((prev) => ({
                ...prev,
                [activeView.id]: (prev[activeView.id] || 0) + 1,
              }))
            }
          >
            <RefreshCw size={13} />
          </button>
          <button
            type="button"
            className={`art-icon-btn ${fullscreen ? "is-active" : ""}`}
            title={fullscreen ? "Exit fullscreen (Esc)" : "Expand fullscreen"}
            onClick={() => setFullscreen((v) => !v)}
          >
            {fullscreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          </button>
          <button
            type="button"
            className="art-icon-btn"
            title="Close app view"
            onClick={() => void handleCloseView(activeView)}
          >
            <X size={13} />
          </button>
        </div>
      </div>

      {/* Sandboxed SEP-1865 iframe */}
      <div className="art-body mcp-app-body">
        <McpAppFrame
          key={activeView.id}
          threadId={threadId}
          view={activeView}
          surface={surface}
          reloadKey={reloadKeys[activeView.id] || 0}
          onRequestDisplayMode={handleRequestDisplayMode}
          onRequestTeardown={() => void handleCloseView(activeView)}
          onSendMessage={onSendMessage}
          onUpdateModelContext={onUpdateModelContext}
          onNotify={onNotify}
        />
      </div>
    </div>
  );
}
