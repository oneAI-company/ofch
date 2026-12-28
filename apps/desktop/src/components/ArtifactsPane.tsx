import { memo, useEffect, useId, useMemo, useState } from "react";
import { Check, Code2, Copy, ExternalLink, Eye, FileText, Trash2 } from "lucide-react";
import { api, openExternalUrl } from "../lib/api";
import { THEME_CHANGE_EVENT } from "../lib/themes";
import type { ArtifactDetail, ArtifactMeta } from "../lib/types";
import { Markdown } from "./Markdown";

const MAX_CACHED_ARTIFACTS = 16;
const ARTIFACT_DETAIL_CACHE = new Map<string, ArtifactDetail>();

function getCachedArtifactDetail(key: string): ArtifactDetail | undefined {
  const hit = ARTIFACT_DETAIL_CACHE.get(key);
  if (!hit) return undefined;
  ARTIFACT_DETAIL_CACHE.delete(key);
  ARTIFACT_DETAIL_CACHE.set(key, hit);
  return hit;
}

function setCachedArtifactDetail(key: string, detail: ArtifactDetail): void {
  ARTIFACT_DETAIL_CACHE.delete(key);
  ARTIFACT_DETAIL_CACHE.set(key, detail);
  if (ARTIFACT_DETAIL_CACHE.size > MAX_CACHED_ARTIFACTS) {
    const oldest = ARTIFACT_DETAIL_CACHE.keys().next().value;
    if (oldest !== undefined) ARTIFACT_DETAIL_CACHE.delete(oldest);
  }
}

interface ArtifactsPaneProps {
  threadId: string;
  artifacts: ArtifactMeta[];
  selectedName: string | null;
  onSelectName: (name: string) => void;
  onDeleted: () => void;
  onNotify: (msg: string) => void;
}

function MermaidDiagram({ source }: { source: string }) {
  const uid = useId().replace(/:/g, "");
  const [svg, setSvg] = useState("");
  const [err, setErr] = useState("");
  const [themeRev, setThemeRev] = useState(0);

  useEffect(() => {
    const onThemeChange = () => setThemeRev((n) => n + 1);
    window.addEventListener(THEME_CHANGE_EVENT, onThemeChange);
    return () => window.removeEventListener(THEME_CHANGE_EVENT, onThemeChange);
  }, []);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const mod = await import("mermaid");
        const m = mod.default;
        const cs = getComputedStyle(document.documentElement);
        const cssVar = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;
        m.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: "base",
          themeVariables: {
            background: cssVar("--bg-page", "#f6f6f2"),
            primaryColor: cssVar("--bg-paper", "#fbfbf8"),
            primaryTextColor: cssVar("--ink-primary", "#141917"),
            primaryBorderColor: cssVar("--accent-pine", "#154236"),
            lineColor: cssVar("--accent-pine", "#154236"),
            secondaryColor: cssVar("--bg-white", "#ebede8"),
            tertiaryColor: cssVar("--bg-page", "#f6f6f2"),
            textColor: cssVar("--ink-primary", "#141917"),
            fontFamily: "Plus Jakarta Sans, sans-serif",
          },
        });
        const rendered = await m.render(`mmd_${uid}_${Date.now()}`, source.trim());
        if (!cancelled) {
          setSvg(rendered.svg);
          setErr("");
        }
      } catch (e) {
        if (!cancelled) {
          setSvg("");
          setErr(e instanceof Error ? e.message : "Mermaid syntax error");
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [source, uid, themeRev]);

  if (err) {
    return (
      <div className="art-code-wrap">
        <div style={{ color: "var(--accent-error)", marginBottom: 8, fontSize: 12.5 }}>
          Diagram error: {err}
        </div>
        <pre>{source}</pre>
      </div>
    );
  }
  if (!svg) return <div className="art-empty">Rendering diagram…</div>;
  return <div className="art-mermaid" dangerouslySetInnerHTML={{ __html: svg }} />;
}

