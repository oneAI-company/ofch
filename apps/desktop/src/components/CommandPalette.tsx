import { useEffect, useMemo, useRef, useState } from "react";
import {
  Archive,
  Command,
  CornerDownLeft,
  MessageSquare,
  Paperclip,
  Pin,
  Search,
  Sliders,
  Terminal,
} from "lucide-react";
import { api } from "../lib/api";
import type { SessionSearchMatch } from "../lib/types";

export type PaletteCategory = "threads" | "settings" | "actions";
type FilterTab = "all" | "threads" | "messages" | "settings" | "actions";

export interface PaletteAction {
  id: string;
  title: string;
  hint: string;
  category: PaletteCategory;
  subtitle?: string;
  keywords?: string;
  badge?: string;
  pinned?: boolean;
  archived?: boolean;
  status?: string;
  isActiveThread?: boolean;
  run: () => void;
}

interface CommandPaletteProps {
  actions: PaletteAction[];
  activeThreadId: string | null;
  activeThreadTitle?: string;
  onJumpToSessionMatch: (match: SessionSearchMatch) => void;
  onClose: () => void;
}

type FlatRow =
  | { kind: "action"; key: string; group: PaletteCategory; action: PaletteAction }
  | { kind: "session_match"; key: string; group: "messages"; match: SessionSearchMatch };

const FILTER_TABS: Array<{ id: FilterTab; label: string }> = [
  { id: "all", label: "All" },
  { id: "threads", label: "Threads" },
  { id: "messages", label: "Inside sessions" },
  { id: "settings", label: "Settings" },
  { id: "actions", label: "Actions" },
];

function highlightTerms(text: string, query: string) {
  const terms = query
    .trim()
    .split(/\s+/)
    .filter((t) => t.length >= 2)
    .slice(0, 6);
  if (!terms.length || !text) return text;
  const escaped = terms.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  const re = new RegExp(`(${escaped.join("|")})`, "ig");
  const parts = text.split(re);
  return parts.map((part, i) =>
    i % 2 === 1 ? (
      <mark key={i} className="cmdk-hl">
        {part}
      </mark>
    ) : (
      part
    ),
  );
}

function matchBadgeLabel(m: SessionSearchMatch): string {
  if (m.match_field === "attachment") return "File";
  if (m.role === "user") return "You";
  if (m.role === "tool") {
    return m.match_field === "command" ? "Cmd" : "Out";
  }
  return m.turn ? `T${m.turn}` : "Reply";
}

