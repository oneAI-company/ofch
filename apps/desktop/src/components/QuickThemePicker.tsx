import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Monitor, Moon, Palette, RotateCcw, Search, ShieldAlert, Sun } from "lucide-react";
import { applyThemeToDocument, getAllThemes } from "../lib/themes";
import type { AppearanceMode, CustomTheme } from "../lib/types";

interface QuickThemePickerProps {
  activeTheme: CustomTheme;
  appearanceMode: AppearanceMode;
  customThemes: CustomTheme[];
  onSelectTheme: (theme: CustomTheme) => void;
  onChangeAppearance: (mode: AppearanceMode) => void;
  onClearActiveCss?: () => void;
  onResetDefaults: () => void;
  onOpenStudio: () => void;
  onClose: () => void;
}

export function QuickThemePicker({
  activeTheme,
  appearanceMode,
  customThemes,
  onSelectTheme,
  onChangeAppearance,
  onClearActiveCss,
  onResetDefaults,
  onOpenStudio,
  onClose,
}: QuickThemePickerProps) {
  const [query, setQuery] = useState("");
  const all = useMemo(() => getAllThemes(customThemes), [customThemes]);
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter(
      (t) =>
        t.name.toLowerCase().includes(q) ||
        t.id.toLowerCase().includes(q) ||
        t.mode.includes(q) ||
        (t.description || "").toLowerCase().includes(q) ||
        (t.collection || "").toLowerCase().includes(q),
    );
  }, [all, query]);

  const initialIdx = Math.max(
    0,
    filtered.findIndex((t) => t.id === activeTheme.id),
  );
  const [idx, setIdx] = useState(initialIdx);
  const inputRef = useRef<HTMLInputElement>(null);
  const committedRef = useRef(false);
  const originalThemeRef = useRef(activeTheme);

  useEffect(() => {
    inputRef.current?.focus();
    return () => {
      if (!committedRef.current) {
        applyThemeToDocument(originalThemeRef.current, false);
      }
    };
  }, []);

  useEffect(() => {
    if (idx >= filtered.length) setIdx(0);
  }, [filtered.length, idx]);

  // Live preview highlighted theme!
  useEffect(() => {
    const t = filtered[idx];
    if (t) applyThemeToDocument(t, false);
  }, [filtered, idx]);

  function commit(theme: CustomTheme) {
    committedRef.current = true;
    onSelectTheme(theme);
    onClose();
  }

  return (
    <div
      className="modal-backdrop cmdk-backdrop"
      role="dialog"
      aria-label="Quick Theme Picker"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="quick-theme-modal">
        <div className="quick-theme-head">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Palette size={15} style={{ color: "var(--accent-pine)" }} />
            <span style={{ fontWeight: 600, fontSize: 14 }}>Quick Theme Picker</span>
          </div>
          <div className="density-seg" role="radiogroup" aria-label="Appearance mode">
            {(
              [
                ["system", "System", Monitor],
                ["light", "Light", Sun],
                ["dark", "Dark", Moon],
              ] as const
            ).map(([mode, label, Icon]) => (
              <button
                key={mode}
                type="button"
                role="radio"
                aria-checked={appearanceMode === mode}
                className={`density-seg-btn ${appearanceMode === mode ? "is-active" : ""}`}
                onClick={() => {
                  committedRef.current = true;
                  onChangeAppearance(mode);
                }}
              >
                <Icon size={11} />
                <span>{label}</span>
              </button>
            ))}
          </div>
        </div>

        <div className="quick-theme-search">
          <Search size={14} style={{ color: "var(--ink-soft)" }} />
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setIdx(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                onClose();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setIdx((v) => (filtered.length ? (v + 1) % filtered.length : 0));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setIdx((v) => (filtered.length ? (v - 1 + filtered.length) % filtered.length : 0));
              } else if (e.key === "Enter") {
                e.preventDefault();
                if (filtered[idx]) commit(filtered[idx]);
              }
            }}
            placeholder="Filter themes (↑↓ live preview, Enter to apply, Esc to revert)…"
          />
        </div>

        <div className="quick-theme-list">
          {filtered.map((t, i) => {
            const isSelected = i === idx;
            const isActive = t.id === originalThemeRef.current.id;
            return (
              <button
                key={t.id}
                type="button"
                className={`quick-theme-row ${isSelected ? "is-selected" : ""}`}
                onMouseEnter={() => setIdx(i)}
                onClick={() => commit(t)}
              >
                <span className="theme-popover-left">
                  <span className="theme-dots" aria-hidden="true">
                    <span className="theme-dot" style={{ background: t.tokens.bg_page }} />
                    <span className="theme-dot" style={{ background: t.tokens.ink_primary }} />
                    <span className="theme-dot" style={{ background: t.tokens.accent_pine }} />
                  </span>
                  <span style={{ fontWeight: isActive ? 600 : 500 }}>{t.name}</span>
                  {t.css && <span className="theme-file-badge">CSS</span>}
                  {t.syntax && <span className="theme-file-badge">Syntax</span>}
                </span>
                <span className="theme-popover-meta">
                  {isActive ? <Check size={13} style={{ color: "var(--accent-pine)" }} /> : t.mode}
                </span>
              </button>
            );
          })}
          {filtered.length === 0 && (
            <div style={{ padding: "16px 12px", fontSize: 13, color: "var(--ink-muted)", textAlign: "center" }}>
              No matching themes
            </div>
          )}
        </div>

        <div className="quick-theme-foot">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            {originalThemeRef.current.css && onClearActiveCss && (
              <button
                type="button"
                className="ghost-btn"
                style={{ height: 26, fontSize: 12, color: "var(--accent-error)", borderBottomColor: "var(--accent-error)" }}
                onClick={() => {
                  committedRef.current = true;
                  onClearActiveCss();
                  onClose();
                }}
              >
                <ShieldAlert size={12} />
                Strip Custom CSS
              </button>
            )}
            <button
              type="button"
              className="ghost-btn"
              style={{ height: 26, fontSize: 12 }}
              onClick={() => {
                committedRef.current = true;
                onResetDefaults();
                onClose();
              }}
              title="Reset theme, fonts, density, width, and sidebar rows to OFCH defaults"
            >
              <RotateCcw size={11} />
              Reset to Default
            </button>
          </div>
          <button
            type="button"
            className="ghost-btn"
            style={{ height: 26, fontSize: 12 }}
            onClick={() => {
              onClose();
              onOpenStudio();
            }}
          >
            Open Theme Studio →
          </button>
        </div>
      </div>
    </div>
  );
}
