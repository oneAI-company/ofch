import { useEffect, useRef, useState } from "react";
import { Check, Monitor, Moon, Palette, RotateCcw, SlidersHorizontal, Sun } from "lucide-react";
import type { AppearanceMode, CustomTheme } from "../lib/types";
import { BUILTIN_THEMES, getAllThemes, resolveActiveTheme } from "../lib/themes";

interface ThemePopoverProps {
  activeThemeId: string;
  appearanceMode: AppearanceMode;
  customThemes: CustomTheme[];
  isModified?: boolean;
  onSelectTheme: (id: string) => void;
  onChangeAppearance: (mode: AppearanceMode) => void;
  onOpenQuickPicker: () => void;
  onResetDefaults: () => void;
  onOpenThemeStudio: () => void;
}

export function ThemePopover({
  activeThemeId,
  appearanceMode,
  customThemes,
  isModified = false,
  onSelectTheme,
  onChangeAppearance,
  onOpenQuickPicker,
  onResetDefaults,
  onOpenThemeStudio,
}: ThemePopoverProps) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const active = resolveActiveTheme(activeThemeId, customThemes);
  const all = getAllThemes(customThemes);
  const signatureThemes = BUILTIN_THEMES.filter((t) => t.signature);
  const customList = all.filter((t) => !t.builtin);
  const famousAndCurated = BUILTIN_THEMES.filter((t) => !t.signature);

  const renderRow = (theme: CustomTheme) => {
    const isActive = active.id === theme.id;
    return (
      <button
        key={theme.id}
        type="button"
        className={`theme-popover-item ${isActive ? "is-active" : ""}`}
        onClick={() => {
          onSelectTheme(theme.id);
          setOpen(false);
        }}
      >
        <span className="theme-popover-left">
          <span className="theme-dots" aria-hidden="true">
            <span className="theme-dot" style={{ background: theme.tokens.bg_page }} />
            <span className="theme-dot" style={{ background: theme.tokens.ink_primary }} />
            <span className="theme-dot" style={{ background: theme.tokens.accent_pine }} />
          </span>
          <span className="theme-popover-name">{theme.name}</span>
        </span>
        <span className="theme-popover-meta">
          {isActive ? <Check size={13} style={{ color: "var(--accent-pine)" }} /> : theme.mode}
        </span>
      </button>
    );
  };

  return (
    <div className="theme-trigger-wrap" ref={wrapRef}>
      <button
        type="button"
        className={`tb-btn ${open ? "is-active" : ""}`}
        onClick={() => setOpen((v) => !v)}
        title={`Theme: ${active.name}`}
        aria-label={`Theme: ${active.name}`}
        aria-expanded={open}
      >
        <Palette size={15} />
      </button>

      {open && (
        <div className="theme-popover" data-slot="theme-popover" role="menu" aria-label="Theme Switcher">
          <div className="theme-popover-head">
            <span className="theme-popover-kicker">Appearance</span>
            <div style={{ display: "inline-flex", gap: 3 }}>
              {(
                [
                  ["system", "Auto", Monitor],
                  ["light", "Light", Sun],
                  ["dark", "Dark", Moon],
                ] as const
              ).map(([mode, label, Icon]) => (
                <button
                  key={mode}
                  type="button"
                  className={`theme-popover-flip ${appearanceMode === mode ? "is-active" : ""}`}
                  onClick={() => onChangeAppearance(mode)}
                  title={`Appearance: ${label}`}
                >
                  <Icon size={10} />
                  <span>{label}</span>
                </button>
              ))}
            </div>
          </div>

          <div className="theme-popover-list">
            <div className="theme-popover-group">OFCH Signature</div>
            {signatureThemes.map(renderRow)}

            {customList.length > 0 && (
              <>
                <div className="theme-popover-group">Your Custom Themes</div>
                {customList.map(renderRow)}
              </>
            )}

            <div className="theme-popover-group">Famous &amp; Curated</div>
            {famousAndCurated.map(renderRow)}
          </div>

          <div className="theme-popover-foot">
            <button
              type="button"
              className="theme-popover-manage"
              onClick={() => {
                setOpen(false);
                onOpenQuickPicker();
              }}
            >
              <span>Quick Live Picker…</span>
              <span className="kbd">⌘⌥A</span>
            </button>
            <button
              type="button"
              className="theme-popover-manage"
              onClick={() => {
                setOpen(false);
                onOpenThemeStudio();
              }}
            >
              <span>Theme Studio &amp; Open VSX…</span>
              <SlidersHorizontal size={13} />
            </button>
            {isModified && (
              <button
                type="button"
                className="theme-popover-manage"
                onClick={() => {
                  setOpen(false);
                  onResetDefaults();
                }}
                title="Reset theme, fonts, density, width & sidebar rows to OFCH defaults"
              >
                <span>Back to OFCH Default</span>
                <RotateCcw size={12} />
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