export function CommandPalette({
  actions,
  activeThreadId,
  activeThreadTitle,
  onJumpToSessionMatch,
  onClose,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<FilterTab>("all");
  const [onlyCurrentSession, setOnlyCurrentSession] = useState(false);
  const [activeIdx, setActiveIdx] = useState(0);
  const [sessionMatches, setSessionMatches] = useState<SessionSearchMatch[]>([]);
  const [searchingSessions, setSearchingSessions] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const q = query.trim().toLowerCase();
  const qTerms = useMemo(() => q.split(/\s+/).filter(Boolean), [q]);

  // Debounced full-text search across session histories (or scoped to current session)
  useEffect(() => {
    const trimmed = query.trim();
    if (trimmed.length < 2) {
      setSessionMatches([]);
      setSearchingSessions(false);
      return;
    }
    let cancelled = false;
    setSearchingSessions(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.searchSessions(trimmed, {
          threadId: onlyCurrentSession && activeThreadId ? activeThreadId : undefined,
          activeThreadId: activeThreadId || undefined,
          limit: tab === "messages" ? 50 : 18,
        });
        if (!cancelled) {
          setSessionMatches(res.matches || []);
        }
      } catch {
        if (!cancelled) setSessionMatches([]);
      } finally {
        if (!cancelled) setSearchingSessions(false);
      }
    }, 100);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [query, onlyCurrentSession, activeThreadId, tab]);

  const matchedActions = useMemo(() => {
    const byCat: Record<PaletteCategory, PaletteAction[]> = {
      threads: [],
      settings: [],
      actions: [],
    };
    for (const a of actions) {
      if (qTerms.length > 0) {
        const hay = `${a.title} ${a.hint} ${a.subtitle || ""} ${a.keywords || ""}`.toLowerCase();
        if (!qTerms.every((t) => hay.includes(t))) continue;
      }
      byCat[a.category].push(a);
    }
    return byCat;
  }, [actions, qTerms]);

  const sections = useMemo(() => {
    const out: Array<{
      id: string;
      label: string;
      totalCount: number;
      rows: FlatRow[];
    }> = [];

    const wantThreads = tab === "all" || tab === "threads";
    const wantMessages = tab === "all" || tab === "messages";
    const wantSettings = tab === "all" || tab === "settings";
    const wantActions = tab === "all" || tab === "actions";

    if (wantThreads && matchedActions.threads.length > 0) {
      const cap = tab === "all" && !q ? 6 : 40;
      out.push({
        id: "threads",
        label: "Threads & Sessions",
        totalCount: matchedActions.threads.length,
        rows: matchedActions.threads.slice(0, cap).map((a) => ({
          kind: "action",
          key: `act:${a.id}`,
          group: "threads",
          action: a,
        })),
      });
    }

    if (wantMessages && q.length >= 2 && sessionMatches.length > 0) {
      const cap = tab === "all" ? 10 : 50;
      out.push({
        id: "messages",
        label:
          onlyCurrentSession && activeThreadTitle
            ? `Inside “${activeThreadTitle}”`
            : "Inside Sessions",
        totalCount: sessionMatches.length,
        rows: sessionMatches.slice(0, cap).map((m) => ({
          kind: "session_match",
          key: `hit:${m.thread_id}:${m.history_index}:${m.match_field}`,
          group: "messages",
          match: m,
        })),
      });
    }

    if (wantSettings && matchedActions.settings.length > 0) {
      out.push({
        id: "settings",
        label: "Settings",
        totalCount: matchedActions.settings.length,
        rows: matchedActions.settings.map((a) => ({
          kind: "action",
          key: `act:${a.id}`,
          group: "settings",
          action: a,
        })),
      });
    }

    if (wantActions && matchedActions.actions.length > 0) {
      out.push({
        id: "actions",
        label: "Workspace & Panels",
        totalCount: matchedActions.actions.length,
        rows: matchedActions.actions.map((a) => ({
          kind: "action",
          key: `act:${a.id}`,
          group: "actions",
          action: a,
        })),
      });
    }

    return out;
  }, [tab, q, matchedActions, sessionMatches, onlyCurrentSession, activeThreadTitle]);

  const flatRows = useMemo(() => sections.flatMap((s) => s.rows), [sections]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query, tab, onlyCurrentSession]);

  useEffect(() => {
    if (activeIdx >= flatRows.length && flatRows.length > 0) {
      setActiveIdx(flatRows.length - 1);
    }
  }, [flatRows.length, activeIdx]);

  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-cmdk-idx="${activeIdx}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [activeIdx]);

  function runRow(row: FlatRow | undefined) {
    if (!row) return;
    if (row.kind === "action") {
      row.action.run();
    } else {
      onJumpToSessionMatch(row.match);
    }
    onClose();
  }

  function handleKeyDown(e: React.KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (flatRows.length > 0) setActiveIdx((i) => (i + 1) % flatRows.length);
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      if (flatRows.length > 0) setActiveIdx((i) => (i - 1 + flatRows.length) % flatRows.length);
      return;
    }
    if (e.key === "Tab") {
      e.preventDefault();
      const idx = FILTER_TABS.findIndex((t) => t.id === tab);
      const next = (idx + (e.shiftKey ? -1 : 1) + FILTER_TABS.length) % FILTER_TABS.length;
      setTab(FILTER_TABS[next].id);
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      runRow(flatRows[activeIdx] || flatRows[0]);
    }
  }

  const countsByTab: Record<FilterTab, number | null> = {
    all:
      matchedActions.threads.length +
      matchedActions.settings.length +
      matchedActions.actions.length +
      (q.length >= 2 ? sessionMatches.length : 0),
    threads: matchedActions.threads.length,
    messages: q.length >= 2 ? sessionMatches.length : null,
    settings: matchedActions.settings.length,
    actions: matchedActions.actions.length,
  };

  let runningRowIdx = 0;

  return (
    <div className="modal-backdrop cmdk-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-card cmdk-card" onKeyDown={handleKeyDown}>
        {/* Search bar */}
        <div className="cmdk-head">
          <Search size={18} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
          <input
            ref={inputRef}
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search threads, inside sessions, settings, or commands…"
            className="cmdk-input"
          />
          {query && (
            <button
              type="button"
              className="cmdk-clear"
              onClick={() => {
                setQuery("");
                inputRef.current?.focus();
              }}
            >
              Clear
            </button>
          )}
          <span className="kbd">ESC</span>
        </div>

        {/* Cluster filter bar */}
        <div className="cmdk-tabs">
          <div className="cmdk-tabs-left">
            {FILTER_TABS.map((t) => {
              const cnt = countsByTab[t.id];
              return (
                <button
                  key={t.id}
                  type="button"
                  className={`cmdk-tab ${tab === t.id ? "is-active" : ""}`}
                  onClick={() => {
                    setTab(t.id);
                    inputRef.current?.focus();
                  }}
                >
                  <span>{t.label}</span>
                  {cnt !== null && <span className="cmdk-tab-cnt">{cnt}</span>}
                </button>
              );
            })}
          </div>
          {activeThreadId && (
            <button
              type="button"
              className={`cmdk-scope-btn ${onlyCurrentSession ? "is-active" : ""}`}
              onClick={() => {
                setOnlyCurrentSession((v) => !v);
                if (!onlyCurrentSession && tab !== "messages" && tab !== "all") {
                  setTab("messages");
                }
                inputRef.current?.focus();
              }}
              title="Restrict full-text session search to the currently open thread"
            >
              This session only
            </button>
          )}
        </div>

        {/* Clustered Results */}
        <div ref={listRef} className="cmdk-body">
          {tab === "messages" && q.length < 2 ? (
            <div className="cmdk-empty">
              <MessageSquare size={20} style={{ color: "var(--ink-soft)" }} />
              <div>Type at least 2 characters to search messages, replies, tool commands, and outputs inside sessions.</div>
            </div>
          ) : sections.length === 0 ? (
            <div className="cmdk-empty">
              {searchingSessions ? (
                <div>Searching across sessions…</div>
              ) : (
                <div>No results for “{query.trim()}”. Try another keyword or switch tabs.</div>
              )}
            </div>
          ) : (
            sections.map((sec) => (
              <div key={sec.id} className="cmdk-group">
                <div className="cmdk-group-head">
                  <span>{sec.label}</span>
                  <span className="cmdk-group-meta">
                    {sec.id === "messages" && searchingSessions
                      ? "Searching…"
                      : sec.totalCount > sec.rows.length
                        ? `${sec.rows.length} of ${sec.totalCount}`
                        : `${sec.totalCount}`}
                  </span>
                </div>

                {sec.rows.map((row) => {
                  const idx = runningRowIdx++;
                  const isActive = idx === activeIdx;

                  if (row.kind === "action") {
                    const a = row.action;
                    return (
                      <button
                        key={row.key}
                        type="button"
                        data-cmdk-idx={idx}
                        className={`cmdk-row ${isActive ? "is-active" : ""}`}
                        onMouseEnter={() => setActiveIdx(idx)}
                        onClick={() => runRow(row)}
                      >
                        <div className="cmdk-row-main">
                          <span className="cmdk-row-icon">
                            {a.category === "threads" ? (
                              a.pinned ? (
                                <Pin size={14} />
                              ) : a.archived ? (
                                <Archive size={14} />
                              ) : (
                                <MessageSquare size={14} />
                              )
                            ) : a.category === "settings" ? (
                              <Sliders size={14} />
                            ) : (
                              <Command size={14} />
                            )}
                          </span>
                          <div className="cmdk-row-text">
                            <div className="cmdk-row-title">
                              <span>{highlightTerms(a.title, query)}</span>
                              {a.isActiveThread && <span className="cmdk-pill is-pine">Current</span>}
                              {a.archived && <span className="cmdk-pill">Archived</span>}
                              {a.status === "running" && <span className="cmdk-pill is-pine">Running</span>}
                            </div>
                            {a.subtitle && (
                              <div className="cmdk-row-sub">{highlightTerms(a.subtitle, query)}</div>
                            )}
                          </div>
                        </div>
                        <span className="kbd">{a.hint}</span>
                      </button>
                    );
                  }

                  const m = row.match;
                  const isCurrent = Boolean(activeThreadId && m.thread_id === activeThreadId);
                  return (
                    <button
                      key={row.key}
                      type="button"
                      data-cmdk-idx={idx}
                      className={`cmdk-row cmdk-row-hit ${isActive ? "is-active" : ""}`}
                      onMouseEnter={() => setActiveIdx(idx)}
                      onClick={() => runRow(row)}
                    >
                      <div className="cmdk-row-main">
                        <span className="cmdk-row-icon">
                          {m.match_field === "attachment" ? (
                            <Paperclip size={14} />
                          ) : m.role === "tool" ? (
                            <Terminal size={14} />
                          ) : (
                            <MessageSquare size={14} />
                          )}
                        </span>
                        <div className="cmdk-row-text">
                          <div className="cmdk-row-title">
                            <span className="cmdk-pill is-role">{matchBadgeLabel(m)}</span>
                            <span className="cmdk-hit-thread">{m.thread_title}</span>
                            {isCurrent && <span className="cmdk-pill is-pine">Current</span>}
                            {m.archived && <span className="cmdk-pill">Archived</span>}
                          </div>
                          <div className="cmdk-snippet">{highlightTerms(m.snippet, query)}</div>
                        </div>
                      </div>
                      <span className="kbd">{m.project_name}</span>
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>

        {/* Footer legend */}
        <div className="cmdk-foot">
          <div className="cmdk-foot-hints">
            <span>
              <span className="kbd">↑↓</span> Navigate
            </span>
            <span>
              <CornerDownLeft size={11} style={{ verticalAlign: "-1px" }} /> Open
            </span>
            <span>
              <span className="kbd">Tab</span> Cluster
            </span>
            <span>
              <span className="kbd">⌘T</span> Threads
            </span>
          </div>
          {q.length < 2 ? (
            <span className="cmdk-foot-tip">Type 2+ chars to search inside every session</span>
          ) : (
            <span className="cmdk-foot-tip">
              {searchingSessions
                ? "Scanning sessions…"
                : `${sessionMatches.length} in-session ${sessionMatches.length === 1 ? "match" : "matches"}`}
            </span>
          )}
        </div>
      </div>
    </div>
  );
}
