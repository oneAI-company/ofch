import { useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Columns2,
  Eye,
  RefreshCw,
  Rows2,
  Search,
  X,
} from "lucide-react";
import { filterDiffFilesByQuery, filterUnifiedDiffLines, pairSplitDiffLines } from "../lib/diffView";
import type { DiffColorScheme, DiffLayout, DiffPayload } from "../lib/types";

interface DiffPaneProps {
  diff: DiffPayload | null;
  loading: boolean;
  layout: DiffLayout;
  colorScheme: DiffColorScheme;
  ignoreWhitespace: boolean;
  defaultExpanded: boolean;
  onRefresh: () => void;
  onChangeLayout: (next: DiffLayout) => void;
  onChangeColorScheme: (next: DiffColorScheme) => void;
  onToggleIgnoreWhitespace: (next: boolean) => void;
}

export function DiffPane({
  diff,
  loading,
  layout,
  colorScheme,
  ignoreWhitespace,
  defaultExpanded,
  onRefresh,
  onChangeLayout,
  onChangeColorScheme,
  onToggleIgnoreWhitespace,
}: DiffPaneProps) {
  const [query, setQuery] = useState("");
  const [expandedOverrides, setExpandedOverrides] = useState<Record<string, boolean>>({});
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);

  // Reset per-file manual collapse state when defaultExpanded preference flips
  useEffect(() => {
    setExpandedOverrides({});
  }, [defaultExpanded]);

  // Support Cmd/Ctrl+F inside the Diff panel to search across all files (even collapsed ones)
  useEffect(() => {
    const node = containerRef.current;
    if (!node) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        e.stopPropagation();
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
    };
    node.addEventListener("keydown", onKeyDown);
    return () => node.removeEventListener("keydown", onKeyDown);
  }, []);

  const files = diff?.files || [];
  const hits = useMemo(() => filterDiffFilesByQuery(files, query), [files, query]);
  const qLower = query.trim().toLowerCase();

  const isExpanded = (path: string, hasLineMatch: boolean): boolean => {
    if (qLower && hasLineMatch) return true;
    if (path in expandedOverrides) return expandedOverrides[path];
    return defaultExpanded;
  };

  const allExpanded = hits.length > 0 && hits.every((h) => isExpanded(h.file.path, h.matchingLines > 0));

  const toggleAll = () => {
    const nextVal = !allExpanded;
    const next: Record<string, boolean> = {};
    for (const f of files) next[f.path] = nextVal;
    setExpandedOverrides(next);
  };

  return (
    <div
      ref={containerRef}
      className="diff-pane"
      data-slot="diff-pane"
      data-diff-palette={colorScheme}
      tabIndex={-1}
    >
      {/* Top Toolbar */}
      <div className="diff-toolbar">
        <div className="diff-toolbar-row">
          <div className="diff-stats">
            <span>
              {files.length} {files.length === 1 ? "file" : "files"}
            </span>
            {diff && (diff.total_add > 0 || diff.total_del > 0) && (
              <>
                <span className="diff-stat-add">+{diff.total_add}</span>
                <span className="diff-stat-del">−{diff.total_del}</span>
              </>
            )}
          </div>
          <div className="diff-controls">
            <div className="diff-seg" role="group" aria-label="Diff view layout">
              <button
                type="button"
                className={layout === "unified" ? "is-active" : ""}
                title="Unified stacked diff"
                onClick={() => onChangeLayout("unified")}
              >
                <Rows2 size={12} />
                <span>Unified</span>
              </button>
              <button
                type="button"
                className={layout === "split" ? "is-active" : ""}
                title="Side-by-side split diff"
                onClick={() => onChangeLayout("split")}
              >
                <Columns2 size={12} />
                <span>Split</span>
              </button>
            </div>
            <button
              type="button"
              className={`diff-pill-btn ${ignoreWhitespace ? "is-active" : ""}`}
              title="Ignore whitespace-only edits"
              onClick={() => onToggleIgnoreWhitespace(!ignoreWhitespace)}
            >
              ±ws
            </button>
            <button
              type="button"
              className={`diff-pill-btn ${colorScheme === "colorblind" ? "is-active" : ""}`}
              title="Toggle colorblind-friendly diff palette (blue / orange)"
              onClick={() => onChangeColorScheme(colorScheme === "colorblind" ? "standard" : "colorblind")}
            >
              <Eye size={12} />
              <span>{colorScheme === "colorblind" ? "CB" : "Std"}</span>
            </button>
            <button
              type="button"
              className="diff-pill-btn"
              title={allExpanded ? "Collapse all files" : "Expand all files"}
              onClick={toggleAll}
            >
              {allExpanded ? "Collapse" : "Expand"}
            </button>
            <button
              type="button"
              className="diff-pill-btn"
              title="Refresh git diff"
              onClick={onRefresh}
              disabled={loading}
            >
              <RefreshCw size={12} className={loading ? "spin" : ""} />
            </button>
          </div>
        </div>

        {/* Search across all diff files */}
        <div className="diff-search-row">
          <Search size={13} className="diff-search-icon" />
          <input
            ref={searchInputRef}
            type="text"
            className="diff-search-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search across all diff files (⌘F)…"
            aria-label="Search diff"
          />
          {query && (
            <button
              type="button"
              className="diff-search-clear"
              onClick={() => setQuery("")}
              aria-label="Clear search"
            >
              <X size={12} />
            </button>
          )}
        </div>
      </div>

      {/* Diff File List */}
      <div className="diff-scroll">
        {!diff?.is_git ? (
          <div className="diff-empty">
            Not a Git repository. Add or open a Git project to inspect live diffs here.
          </div>
        ) : hits.length === 0 ? (
          <div className="diff-empty">
            {query
              ? `No diff lines or file paths match "${query}".`
              : "Working tree is clean — uncommitted changes from agent turns will appear here."}
          </div>
        ) : (
          hits.map(({ file, matchingLines }) => {
            const expanded = isExpanded(file.path, matchingLines > 0);
            const unified = layout === "unified" ? filterUnifiedDiffLines(file.lines, ignoreWhitespace) : null;
            const split = layout === "split" ? pairSplitDiffLines(file.lines, ignoreWhitespace) : null;
            const hiddenWs = unified ? unified.hiddenCount : split ? split.hiddenCount : 0;

            return (
              <div key={file.path} className="diff-file-card">
                <button
                  type="button"
                  className="diff-file-head"
                  aria-expanded={expanded}
                  onClick={() =>
                    setExpandedOverrides((prev) => ({
                      ...prev,
                      [file.path]: !expanded,
                    }))
                  }
                >
                  <span className="diff-file-head-left">
                    {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    <span className={`diff-status-badge is-${file.status.toLowerCase()}`}>{file.status}</span>
                    <span className="diff-file-path" title={file.path}>
                      {file.path}
                    </span>
                  </span>
                  <span className="diff-file-head-right">
                    {qLower && matchingLines > 0 && (
                      <span className="diff-hit-badge">{matchingLines} hit{matchingLines === 1 ? "" : "s"}</span>
                    )}
                    {hiddenWs > 0 && <span className="diff-ws-badge">{hiddenWs} ws</span>}
                    {file.add > 0 && <span className="diff-stat-add">+{file.add}</span>}
                    {file.del > 0 && <span className="diff-stat-del">−{file.del}</span>}
                  </span>
                </button>

                {expanded && (
                  <div className="diff-code-wrap">
                    {layout === "unified" && unified ? (
                      <table className="diff-table is-unified">
                        <tbody>
                          {unified.lines.map((line, idx) => {
                            const hit = qLower && line.t !== "hunk" && line.text.toLowerCase().includes(qLower);
                            return (
                              <tr key={idx} className={`diff-line is-${line.t}${hit ? " is-hit" : ""}`}>
                                <td className="diff-ln">{line.t === "hunk" ? "…" : line.n}</td>
                                <td className="diff-sign">{line.t === "hunk" ? "" : line.s}</td>
                                <td className="diff-text">{line.text}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : split ? (
                      <table className="diff-table is-split">
                        <tbody>
                          {split.rows.map((row, idx) => {
                            if (row.kind === "hunk") {
                              return (
                                <tr key={idx} className="diff-line is-hunk">
                                  <td colSpan={4} className="diff-text">
                                    {row.hunkText}
                                  </td>
                                </tr>
                              );
                            }
                            const lHit = Boolean(qLower && row.left && row.left.text.toLowerCase().includes(qLower));
                            const rHit = Boolean(qLower && row.right && row.right.text.toLowerCase().includes(qLower));
                            return (
                              <tr key={idx} className="diff-split-row">
                                <td className={`diff-ln ${row.left ? `is-${row.left.t}` : "is-empty"}`}>
                                  {row.left ? row.left.n : ""}
                                </td>
                                <td className={`diff-text is-half ${row.left ? `is-${row.left.t}` : "is-empty"}${lHit ? " is-hit" : ""}`}>
                                  {row.left ? `${row.left.s}${row.left.text}` : ""}
                                </td>
                                <td className={`diff-ln ${row.right ? `is-${row.right.t}` : "is-empty"}`}>
                                  {row.right ? row.right.n : ""}
                                </td>
                                <td className={`diff-text is-half ${row.right ? `is-${row.right.t}` : "is-empty"}${rHit ? " is-hit" : ""}`}>
                                  {row.right ? `${row.right.s}${row.right.text}` : ""}
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : null}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
