import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, Search, X } from "lucide-react";
import type { HistoryItem } from "../lib/types";

type TurnFilter = "all" | "replies" | "errors" | "deep";

interface TurnEntry {
  turn: number;
  title: string;
  userPrompt: string;
  commands: string;
  replyText: string;
  toolOutput: string;
  thinkingLevel: string;
  costUsd?: number;
  hasReply: boolean;
  hasError: boolean;
  isDeep: boolean;
}

interface ScoredTurn {
  entry: TurnEntry;
  score: number;
  snippet: string;
  snippetSource: string;
}

interface TurnPickerProps {
  turns: number;
  history: HistoryItem[];
  selectedTurn: number | null;
  onSelectTurn: (turn: number) => void;
  openSignal?: number;
  onOpenSignalConsumed?: () => void;
}

function fuzzyScore(needle: string, haystack: string): number {
  if (!needle || !haystack) return 0;
  const n = needle.toLowerCase();
  const h = haystack.toLowerCase();
  const exactIdx = h.indexOf(n);
  if (exactIdx !== -1) {
    // Stronger bonus for exact word/start match
    const boundary = exactIdx === 0 || /[\s/._-]/.test(h[exactIdx - 1]);
    return 60 + (boundary ? 18 : 0) - Math.min(exactIdx, 40) * 0.25;
  }
  // Subsequence fuzzy match (e.g., "evalout" -> "evaluate_outbound_email")
  let ni = 0;
  let score = 0;
  let streak = 0;
  for (let hi = 0; hi < h.length && ni < n.length; hi++) {
    if (h[hi] === n[ni]) {
      streak += 1;
      const boundary = hi === 0 || /[\s/._-]/.test(h[hi - 1]);
      score += 4 + streak * 3 + (boundary ? 6 : 0);
      ni += 1;
    } else {
      streak = 0;
    }
  }
  if (ni < n.length) return 0;
  // Penalize very sparse matches
  return Math.max(1, score - Math.min(20, (h.length - n.length) * 0.04));
}

function extractSnippet(text: string, query: string): string {
  const clean = text.replace(/\s+/g, " ").trim();
  if (!clean) return "";
  const idx = clean.toLowerCase().indexOf(query.toLowerCase());
  if (idx === -1) return clean.slice(0, 78);
  const start = Math.max(0, idx - 24);
  const end = Math.min(clean.length, idx + query.length + 46);
  return `${start > 0 ? "…" : ""}${clean.slice(start, end)}${end < clean.length ? "…" : ""}`;
}

