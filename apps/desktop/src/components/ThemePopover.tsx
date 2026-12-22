import { useEffect, useRef, useState } from "react";
import { Check, Palette, SlidersHorizontal } from "lucide-react";
import type { CustomTheme } from "../lib/types";
import { BUILTIN_THEMES, getAllThemes, resolveActiveTheme } from "../lib/themes";

interface ThemePopoverProps {
  activeThemeId: string;
  customThemes: CustomTheme[];
  onSelectTheme: (id: string) => void;
  onQuickFlipMode: () => void;
  onOpenThemeStudio: () => void;
}

export function ThemePopover({
  activeThemeId,
  customThemes,
  onSelectTheme,
  onQuickFlipMode,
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
        <div className="theme-popover" role="menu" aria-label="Theme Switcher">
          <div className="theme-popover-head">
            <span className="theme-popover-kicker">Theme</span>
            <button
              type="button"
              className="theme-popover-flip"
              onClick={() => {
                onQuickFlipMode();
                setOpen(false);
              }}
              title="Quick flip between light & dark"
            >
              {active.mode === "dark" ? "◐ Light" : "◐ Dark"}
            </button>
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
                onOpenThemeStudio();
              }}
            >
              <span>Customize &amp; Create Theme…</span>
              <SlidersHorizontal size={13} />
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