function parseCsvRows(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let inQuotes = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inQuotes) {
      if (ch === '"' && text[i + 1] === '"') {
        cell += '"';
        i += 1;
      } else if (ch === '"') {
        inQuotes = false;
      } else {
        cell += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === "," || ch === "\t") {
      row.push(cell.trim());
      cell = "";
    } else if (ch === "\n") {
      row.push(cell.trim());
      if (row.some((c) => c.length > 0)) rows.push(row);
      row = [];
      cell = "";
    } else if (ch !== "\r") {
      cell += ch;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell.trim());
    if (row.some((c) => c.length > 0)) rows.push(row);
  }
  return rows.slice(0, 200);
}

export const ArtifactsPane = memo(function ArtifactsPane({
  threadId,
  artifacts,
  selectedName,
  onSelectName,
  onDeleted,
  onNotify,
}: ArtifactsPaneProps) {
  const activeName =
    (selectedName && artifacts.some((a) => a.name === selectedName) ? selectedName : artifacts[0]?.name) || null;
  const activeMeta = artifacts.find((a) => a.name === activeName) || null;

  const [selectedVersion, setSelectedVersion] = useState<number | undefined>(undefined);
  const [detail, setDetail] = useState<ArtifactDetail | null>(null);
  const [viewMode, setViewMode] = useState<"preview" | "source">("preview");
  const [copied, setCopied] = useState(false);

  // Reset version selector when switching thread, artifact, or when a newer revision lands
  useEffect(() => {
    setSelectedVersion(undefined);
    setViewMode("preview");
  }, [threadId, activeName, activeMeta?.current_version]);

  useEffect(() => {
    if (!activeName) {
      setDetail(null);
      return;
    }
    const verKey = selectedVersion ?? activeMeta?.current_version ?? "latest";
    const cacheKey = `${threadId}:${activeName}:${verKey}:${activeMeta?.updated_at ?? ""}`;
    const cached = getCachedArtifactDetail(cacheKey);
    if (cached) {
      setDetail(cached);
      return;
    }
    let cancelled = false;
    api
      .getArtifact(threadId, activeName, selectedVersion)
      .then((res) => {
        setCachedArtifactDetail(cacheKey, res);
        if (!cancelled) setDetail(res);
      })
      .catch(() => {
        if (!cancelled) setDetail(null);
      });
    return () => {
      cancelled = true;
    };
  }, [threadId, activeName, selectedVersion, activeMeta?.current_version, activeMeta?.updated_at]);

  const csvRows = useMemo(
    () => (detail?.kind === "csv" ? parseCsvRows(detail.content) : []),
    [detail?.kind, detail?.content]
  );

  const formattedJson = useMemo(() => {
    if (detail?.kind !== "json") return "";
    try {
      return JSON.stringify(JSON.parse(detail.content), null, 2);
    } catch {
      return detail.content;
    }
  }, [detail?.kind, detail?.content]);

  if (artifacts.length === 0) {
    return (
      <div className="insp-scroll">
        <div className="art-empty-state">
          <div className="art-kicker">ARTIFACTS</div>
          <p>
            No artifacts yet. Ask the agent to generate an interactive HTML prototype, Mermaid architecture
            diagram, Markdown report, SVG, or CSV table: anything written to{" "}
            <code>$ONEAI_ARTIFACTS_DIR</code> renders live right here with version history.
          </p>
        </div>
      </div>
    );
  }

  const canPreview = detail ? detail.kind !== "code" && detail.kind !== "json" : true;
  const effectiveView = canPreview ? viewMode : "source";

  return (
    <div className="art-pane">
      {/* Artifact list strip */}
      <div className="art-strip">
        {artifacts.map((a) => {
          const isSel = a.name === activeName;
          return (
            <button
              key={a.name}
              type="button"
              className={`art-pill ${isSel ? "is-active" : ""}`}
              onClick={() => onSelectName(a.name)}
              title={`${a.name} (v${a.current_version})`}
            >
              <FileText size={13} />
              <span className="art-pill-name">{a.name}</span>
              <span className="art-pill-v">v{a.current_version}</span>
            </button>
          );
        })}
      </div>

      {/* Active artifact toolbar */}
      {activeMeta && (
        <div className="art-toolbar">
          <div className="art-toolbar-left">
            <span className="art-kind-tag">{activeMeta.kind}</span>
            {activeMeta.versions.length > 1 && (
              <div className="art-versions">
                {activeMeta.versions.slice(-5).map((ver) => {
                  const curV = selectedVersion ?? activeMeta.current_version;
                  return (
                    <button
                      key={ver.v}
                      type="button"
                      className={`art-ver-btn ${ver.v === curV ? "is-active" : ""}`}
                      onClick={() => setSelectedVersion(ver.v)}
                      title={`Version ${ver.v}`}
                    >
                      v{ver.v}
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          <div className="art-toolbar-right">
            {canPreview && (
              <div className="art-mode-seg">
                <button
                  type="button"
                  className={effectiveView === "preview" ? "is-active" : ""}
                  onClick={() => setViewMode("preview")}
                  title="Preview"
                >
                  <Eye size={13} />
                  <span>Preview</span>
                </button>
                <button
                  type="button"
                  className={effectiveView === "source" ? "is-active" : ""}
                  onClick={() => setViewMode("source")}
                  title="Source"
                >
                  <Code2 size={13} />
                  <span>Source</span>
                </button>
              </div>
            )}
            {detail?.content && (
              <button
                type="button"
                className="art-icon-btn"
                title="Copy content"
                onClick={() => {
                  navigator.clipboard?.writeText(detail.content).catch(() => {});
                  setCopied(true);
                  onNotify(`Copied ${activeMeta.name}`);
                  window.setTimeout(() => setCopied(false), 1500);
                }}
              >
                {copied ? <Check size={13} /> : <Copy size={13} />}
              </button>
            )}
            <button
              type="button"
              className="art-icon-btn"
              title="Open in default browser"
              onClick={async () => {
                try {
                  const { url } = await api.artifactPreviewUrl(
                    threadId,
                    activeMeta.name,
                    selectedVersion ?? activeMeta.current_version
                  );
                  await openExternalUrl(url);
                } catch (err) {
                  onNotify(`Could not open artifact: ${err instanceof Error ? err.message : String(err)}`);
                }
              }}
            >
              <ExternalLink size={13} />
            </button>
            <button
              type="button"
              className="art-icon-btn"
              title="Delete artifact"
              onClick={async () => {
                await api.deleteArtifact(threadId, activeMeta.name);
                onDeleted();
                onNotify(`Deleted ${activeMeta.name}`);
              }}
            >
              <Trash2 size={13} />
            </button>
          </div>
        </div>
      )}

      {/* Body renderer */}
      <div className="art-body">
        {!detail ? (
          <div className="art-empty">Loading artifact…</div>
        ) : effectiveView === "source" ? (
          <pre className="art-source">{detail.kind === "json" ? formattedJson : detail.content}</pre>
        ) : detail.kind === "html" ? (
          <iframe
            className="art-iframe"
            title={detail.meta.name}
            sandbox="allow-scripts"
            srcDoc={detail.content}
          />
        ) : detail.kind === "svg" ? (
          <div className="art-visual">
            <img
              src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(detail.content)}`}
              alt={detail.meta.name}
            />
          </div>
        ) : detail.kind === "image" ? (
          <div className="art-visual">
            <img src={detail.data_url} alt={detail.meta.name} />
          </div>
        ) : detail.kind === "mermaid" ? (
          <div className="art-scroll-pad">
            <MermaidDiagram source={detail.content} />
          </div>
        ) : detail.kind === "markdown" ? (
          <div className="art-scroll-pad">
            <Markdown text={detail.content} />
          </div>
        ) : detail.kind === "csv" ? (
          <div className="art-scroll-pad">
            {csvRows.length === 0 ? (
              <div className="art-empty">Empty CSV.</div>
            ) : (
              <table className="art-csv-table">
                <thead>
                  <tr>
                    {csvRows[0].map((h, i) => (
                      <th key={i}>{h}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {csvRows.slice(1).map((r, rIdx) => (
                    <tr key={rIdx}>
                      {r.map((cell, cIdx) => (
                        <td key={cIdx}>{cell}</td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        ) : (
          <pre className="art-source">{detail.content}</pre>
        )}
      </div>
    </div>
  );
});