function buildTurnEntries(turns: number, history: HistoryItem[]): TurnEntry[] {
  const byTurn = new Map<number, TurnEntry>();
  let currentPrompt = "";

  for (const item of history || []) {
    if (item.kind === "user") {
      currentPrompt = (item.text || "").trim();
      continue;
    }
    if (item.kind !== "turn" || !item.turn) continue;
    const tools = item.tools || [];
    const firstTool = tools[0];
    const replyClean = (item.text || "").replace(/[#*_`>\n]+/g, " ").replace(/\s+/g, " ").trim();
    const titleRaw =
      firstTool?.summary ||
      (replyClean ? replyClean : "") ||
      (firstTool?.cmd ? firstTool.cmd.replace(/\s+/g, " ") : "");
    const title = titleRaw || `Turn ${item.turn}`;
    const commands = tools.map((t) => [t.summary || "", t.cmd || ""].join(" ")).join("\n");
    const toolOutput = tools.map((t) => (t.output || "").slice(0, 1200)).join("\n");
    const hasError =
      tools.some((t) => t.exit !== 0) ||
      Boolean(item.meter && item.meter.includes("error")) ||
      replyClean.startsWith("Error:");
    const lvl = (item.thinking_level || "").toLowerCase();

    byTurn.set(item.turn, {
      turn: item.turn,
      title,
      userPrompt: currentPrompt,
      commands,
      replyText: replyClean,
      toolOutput,
      thinkingLevel: lvl,
      costUsd: item.cost_usd,
      hasReply: Boolean(replyClean && !replyClean.startsWith("Error:")),
      hasError,
      isDeep: lvl === "medium" || lvl === "high" || lvl === "xhigh",
    });
  }

  const out: TurnEntry[] = [];
  for (let t = turns; t >= 1; t--) {
    out.push(
      byTurn.get(t) || {
        turn: t,
        title: `Turn ${t}`,
        userPrompt: "",
        commands: "",
        replyText: "",
        toolOutput: "",
        thinkingLevel: "",
        hasReply: false,
        hasError: false,
        isDeep: false,
      }
    );
  }
  return out;
}

export const TurnPicker = memo(function TurnPicker({
  turns,
  history,
  selectedTurn,
  onSelectTurn,
  openSignal,
  onOpenSignalConsumed,
}: TurnPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<TurnFilter>("all");
  const [activeIdx, setActiveIdx] = useState(0);
  const [menuPos, setMenuPos] = useState<{ top: number; left: number; width: number } | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const entries = useMemo(() => (open ? buildTurnEntries(turns, history) : []), [open, turns, history]);

  const counts = useMemo(
    () =>
      open
        ? {
            all: entries.length,
            replies: entries.filter((e) => e.hasReply).length,
            errors: entries.filter((e) => e.hasError).length,
            deep: entries.filter((e) => e.isDeep).length,
          }
        : { all: 0, replies: 0, errors: 0, deep: 0 },
    [open, entries]
  );

  const results: ScoredTurn[] = useMemo(() => {
    if (!open) return [];
    const filtered = entries.filter((e) => {
      if (filter === "replies") return e.hasReply;
      if (filter === "errors") return e.hasError;
      if (filter === "deep") return e.isDeep;
      return true;
    });

    const rawQ = query.trim();
    if (!rawQ) {
      return filtered.map((entry) => ({ entry, score: 0, snippet: "", snippetSource: "" }));
    }

    const tokens = rawQ.split(/\s+/).filter(Boolean);
    const scored: ScoredTurn[] = [];

    for (const entry of filtered) {
      let total = 0;
      let bestSnippet = "";
      let bestSource = "";
      let bestFieldWeight = 0;
      let allMatched = true;

      for (const tok of tokens) {
        const numMatch = tok.match(/^t?(\d+)$/i);
        const turnNumScore =
          numMatch && Number(numMatch[1]) === entry.turn
            ? 140
            : `t${entry.turn}`.includes(tok.toLowerCase())
              ? 45
              : 0;

        const titleScore = fuzzyScore(tok, entry.title) * 1.4;
        const promptScore = fuzzyScore(tok, entry.userPrompt) * 1.1;
        const cmdScore = fuzzyScore(tok, entry.commands) * 1.05;
        const replyScore = fuzzyScore(tok, entry.replyText) * 0.95;
        const lvlScore = entry.thinkingLevel && entry.thinkingLevel.includes(tok.toLowerCase()) ? 50 : 0;
        const outScore =
          entry.toolOutput && entry.toolOutput.toLowerCase().includes(tok.toLowerCase()) ? 24 : 0;

        const best = Math.max(turnNumScore, titleScore, promptScore, cmdScore, replyScore, lvlScore, outScore);
        if (best <= 0) {
          allMatched = false;
          break;
        }
        total += best;

        if (titleScore < best && best > bestFieldWeight) {
          bestFieldWeight = best;
          if (promptScore === best) {
            bestSource = "prompt";
            bestSnippet = extractSnippet(entry.userPrompt, tok);
          } else if (cmdScore === best) {
            bestSource = "cmd";
            bestSnippet = extractSnippet(entry.commands, tok);
          } else if (replyScore === best) {
            bestSource = "reply";
            bestSnippet = extractSnippet(entry.replyText, tok);
          } else if (outScore === best) {
            bestSource = "output";
            bestSnippet = extractSnippet(entry.toolOutput, tok);
          }
        }
      }

      if (allMatched) {
        scored.push({ entry, score: total, snippet: bestSnippet, snippetSource: bestSource });
      }
    }

    scored.sort((a, b) => b.score - a.score || b.entry.turn - a.entry.turn);
    return scored;
  }, [open, entries, filter, query]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query, filter, open]);

  useEffect(() => {
    if (openSignal && openSignal > 0) {
      setOpen(true);
      onOpenSignalConsumed?.();
    }
  }, [openSignal, onOpenSignalConsumed]);

  useLayoutEffect(() => {
    if (!open) {
      setMenuPos(null);
      return;
    }
    const updatePos = () => {
      const btn = triggerRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      const width = Math.min(440, window.innerWidth - 24);
      const left = Math.max(12, Math.min(rect.left, window.innerWidth - width - 12));
      const top = Math.min(rect.bottom + 6, Math.max(12, window.innerHeight - 280));
      setMenuPos({ top, left, width });
    };
    updatePos();
    window.addEventListener("resize", updatePos);
    window.addEventListener("scroll", updatePos, true);
    return () => {
      window.removeEventListener("resize", updatePos);
      window.removeEventListener("scroll", updatePos, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    requestAnimationFrame(() => inputRef.current?.focus());
    const onDocClick = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        rootRef.current &&
        !rootRef.current.contains(target) &&
        (!menuRef.current || !menuRef.current.contains(target))
      ) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDocClick);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocClick);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  // Global ⌘G shortcut to search turns quickly
  useEffect(() => {
    const onShortcut = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "g" && !e.shiftKey) {
        e.preventDefault();
        setOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", onShortcut);
    return () => window.removeEventListener("keydown", onShortcut);
  }, []);

  const currentTurn = selectedTurn && selectedTurn <= turns ? selectedTurn : turns;
  const triggerLabel =
    selectedTurn && selectedTurn !== turns
      ? `T${selectedTurn} / ${turns}`
      : `${turns} ${turns === 1 ? "turn" : "turns"}`;

  function pick(turn: number) {
    onSelectTurn(turn);
    setOpen(false);
  }

  return (
    <div className="turn-picker" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`flat-select-trigger ${open ? "is-open" : ""}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        title="Search & jump to any turn (⌘G)"
        onClick={() => setOpen((v) => !v)}
      >
        <span className="flat-select-label">{triggerLabel}</span>
        <ChevronDown
          size={14}
          style={{
            flexShrink: 0,
            color: "var(--ink-muted)",
            transform: open ? "rotate(180deg)" : "none",
            transition: "transform 0.14s ease",
          }}
        />
      </button>

      {open &&
        menuPos &&
        createPortal(
          <div
            ref={menuRef}
            className="turn-menu is-portal"
            role="dialog"
            aria-label="Search turns"
            style={{ top: menuPos.top, left: menuPos.left, width: menuPos.width }}
          >
          <div className="turn-search-row">
            <Search size={14} style={{ color: "var(--ink-soft)", flexShrink: 0 }} />
            <input
              ref={inputRef}
              className="turn-search-input"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search turns, files, commands, prompts… (⌘G)"
              onKeyDown={(e) => {
                if (e.key === "ArrowDown") {
                  e.preventDefault();
                  setActiveIdx((i) => Math.min(results.length - 1, i + 1));
                } else if (e.key === "ArrowUp") {
                  e.preventDefault();
                  setActiveIdx((i) => Math.max(0, i - 1));
                } else if (e.key === "Enter" && results[activeIdx]) {
                  e.preventDefault();
                  pick(results[activeIdx].entry.turn);
                }
              }}
            />
            {query && (
              <button
                type="button"
                className="turn-clear-btn"
                onClick={() => {
                  setQuery("");
                  inputRef.current?.focus();
                }}
                title="Clear search"
              >
                <X size={13} />
              </button>
            )}
          </div>

          <div className="turn-filter-bar">
            {(
              [
                ["all", `All (${counts.all})`],
                ["replies", `Replies (${counts.replies})`],
                ["errors", `Errors (${counts.errors})`],
                ["deep", `Deep (${counts.deep})`],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                className={`turn-filter-tab ${filter === key ? "is-active" : ""}`}
                onClick={() => setFilter(key)}
              >
                {label}
              </button>
            ))}
          </div>

          <div className="turn-list" role="listbox">
            {results.length === 0 ? (
              <div className="turn-empty">No turns match “{query || filter}”.</div>
            ) : (
              results.map(({ entry, snippet, snippetSource }, idx) => {
                const isSel = entry.turn === currentTurn;
                const isActive = idx === activeIdx;
                return (
                  <button
                    key={entry.turn}
                    type="button"
                    role="option"
                    aria-selected={isSel}
                    className={`turn-row ${isSel ? "is-selected" : ""} ${isActive ? "is-focused" : ""}`}
                    onMouseEnter={() => setActiveIdx(idx)}
                    onClick={() => pick(entry.turn)}
                  >
                    <div className="turn-row-top">
                      <span className="turn-row-left">
                        <span className="flat-select-check">
                          {isSel ? <Check size={13} strokeWidth={2.3} /> : null}
                        </span>
                        <span className="turn-row-num">T{entry.turn}</span>
                        <span className="turn-row-title">{entry.title}</span>
                      </span>
                      <span className="turn-row-meta">
                        {entry.hasError && <span className="turn-err-dot" title="Command exited non-zero" />}
                        {entry.thinkingLevel ? `${entry.thinkingLevel}` : ""}
                        {entry.thinkingLevel && typeof entry.costUsd === "number" ? " · " : ""}
                        {typeof entry.costUsd === "number" ? `$${entry.costUsd.toFixed(3)}` : ""}
                      </span>
                    </div>
                    {snippet && (
                      <div className="turn-row-snippet">
                        <span className="turn-snippet-tag">{snippetSource}:</span> {snippet}
                      </div>
                    )}
                  </button>
                );
              })
            )}
          </div>
        </div>,
          document.body
        )}
    </div>
  );
});
