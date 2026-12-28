import { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Code2,
  Copy,
  Download,
  FolderOpen,
  Monitor,
  Moon,
  PackagePlus,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  Sparkles,
  Store,
  Sun,
  Trash2,
  Upload,
} from "lucide-react";
import { api, nativeOpenThemesFolder } from "../lib/api";
import type {
  AppearanceMode,
  ChatWidth,
  CustomTheme,
  DeskSettings,
  DiffColorScheme,
  DiffLayout,
  MonoFontId,
  OpenVsxExtension,
  SidebarRowLayout,
  TerminalPosition,
  ThemeMode,
  ThemeTokens,
  UiDensity,
  UiFontId,
} from "../lib/types";
import {
  BUILTIN_THEMES,
  CHAT_WIDTH_OPTIONS,
  DENSITY_OPTIONS,
  MONO_FONT_OPTIONS,
  THEME_CSS_HOOKS,
  TOKEN_FIELDS,
  UI_FONT_OPTIONS,
  applyThemeToDocument,
  contrastRatio,
  exportThemeJson,
  getAllThemes,
  harmonizeTokensFromSeeds,
  looksLikeVsCodeTheme,
  makeCustomThemeId,
  normalizeHex,
  parseImportedThemeJson,
  resolveActiveTheme,
  sanitizeThemeCssClient,
  themeCssLoadsRemoteFiles,
} from "../lib/themes";
import { FlatSelect } from "./FlatSelect";
import { SidebarRowLayoutEditor } from "./SidebarRowLayoutEditor";

interface ThemeStudioProps {
  activeThemeId: string;
  appearanceMode: AppearanceMode;
  themeLightId: string;
  themeDarkId: string;
  customThemes: CustomTheme[];
  themesDir?: string;
  fontSans: UiFontId;
  fontMono: MonoFontId;
  fontComposer?: string;
  fontSizeUi?: number;
  fontSizeCode?: number;
  fontSizeComposer?: number;
  uiDensity: UiDensity;
  chatWidth?: ChatWidth;
  sidebarRowLayout?: SidebarRowLayout;
  sidebarWidth?: number;
  inspectorWidth?: number;
  terminalHeight?: number;
  terminalPosition?: TerminalPosition;
  diffLayout?: DiffLayout;
  diffColorScheme?: DiffColorScheme;
  diffIgnoreWhitespace?: boolean;
  diffDefaultExpanded?: boolean;
  autoOpenInspector?: boolean;
  onCommit: (patch: Partial<DeskSettings>) => Promise<void>;
  onResetDefaults: () => Promise<void>;
  onReloadFolder: () => Promise<void>;
  onNotify: (msg: string) => void;
}

const OPENVSX_SUGGESTIONS = ["Dracula", "Catppuccin", "Tokyo Night", "Nord", "Kanagawa", "Gruvbox", "Vesper", "Ayu"];

function contrastGrade(ratio: number): { label: string; warn: boolean } {
  if (ratio >= 7) return { label: "AAA", warn: false };
  if (ratio >= 4.5) return { label: "AA", warn: false };
  if (ratio >= 3) return { label: "AA Large", warn: true };
  return { label: "Low", warn: true };
}

function fmtDownloads(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(0)}k`;
  return String(n);
}

export function ThemeStudio({
  activeThemeId,
  appearanceMode,
  themeLightId,
  themeDarkId,
  customThemes,
  themesDir,
  fontSans,
  fontMono,
  fontComposer = "",
  fontSizeUi = 15,
  fontSizeCode = 13,
  fontSizeComposer = 15,
  uiDensity,
  chatWidth = "comfortable",
  sidebarRowLayout,
  sidebarWidth = 0,
  inspectorWidth = 0,
  terminalHeight = 0,
  terminalPosition = "bottom",
  diffLayout = "unified",
  diffColorScheme = "standard",
  diffIgnoreWhitespace = false,
  diffDefaultExpanded = true,
  autoOpenInspector = false,
  onCommit,
  onResetDefaults,
  onReloadFolder,
  onNotify,
}: ThemeStudioProps) {
  const [editing, setEditing] = useState<CustomTheme | null>(null);
  const [isCreatingNew, setIsCreatingNew] = useState(false);
  const [hexDrafts, setHexDrafts] = useState<Record<string, string>>({});
  const [savingTheme, setSavingTheme] = useState(false);
  const [reloadingFolder, setReloadingFolder] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const [importError, setImportError] = useState("");
  const [hooksOpen, setHooksOpen] = useState(false);

  // Open VSX Marketplace state
  const [vsxOpen, setVsxOpen] = useState(false);
  const [vsxQuery, setVsxQuery] = useState("");
  const [vsxSort, setVsxSort] = useState("downloadCount");
  const [vsxResults, setVsxResults] = useState<OpenVsxExtension[]>([]);
  const [vsxLoading, setVsxLoading] = useState(false);
  const [vsxError, setVsxError] = useState("");
  const [installingVsxId, setInstallingVsxId] = useState<string | null>(null);

  // Locally installed fonts (from native Rust OpenType scanner + optional browser queryLocalFonts)
  const [installedFonts, setInstalledFonts] = useState<string[]>([]);
  const [sansInput, setSansInput] = useState(fontSans);
  const [monoInput, setMonoInput] = useState(fontMono);
  const [compInput, setCompInput] = useState(fontComposer);

  const fileInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    setSansInput(fontSans);
  }, [fontSans]);
  useEffect(() => {
    setMonoInput(fontMono);
  }, [fontMono]);
  useEffect(() => {
    setCompInput(fontComposer);
  }, [fontComposer]);

  useEffect(() => {
    let cancelled = false;
    api
      .installedFonts()
      .then((res) => {
        if (!cancelled && Array.isArray(res.families)) {
          setInstalledFonts(res.families);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const allThemes = useMemo(() => getAllThemes(customThemes), [customThemes]);
  const activeTheme = useMemo(
    () => resolveActiveTheme(activeThemeId, customThemes),
    [activeThemeId, customThemes],
  );

  // Live-preview the theme being edited on the actual app canvas
  useEffect(() => {
    if (editing) {
      applyThemeToDocument(editing, false);
    } else {
      applyThemeToDocument(activeTheme, false);
    }
  }, [editing, activeTheme]);

  // Restore committed theme if component unmounts while editing
  const activeThemeRef = useRef(activeTheme);
  activeThemeRef.current = activeTheme;
  useEffect(() => {
    return () => {
      applyThemeToDocument(activeThemeRef.current, false);
    };
  }, []);

  async function runOpenVsxSearch(q: string, sort = vsxSort) {
    setVsxLoading(true);
    setVsxError("");
    try {
      const res = await api.searchOpenVsx(q, sort);
      setVsxResults(res.extensions || []);
    } catch (err) {
      setVsxError(err instanceof Error ? err.message : "Open VSX search failed");
      setVsxResults([]);
    } finally {
      setVsxLoading(false);
    }
  }

  useEffect(() => {
    if (!vsxOpen) return;
    const t = window.setTimeout(() => {
      void runOpenVsxSearch(vsxQuery, vsxSort);
    }, 260);
    return () => window.clearTimeout(t);
  }, [vsxOpen, vsxQuery, vsxSort]);

  function openEditorFor(theme: CustomTheme, createNew: boolean) {
    setIsCreatingNew(createNew);
    setEditing({
      id: theme.id,
      name: theme.name,
      mode: theme.mode,
      description: theme.description || "",
      css: theme.css || "",
      syntax: theme.syntax,
      collection: theme.collection,
      background_image: theme.background_image,
      tokens: { ...theme.tokens },
    });
    setHexDrafts({ ...theme.tokens });
    setImportOpen(false);
    setVsxOpen(false);
    setImportError("");
  }

  function startNewFrom(base: CustomTheme) {
    const existingIds = new Set(allThemes.map((t) => t.id));
    const suggestedName = base.builtin ? `${base.name} Custom` : `${base.name} Copy`;
    const newId = makeCustomThemeId(suggestedName, existingIds);
    openEditorFor(
      {
        id: newId,
        name: suggestedName,
        mode: base.mode,
        description: base.description ? `Based on ${base.name}` : "",
        css: base.css || "",
        syntax: base.syntax,
        tokens: { ...base.tokens },
      },
      true,
    );
  }

  function updateToken(key: keyof ThemeTokens, rawValue: string) {
    setHexDrafts((prev) => ({ ...prev, [key]: rawValue }));
    const valid = normalizeHex(rawValue);
    if (valid && editing) {
      setEditing({
        ...editing,
        tokens: { ...editing.tokens, [key]: valid },
      });
    }
  }

  function handleHarmonize() {
    if (!editing) return;
    const { mode, tokens } = harmonizeTokensFromSeeds(
      editing.tokens.bg_page,
      editing.tokens.ink_primary,
      editing.tokens.accent_pine,
      editing.tokens.accent_error,
    );
    setEditing({ ...editing, mode, tokens });
    setHexDrafts({ ...tokens });
    onNotify("Harmonized surfaces, inks & hairlines from Canvas, Ink & Accent");
  }

  async function handleSelectTheme(theme: CustomTheme) {
    setEditing(null);
    const patch: Partial<DeskSettings> = { theme: theme.id };
    if (theme.mode === "dark") {
      patch.theme_dark = theme.id;
      if (appearanceMode !== "system") patch.appearance_mode = "dark";
    } else {
      patch.theme_light = theme.id;
      if (appearanceMode !== "system") patch.appearance_mode = "light";
    }
    await onCommit(patch);
  }

  async function handlePinForMode(theme: CustomTheme, slot: ThemeMode) {
    const patch: Partial<DeskSettings> =
      slot === "dark" ? { theme_dark: theme.id } : { theme_light: theme.id };
    if (appearanceMode === slot) patch.theme = theme.id;
    await onCommit(patch);
    onNotify(`Paired "${theme.name}" for ${slot === "dark" ? "Dark" : "Light"} mode`);
  }

  async function handleSaveEditor() {
    if (!editing) return;
    const trimmedName = editing.name.trim();
    if (!trimmedName) {
      onNotify("Give your custom theme a name first");
      return;
    }
    const cleanedTokens = { ...editing.tokens };
    for (const f of TOKEN_FIELDS) {
      const hex = normalizeHex(hexDrafts[f.key] ?? cleanedTokens[f.key]);
      if (!hex) {
        onNotify(`Invalid hex color for ${f.label} (use #RRGGBB)`);
        return;
      }
      cleanedTokens[f.key] = hex;
    }

    const existingIds = new Set(
      allThemes.filter((t) => !isCreatingNew || t.id !== editing.id).map((t) => t.id),
    );
    const finalId = isCreatingNew
      ? makeCustomThemeId(trimmedName, existingIds)
      : editing.id;

    const cleanCss = sanitizeThemeCssClient(editing.css);
    const finalTheme: CustomTheme = {
      id: finalId,
      name: trimmedName.slice(0, 64),
      mode: editing.mode,
      description: editing.description?.trim().slice(0, 120) || undefined,
      css: cleanCss || undefined,
      syntax: editing.syntax,
      collection: editing.collection,
      background_image: editing.background_image,
      tokens: cleanedTokens,
    };

    const nextCustom = isCreatingNew
      ? [...customThemes.filter((t) => t.id !== finalId), finalTheme]
      : customThemes.map((t) => (t.id === finalId ? finalTheme : t));

    setSavingTheme(true);
    try {
      const patch: Partial<DeskSettings> = {
        theme: finalTheme.id,
        custom_themes: nextCustom,
      };
      if (finalTheme.mode === "dark") {
        patch.theme_dark = finalTheme.id;
        if (appearanceMode !== "system") patch.appearance_mode = "dark";
      } else {
        patch.theme_light = finalTheme.id;
        if (appearanceMode !== "system") patch.appearance_mode = "light";
      }
      await onCommit(patch);
      setEditing(null);
      onNotify(`Saved custom theme "${finalTheme.name}"`);
    } finally {
      setSavingTheme(false);
    }
  }

  async function handleDeleteCustom(theme: CustomTheme) {
    const nextCustom = customThemes.filter((t) => t.id !== theme.id);
    const patch: Partial<DeskSettings> = { custom_themes: nextCustom };
    if (activeThemeId === theme.id) patch.theme = "light";
    if (themeLightId === theme.id) patch.theme_light = "light";
    if (themeDarkId === theme.id) patch.theme_dark = "dark";
    if (editing?.id === theme.id) setEditing(null);
    await onCommit(patch);
    onNotify(`Deleted custom theme "${theme.name}"`);
  }

  async function handleCopyJson(theme: CustomTheme) {
    const json = exportThemeJson(theme);
    try {
      await navigator.clipboard.writeText(json);
      onNotify(`Copied "${theme.name}" theme JSON to clipboard`);
    } catch {
      onNotify("Could not access clipboard — use Export .json instead");
    }
  }

  function handleDownloadJson(theme: CustomTheme) {
    const json = exportThemeJson(theme);
    const blob = new Blob([json], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${theme.id}.ofch-theme.json`;
    a.click();
    URL.revokeObjectURL(url);
    onNotify(`Exported ${theme.id}.ofch-theme.json`);
  }

  async function handleImportJsonText(raw: string, fileName?: string) {
    // Auto-detect VS Code color themes (JSONC with `colors` / `tokenColors`)
    if (looksLikeVsCodeTheme(raw)) {
      try {
        const stem = fileName?.replace(/\.jsonc?$/i, "").replace(/[-_]+/g, " ");
        const res = await api.importVsCodeTheme({ raw, name: stem, activate: true });
        await onReloadFolder();
        setImportOpen(false);
        setImportText("");
        setImportError("");
        onNotify(`Imported VS Code theme "${res.theme.name}" with syntax colors`);
      } catch (err) {
        setImportError(err instanceof Error ? err.message : "Failed importing VS Code theme");
      }
      return;
    }

    const existingIds = new Set(allThemes.map((t) => t.id));
    const res = parseImportedThemeJson(raw, existingIds);
    if (!res.ok) {
      setImportError(res.error);
      return;
    }
    setImportError("");
    const nextCustom = [...customThemes, res.theme];
    const patch: Partial<DeskSettings> = {
      theme: res.theme.id,
      custom_themes: nextCustom,
      ...(res.theme.mode === "dark" ? { theme_dark: res.theme.id } : { theme_light: res.theme.id }),
    };
    await onCommit(patch);
    setImportOpen(false);
    setImportText("");
    onNotify(`Imported and applied "${res.theme.name}"`);
  }

  async function handleInstallOpenVsx(ext: OpenVsxExtension) {
    setInstallingVsxId(ext.id);
    setVsxError("");
    try {
      const res = await api.installOpenVsx({
        namespace: ext.namespace,
        name: ext.name,
        version: ext.version,
        activate: true,
      });
      await onReloadFolder();
      onNotify(
        `Installed ${res.installed.length} theme${res.installed.length === 1 ? "" : "s"} from "${ext.display_name}"`,
      );
    } catch (err) {
      setVsxError(err instanceof Error ? err.message : "Failed installing Open VSX theme");
    } finally {
      setInstallingVsxId(null);
    }
  }

  const textContrast = editing
    ? contrastRatio(editing.tokens.ink_primary, editing.tokens.bg_page)
    : 0;
  const accentContrast = editing
    ? contrastRatio(editing.tokens.accent_pine, editing.tokens.bg_page)
    : 0;
  const textGrade = contrastGrade(textContrast);
  const accentGrade = contrastGrade(accentContrast);
  const cssHasRemoteWarning = Boolean(editing?.css && themeCssLoadsRemoteFiles(editing.css));

  const renderCard = (theme: CustomTheme) => {
    const isActive = !editing && activeTheme.id === theme.id;
    const isBeingEdited = editing?.id === theme.id && !isCreatingNew;
    const isLightPair = themeLightId === theme.id;
    const isDarkPair = themeDarkId === theme.id;
    const t = theme.tokens;

    return (
      <div
        key={theme.id}
        className={`theme-card ${isActive || isBeingEdited ? "is-active" : ""}`}
      >
        <button
          type="button"
          className="theme-card-preview-btn"
          onClick={() => void handleSelectTheme(theme)}
          title={`Apply ${theme.name}`}
        >
          <div
            className="theme-mini-canvas"
            style={{
              background: t.bg_page,
              borderBottomColor: t.border_primary,
            }}
          >
            <div
              className="theme-mini-sidebar"
              style={{ borderRightColor: t.border_primary }}
            >
              <div className="theme-mini-line" style={{ width: "80%", background: t.accent_pine }} />
              <div className="theme-mini-line" style={{ width: "100%", background: t.ink_muted, opacity: 0.45 }} />
              <div className="theme-mini-line" style={{ width: "68%", background: t.ink_muted, opacity: 0.35 }} />
            </div>
            <div className="theme-mini-main">
              <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                <div className="theme-mini-line" style={{ width: "56%", background: t.ink_primary }} />
                <div className="theme-mini-line" style={{ width: "84%", background: t.ink_secondary, opacity: 0.5 }} />
              </div>
              <div
                className="theme-mini-composer"
                style={{ background: t.bg_white, borderColor: t.border_primary }}
              >
                <div className="theme-mini-line" style={{ width: "44%", background: t.ink_muted, opacity: 0.4 }} />
                <div className="theme-mini-send" style={{ background: t.accent_pine }} />
              </div>
            </div>
          </div>

          <div className="theme-card-body">
            <div className="theme-card-title-row">
              <span className="theme-card-name">{theme.name}</span>
              {isActive && <Check size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />}
            </div>
            <div className="theme-card-desc">
              {theme.description || (theme.mode === "dark" ? "Custom dark palette" : "Custom light palette")}
            </div>
          </div>
        </button>

        <div className="theme-card-foot">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 5, minWidth: 0, flexWrap: "wrap" }}>
            <span>{theme.mode === "dark" ? "dark" : "light"}</span>
            {isLightPair && (
              <span className="theme-pair-badge" title="Paired for OS Light mode">
                ☀ Light
              </span>
            )}
            {isDarkPair && (
              <span className="theme-pair-badge" title="Paired for OS Dark mode">
                ☾ Dark
              </span>
            )}
            {theme.css && <span className="theme-file-badge">CSS</span>}
            {theme.syntax && <span className="theme-file-badge">Syntax</span>}
            {theme.background_image && <span className="theme-file-badge">BG</span>}
          </div>
          <div className="theme-card-icon-row">
            {appearanceMode === "system" && (
              <>
                <button
                  type="button"
                  className="theme-icon-btn"
                  onClick={() => void handlePinForMode(theme, "light")}
                  title="Use when OS is in Light mode"
                >
                  <Sun size={11} />
                </button>
                <button
                  type="button"
                  className="theme-icon-btn"
                  onClick={() => void handlePinForMode(theme, "dark")}
                  title="Use when OS is in Dark mode"
                >
                  <Moon size={11} />
                </button>
              </>
            )}
            {!theme.builtin && (
              <button
                type="button"
                className="theme-icon-btn"
                onClick={() => openEditorFor(theme, false)}
                title="Edit custom theme & CSS"
              >
                <Pencil size={12} />
              </button>
            )}
            <button
              type="button"
              className="theme-icon-btn"
              onClick={() => startNewFrom(theme)}
              title="Duplicate & customize"
            >
              <Copy size={12} />
            </button>
            <button
              type="button"
              className="theme-icon-btn"
              onClick={() => handleDownloadJson(theme)}
              title="Export theme JSON"
            >
              <Download size={12} />
            </button>
            {!theme.builtin && (
              <button
                type="button"
                className="theme-icon-btn is-danger"
                onClick={() => void handleDeleteCustom(theme)}
                title="Delete custom theme"
              >
                <Trash2 size={12} />
              </button>
            )}
          </div>
        </div>
      </div>
    );
  };

  return (
    <div className="theme-studio">
      <div className="theme-studio-bar">
        <div>
          <div className="theme-studio-kicker">APPEARANCE, THEMES &amp; MARKETPLACE</div>
          <div style={{ fontSize: 13.5, color: "var(--ink-secondary)", marginTop: 3 }}>
            Follow macOS Light/Dark with paired themes, install thousands of VS Code themes from Open VSX, or craft custom palettes &amp; CSS.
          </div>
        </div>
        <div className="theme-studio-actions">
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            onClick={() => {
              setVsxOpen((v) => !v);
              setImportOpen(false);
            }}
          >
            <Store size={13} />
            Open VSX Themes
          </button>
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            onClick={() => {
              setImportOpen((v) => !v);
              setVsxOpen(false);
              setImportError("");
            }}
          >
            <Upload size={13} />
            Import JSON / VS Code
          </button>
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            onClick={async () => {
              setEditing(null);
              await onResetDefaults();
            }}
            title="Reset theme, appearance mode, fonts, sizes, density, width, and sidebar rows back to OFCH defaults (keeps your saved custom theme files)"
          >
            <RotateCcw size={13} />
            Reset to Default
          </button>
          <button
            type="button"
            className="send-btn"
            style={{ height: 34, padding: "0 14px", fontSize: 13 }}
            onClick={() => startNewFrom(activeTheme)}
          >
            <Plus size={14} />
            New Theme
          </button>
        </div>
      </div>

      {/* System / Light / Dark Mode + Paired Halves Bar */}
      <div className="appearance-mode-bar">
        <div>
          <div className="theme-studio-kicker">APPEARANCE MODE</div>
          <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
            {appearanceMode === "system"
              ? `Following macOS automatically · Light: ${resolveActiveTheme(themeLightId, customThemes).name} · Dark: ${resolveActiveTheme(themeDarkId, customThemes).name}`
              : `Quick-switch anytime with ⌘⌥A (picker) or ⌘⌥⇧A (cycle mode).`}
          </div>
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
                const patch: Partial<DeskSettings> = { appearance_mode: mode };
                if (mode === "light") patch.theme = themeLightId || "light";
                if (mode === "dark") patch.theme = themeDarkId || "dark";
                void onCommit(patch);
              }}
            >
              <Icon size={12} />
              <span>{label}</span>
            </button>
          ))}
        </div>
      </div>

      {/* Open VSX Theme Marketplace Browser */}
      {vsxOpen && (
        <div className="theme-import-box">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
            <span className="theme-studio-kicker">OPEN VSX THEME MARKETPLACE · EXTRACTS UI + SYNTAX COLORS</span>
            <button type="button" className="ghost-btn" style={{ height: 24, fontSize: 12 }} onClick={() => setVsxOpen(false)}>
              Close
            </button>
          </div>

          <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap" }}>
            <div className="search-box" style={{ flex: "1 1 240px" }}>
              <Search size={14} style={{ color: "var(--ink-soft)" }} />
              <input
                type="text"
                value={vsxQuery}
                onChange={(e) => setVsxQuery(e.target.value)}
                placeholder="Search Open VSX themes (e.g. Kanagawa, Catppuccin, Night Owl)…"
              />
            </div>
            <FlatSelect
              variant="field"
              direction="down"
              minMenuWidth={160}
              value={vsxSort}
              options={[
                { value: "downloadCount", label: "Most downloaded" },
                { value: "rating", label: "Best rated" },
                { value: "timestamp", label: "Newest" },
                { value: "relevance", label: "Most relevant" },
              ]}
              onChange={setVsxSort}
            />
          </div>

          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            {OPENVSX_SUGGESTIONS.map((s) => (
              <button
                key={s}
                type="button"
                className="sb-ro-chip"
                onClick={() => setVsxQuery(s)}
              >
                {s}
              </button>
            ))}
          </div>

          {vsxError && <div style={{ fontSize: 12.5, color: "var(--accent-error)" }}>{vsxError}</div>}

          <div className="vsx-results-grid">
            {vsxLoading ? (
              <div style={{ fontSize: 12.5, color: "var(--ink-muted)", padding: "8px 0" }}>
                Searching open-vsx.org…
              </div>
            ) : vsxResults.length === 0 ? (
              <div style={{ fontSize: 12.5, color: "var(--ink-muted)", padding: "8px 0" }}>
                No matching Open VSX theme extensions found.
              </div>
            ) : (
              vsxResults.slice(0, 12).map((ext) => {
                const busy = installingVsxId === ext.id;
                return (
                  <div key={ext.id} className="vsx-card">
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div className="vsx-card-title">{ext.display_name}</div>
                      <div className="vsx-card-meta">
                        {ext.namespace} · v{ext.version} · {fmtDownloads(ext.downloads)} installs
                      </div>
                      {ext.description && <div className="vsx-card-desc">{ext.description}</div>}
                    </div>
                    <button
                      type="button"
                      className="send-btn"
                      style={{ height: 30, padding: "0 12px", fontSize: 12, flexShrink: 0 }}
                      disabled={busy}
                      onClick={() => void handleInstallOpenVsx(ext)}
                    >
                      <PackagePlus size={12} />
                      {busy ? "Installing…" : "Install"}
                    </button>
                  </div>
                );
              })
            )}
          </div>
        </div>
      )}

      {/* Hidden file picker for .json / .jsonc import */}
      <input
        ref={fileInputRef}
        type="file"
        accept=".json,.jsonc,application/json"
        style={{ display: "none" }}
        onChange={async (e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file) return;
          const text = await file.text();
          setImportText(text);
          await handleImportJsonText(text, file.name);
        }}
      />

      {importOpen && (
        <div className="theme-import-box">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
              PASTE AN OFCH THEME JSON OR VS CODE COLOR THEME JSON/JSONC
            </span>
            <button
              type="button"
              className="ghost-btn"
              style={{ height: 26, fontSize: 12.5 }}
              onClick={() => fileInputRef.current?.click()}
            >
              Choose .json file…
            </button>
          </div>
          <textarea
            className="theme-import-textarea"
            value={importText}
            onChange={(e) => {
              setImportText(e.target.value);
              setImportError("");
            }}
            placeholder='{"name":"My Theme","canvas":"#141820","accent":"#7aa2f7"}  — or paste any VS Code theme JSON'
          />
          {importError && (
            <div style={{ fontSize: 12, color: "var(--accent-error)" }}>{importError}</div>
          )}
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
            <button
              type="button"
              className="ghost-btn"
              onClick={() => {
                setImportOpen(false);
                setImportError("");
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              className="send-btn"
              style={{ height: 32, padding: "0 14px", fontSize: 13 }}
              disabled={!importText.trim()}
              onClick={() => void handleImportJsonText(importText)}
            >
              Import &amp; Apply
            </button>
          </div>
        </div>
      )}

      {editing && (
        <div className="theme-editor">
          <div className="theme-editor-head">
            <div>
              <div className="theme-studio-kicker">
                {isCreatingNew ? "CREATING CUSTOM THEME · LIVE PREVIEW" : `EDITING "${editing.name}" · LIVE PREVIEW`}
              </div>
              <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
                Changes preview immediately across the whole harness and save atomically into{" "}
                <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>themes/{editing.id}.json</code>.
              </div>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
              <button
                type="button"
                className="ghost-btn"
                style={{ display: "inline-flex", alignItems: "center", gap: 5 }}
                onClick={() => void handleCopyJson(editing)}
                title="Copy theme JSON"
              >
                <Copy size={13} />
                Copy JSON
              </button>
              <button type="button" className="ghost-btn" onClick={() => setEditing(null)}>
                Cancel
              </button>
              <button
                type="button"
                className="send-btn"
                style={{ height: 34, padding: "0 15px", fontSize: 13 }}
                disabled={savingTheme}
                onClick={() => void handleSaveEditor()}
              >
                {savingTheme ? "Saving…" : "Save & Apply"}
              </button>
            </div>
          </div>

          <div className="theme-editor-meta-grid">
            <label className="field-label">
              <span>Theme Name</span>
              <input
                className="field-input"
                value={editing.name}
                maxLength={64}
                onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                placeholder="e.g. Kyoto Slate"
              />
            </label>
            <label className="field-label">
              <span>Short Description (optional)</span>
              <input
                className="field-input"
                value={editing.description || ""}
                maxLength={120}
                onChange={(e) => setEditing({ ...editing, description: e.target.value })}
                placeholder="Deep indigo slate & warm amber"
              />
            </label>
            <div className="field-label">
              <span>Base Mode</span>
              <FlatSelect
                variant="field"
                direction="down"
                minMenuWidth={160}
                value={editing.mode}
                options={[
                  { value: "light", label: "Light", meta: "paper shadows" },
                  { value: "dark", label: "Dark", meta: "dark shadows" },
                ]}
                onChange={(val) => setEditing({ ...editing, mode: val as ThemeMode })}
              />
            </div>
          </div>

          <div className="theme-token-groups">
            {(["Surfaces", "Ink", "Borders & Accents"] as const).map((group) => (
              <div key={group} className="theme-token-group">
                <div className="theme-token-group-title">{group}</div>
                {TOKEN_FIELDS.filter((f) => f.group === group).map((field) => {
                  const raw = hexDrafts[field.key] ?? editing.tokens[field.key];
                  const isValid = Boolean(normalizeHex(raw));
                  return (
                    <div key={field.key} className="theme-swatch-row">
                      <div className="theme-swatch-info">
                        <div className="theme-swatch-label">{field.label}</div>
                        <div className="theme-swatch-hint">{field.hint}</div>
                      </div>
                      <div className="theme-swatch-controls">
                        <input
                          type="color"
                          className="theme-color-picker"
                          value={editing.tokens[field.key]}
                          onChange={(e) => updateToken(field.key, e.target.value)}
                          aria-label={`${field.label} color picker`}
                        />
                        <input
                          type="text"
                          className={`theme-hex-input ${isValid ? "" : "is-invalid"}`}
                          value={raw}
                          maxLength={7}
                          spellCheck={false}
                          onChange={(e) => updateToken(field.key, e.target.value)}
                          aria-label={`${field.label} hex value`}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            ))}
          </div>

          <div className="theme-contrast-strip">
            <div className="theme-contrast-badges">
              <span className="theme-contrast-pill">
                <span>Text / Canvas</span>
                <strong>{textContrast.toFixed(1)}:1</strong>
                <span className={`theme-contrast-grade ${textGrade.warn ? "is-warn" : ""}`}>
                  {textGrade.label}
                </span>
              </span>
              <span className="theme-contrast-pill">
                <span>Accent / Canvas</span>
                <strong>{accentContrast.toFixed(1)}:1</strong>
                <span className={`theme-contrast-grade ${accentGrade.warn ? "is-warn" : ""}`}>
                  {accentGrade.label}
                </span>
              </span>
            </div>
            <button
              type="button"
              className="ghost-btn"
              style={{ height: 26, fontSize: 12, display: "inline-flex", alignItems: "center", gap: 5 }}
              onClick={handleHarmonize}
            >
              <Sparkles size={12} />
              Harmonize from Canvas + Ink + Accent
            </button>
          </div>

          {/* Sandboxed Custom CSS Editor */}
          <div className="theme-css-editor">
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <Code2 size={13} style={{ color: "var(--accent-pine)" }} />
                <span className="theme-studio-kicker">CUSTOM CSS (SANDBOXED · EXPORTED WITH THEME)</span>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <button
                  type="button"
                  className="ghost-btn"
                  style={{ height: 24, fontSize: 11.5 }}
                  onClick={() => setHooksOpen((v) => !v)}
                >
                  {hooksOpen ? "Hide selectors" : "Stable selectors"}
                </button>
                {editing.css && (
                  <button
                    type="button"
                    className="ghost-btn"
                    style={{ height: 24, fontSize: 11.5 }}
                    onClick={() => setEditing({ ...editing, css: "" })}
                  >
                    Clear CSS
                  </button>
                )}
              </div>
            </div>

            {hooksOpen && (
              <div className="theme-css-hooks">
                {THEME_CSS_HOOKS.map((h) => (
                  <button
                    key={h.selector}
                    type="button"
                    className="theme-css-hook-chip"
                    title={`Insert ${h.selector} — ${h.desc}`}
                    onClick={() =>
                      setEditing({
                        ...editing,
                        css: `${editing.css ? `${editing.css.trimEnd()}\n\n` : ""}${h.selector} {\n  \n}`,
                      })
                    }
                  >
                    <code>{h.selector}</code>
                    <span>{h.desc}</span>
                  </button>
                ))}
              </div>
            )}

            <textarea
              className="theme-import-textarea"
              style={{ minHeight: 110 }}
              value={editing.css || ""}
              spellCheck={false}
              onChange={(e) => setEditing({ ...editing, css: e.target.value })}
              placeholder={`/* Target stable data-* hooks. External url()/@import are blocked.\n   Drop ${editing.id}.webp beside ${editing.id}.json for var(--theme-background-image). */\n[data-slot="sidebar"] {\n  \n}`}
            />
            {cssHasRemoteWarning && (
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--accent-error)" }}>
                <ShieldAlert size={13} />
                <span>External resource loads (@import, @font-face, image-set(), non-data:image url()) are stripped automatically for security.</span>
              </div>
            )}
            <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>
              Recovery: press <code>⌘⌥A</code> or run <code>ofch theme set light</code> / <code>ofch theme clear-css</code> in any terminal.
            </div>
          </div>
        </div>
      )}

      <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
        <div className="theme-studio-kicker">OFCH SIGNATURE</div>
        <div className="theme-grid">
          {BUILTIN_THEMES.filter((t) => t.signature).map(renderCard)}
        </div>
      </div>

      {/* Typography, Installed Local Fonts, Per-Surface Sizes & Chat Width */}
      <div className="typo-panel">
        <div>
          <div className="theme-studio-kicker">TYPOGRAPHY, INSTALLED FONTS &amp; LAYOUT</div>
          <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
            Pick a curated preset or type any font installed on your Mac ({installedFonts.length > 0 ? `${installedFonts.length} detected` : "system fonts supported"}).
          </div>
        </div>

        <datalist id="ofch-installed-fonts-list">
          {installedFonts.map((fam) => (
            <option key={fam} value={fam} />
          ))}
        </datalist>

        <div className="typo-rows">
          {/* UI Font + Size */}
          <div className="typo-row">
            <div className="typo-row-label">
              <span>Interface Font</span>
              <span className="typo-row-hint">Sidebar, prose &amp; menus</span>
            </div>
            <div className="typo-row-controls">
              <FlatSelect
                variant="field"
                direction="down"
                minMenuWidth={190}
                value={UI_FONT_OPTIONS.some((f) => f.id === fontSans) ? fontSans : "__custom__"}
                options={[
                  ...UI_FONT_OPTIONS.map((f) => ({ value: f.id, label: f.label, meta: f.meta })),
                  ...(!UI_FONT_OPTIONS.some((f) => f.id === fontSans)
                    ? [{ value: "__custom__", label: fontSans, meta: "local font" }]
                    : []),
                ]}
                onChange={(val) => {
                  if (val !== "__custom__") void onCommit({ font_sans: val });
                }}
              />
              <input
                type="text"
                list="ofch-installed-fonts-list"
                className="field-input typo-custom-input"
                value={UI_FONT_OPTIONS.some((f) => f.id === sansInput) ? "" : sansInput}
                onChange={(e) => setSansInput(e.target.value)}
                onBlur={() => {
                  const trimmed = sansInput.trim();
                  if (trimmed && trimmed !== fontSans) void onCommit({ font_sans: trimmed });
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    const trimmed = sansInput.trim();
                    if (trimmed) void onCommit({ font_sans: trimmed });
                  }
                }}
                placeholder="Or type local font…"
                aria-label="Custom UI font family"
              />
              <select
                className="typo-size-select"
                value={fontSizeUi}
                aria-label="Interface font size"
                onChange={(e) => void onCommit({ font_size_ui: Number(e.target.value) })}
              >
                {[12, 13, 14, 15, 16, 17, 18, 19, 20].map((px) => (
                  <option key={px} value={px}>
                    {px}px
                  </option>
                ))}
              </select>
            </div>
          </div>

          {/* Code / Mono Font + Size */}
          <div className="typo-row">
            <div className="typo-row-label">
              <span>Code &amp; Terminal Font</span>
              <span className="typo-row-hint">Code blocks, diffs &amp; shell</span>
            </div>
            <div className="typo-row-controls">
              <FlatSelect
                variant="field"
                direction="down"
                minMenuWidth={190}
                value={MONO_FONT_OPTIONS.some((f) => f.id === fontMono) ? fontMono : "__custom__"}
                options={[
                  ...MONO_FONT_OPTIONS.map((f) => ({ value: f.id, label: f.label, meta: f.meta })),
                  ...(!MONO_FONT_OPTIONS.some((f) => f.id === fontMono)
                    ? [{ value: "__custom__", label: fontMono, meta: "local font" }]
                    : []),
                ]}
                onChange={(val) => {
                  if (val !== "__custom__") void onCommit({ font_mono: val });
                }}
              />
              <input
                type="text"
                list="ofch-installed-fonts-list"
                className="field-input typo-custom-input"
                value={MONO_FONT_OPTIONS.some((f) => f.id === monoInput) ? "" : monoInput}
                onChange={(e) => setMonoInput(e.target.value)}
                onBlur={() => {
                  const trimmed = monoInput.trim();
                  if (trimmed && trimmed !== fontMono) void onCommit({ font_mono: trimmed });
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    const trimmed = monoInput.trim();
                    if (trimmed) void onCommit({ font_mono: trimmed });
                  }
                }}
                placeholder="e.g. Berkeley Mono, MonoLisa…"
                aria-label="Custom monospace font family"
              />
              <select
                className="typo-size-select"
                value={fontSizeCode}
                aria-label="Code font size"
                onChange={(e) => void onCommit({ font_size_code: Number(e.target.value) })}
              >
                {[11, 12, 13, 14, 15, 16, 17, 18, 19, 20].map((px) => (
                  <option key={px} value={px}>
                    {px}px
                  </option>
                ))}
              </select>
            </div>
          </div>

          {/* Composer Font + Size */}
          <div className="typo-row">
            <div className="typo-row-label">
              <span>Prompt Composer Font</span>
              <span className="typo-row-hint">Optional separate font for typing prompts</span>
            </div>
            <div className="typo-row-controls">
              <FlatSelect
                variant="field"
                direction="down"
                minMenuWidth={190}
                value={fontComposer === "" || fontComposer === "__mono__" ? fontComposer : "__custom__"}
                options={[
                  { value: "", label: "Match Interface", meta: "default" },
                  { value: "__mono__", label: "Match Code Mono", meta: "developer favorite" },
                  ...(fontComposer && fontComposer !== "__mono__"
                    ? [{ value: "__custom__", label: fontComposer, meta: "local font" }]
                    : []),
                ]}
                onChange={(val) => {
                  if (val !== "__custom__") void onCommit({ font_composer: val });
                }}
              />
              <input
                type="text"
                list="ofch-installed-fonts-list"
                className="field-input typo-custom-input"
                value={compInput === "__mono__" ? "" : compInput}
                onChange={(e) => setCompInput(e.target.value)}
                onBlur={() => {
                  const trimmed = compInput.trim();
                  if (trimmed !== fontComposer && trimmed !== "__mono__") {
                    void onCommit({ font_composer: trimmed });
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    void onCommit({ font_composer: compInput.trim() });
                  }
                }}
                placeholder="Or type local font…"
                aria-label="Custom composer font family"
              />
              <select
                className="typo-size-select"
                value={fontSizeComposer}
                aria-label="Composer font size"
                onChange={(e) => void onCommit({ font_size_composer: Number(e.target.value) })}
              >
                {[12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22].map((px) => (
                  <option key={px} value={px}>
                    {px}px
                  </option>
                ))}
              </select>
            </div>
          </div>
        </div>

        <div className="typo-controls-grid" style={{ gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)" }}>
          <div className="field-label">
            <span>UI Density</span>
            <div className="density-seg" role="radiogroup" aria-label="UI Density">
              {DENSITY_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  role="radio"
                  aria-checked={uiDensity === opt.id}
                  className={`density-seg-btn ${uiDensity === opt.id ? "is-active" : ""}`}
                  title={opt.meta}
                  onClick={() => void onCommit({ ui_density: opt.id as UiDensity })}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className="field-label">
            <span>Conversation Width</span>
            <div className="density-seg" role="radiogroup" aria-label="Conversation Width">
              {CHAT_WIDTH_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  role="radio"
                  aria-checked={chatWidth === opt.id}
                  className={`density-seg-btn ${chatWidth === opt.id ? "is-active" : ""}`}
                  title={opt.meta}
                  onClick={() => void onCommit({ chat_width: opt.id as ChatWidth })}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
        </div>

        <div className="typo-preview-strip">
          <span className="typo-preview-prose">
            Lean turns, zero bloat — synced live with your terminal harness.
          </span>
          <code className="typo-preview-code">
            <span className="tok-kw">ofch</span> theme set <span className="tok-str">{activeTheme.id}</span>{" "}
            <span className="tok-cmt">// −79% tokens</span>
          </code>
        </div>
      </div>

      {/* Panels, Docking, Zen Mode & Diff Preferences */}
      <div className="typo-panel">
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
          <div>
            <div className="theme-studio-kicker">PANELS, DOCKING &amp; DIFF INSPECTOR</div>
            <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
              Drag panel borders anywhere in the workspace (double-click to reset). Press <code style={{ fontFamily: "var(--font-mono)" }}>⌘⇧Z</code> for Zen Mode or <code style={{ fontFamily: "var(--font-mono)" }}>⌘⇧D</code> for Diffs.
            </div>
          </div>
          {(sidebarWidth > 0 || inspectorWidth > 0 || terminalHeight > 0) && (
            <button
              type="button"
              className="ghost-btn"
              style={{ fontSize: 12, display: "inline-flex", alignItems: "center", gap: 5 }}
              onClick={() => void onCommit({ sidebar_width: 0, inspector_width: 0, terminal_height: 0 })}
            >
              <RotateCcw size={12} />
              Reset Panel Sizes
            </button>
          )}
        </div>

        <div className="typo-controls-grid" style={{ gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)" }}>
          <div className="field-label">
            <span>Terminal Dock Position</span>
            <div className="density-seg" role="radiogroup" aria-label="Terminal Dock Position">
              {(["bottom", "right"] as const).map((pos) => (
                <button
                  key={pos}
                  type="button"
                  role="radio"
                  aria-checked={terminalPosition === pos}
                  className={`density-seg-btn ${terminalPosition === pos ? "is-active" : ""}`}
                  onClick={() => void onCommit({ terminal_position: pos })}
                >
                  {pos === "bottom" ? "Bottom Drawer" : "Right Split"}
                </button>
              ))}
            </div>
          </div>

          <div className="field-label">
            <span>Diff View Layout</span>
            <div className="density-seg" role="radiogroup" aria-label="Diff View Layout">
              {(["unified", "split"] as const).map((lay) => (
                <button
                  key={lay}
                  type="button"
                  role="radio"
                  aria-checked={diffLayout === lay}
                  className={`density-seg-btn ${diffLayout === lay ? "is-active" : ""}`}
                  onClick={() => void onCommit({ diff_layout: lay })}
                >
                  {lay === "unified" ? "Unified" : "Side-by-Side Split"}
                </button>
              ))}
            </div>
          </div>

          <div className="field-label">
            <span>Diff Color Palette</span>
            <div className="density-seg" role="radiogroup" aria-label="Diff Color Palette">
              {(["standard", "colorblind"] as const).map((pal) => (
                <button
                  key={pal}
                  type="button"
                  role="radio"
                  aria-checked={diffColorScheme === pal}
                  className={`density-seg-btn ${diffColorScheme === pal ? "is-active" : ""}`}
                  onClick={() => void onCommit({ diff_color_scheme: pal })}
                >
                  {pal === "standard" ? "Standard (Green / Red)" : "Colorblind (Blue / Orange)"}
                </button>
              ))}
            </div>
          </div>

          <div className="field-label">
            <span>Diff Files Default</span>
            <div className="density-seg" role="radiogroup" aria-label="Diff Files Default">
              {([true, false] as const).map((exp) => (
                <button
                  key={String(exp)}
                  type="button"
                  role="radio"
                  aria-checked={diffDefaultExpanded === exp}
                  className={`density-seg-btn ${diffDefaultExpanded === exp ? "is-active" : ""}`}
                  onClick={() => void onCommit({ diff_default_expanded: exp })}
                >
                  {exp ? "Expanded" : "Collapsed"}
                </button>
              ))}
            </div>
          </div>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", gap: "10px 22px", paddingTop: 4 }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: 13.5, color: "var(--ink-secondary)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={diffIgnoreWhitespace}
              onChange={(e) => void onCommit({ diff_ignore_whitespace: e.target.checked })}
            />
            <span>Ignore whitespace-only edits in Diff</span>
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: 13.5, color: "var(--ink-secondary)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={autoOpenInspector}
              onChange={(e) => void onCommit({ auto_open_inspector: e.target.checked })}
            />
            <span>Auto-open Diff inspector when agent finishes edits</span>
          </label>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", gap: 14, fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)", borderTop: "1px solid var(--border-faint)", paddingTop: 10 }}>
          <span>Sidebar: {sidebarWidth > 0 ? `${sidebarWidth}px` : "Auto"}</span>
          <span>Inspector: {inspectorWidth > 0 ? `${inspectorWidth}px` : "Auto"}</span>
          <span>Terminal: {terminalHeight > 0 ? `${terminalHeight}px` : "Auto"}</span>
        </div>
      </div>

      {/* Customizable Sidebar Thread Rows */}
      <SidebarRowLayoutEditor
        layout={sidebarRowLayout}
        onChange={(next) => onCommit({ sidebar_row_layout: next })}
      />

      {/* Dotfiles Drop-In Folder & Agent Self-Theming */}
      <div className="dotfiles-bar">
        <div style={{ minWidth: 0, flex: "1 1 280px" }}>
          <div className="theme-studio-kicker">DOTFILES THEMES FOLDER · LIVE HOT-RELOAD · AGENT-CUSTOMIZABLE</div>
          <div className="dotfiles-path" style={{ marginTop: 3 }}>
            {themesDir || "~/.one-ai-company-ofch/themes"}/*.json
          </div>
          <div style={{ fontSize: 12, color: "var(--ink-muted)", marginTop: 2 }}>
            Drop themes or <code style={{ fontFamily: "var(--font-mono)" }}>&lt;id&gt;.webp</code> background images here, run{" "}
            <code style={{ fontFamily: "var(--font-mono)" }}>ofch theme set &lt;id&gt;</code>, or ask an OFCH agent to restyle the app live.
          </div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 10, flexShrink: 0 }}>
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            onClick={async () => {
              try {
                const opened = await nativeOpenThemesFolder();
                if (opened) onNotify(`Opened ${opened}`);
                else onNotify(`Themes folder: ${themesDir || "~/.one-ai-company-ofch/themes"}`);
              } catch (err) {
                onNotify(err instanceof Error ? err.message : "Could not open themes folder");
              }
            }}
          >
            <FolderOpen size={13} />
            Open Folder
          </button>
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            disabled={reloadingFolder}
            onClick={async () => {
              setReloadingFolder(true);
              try {
                await onReloadFolder();
                onNotify("Reloaded drop-in themes from folder");
              } finally {
                setReloadingFolder(false);
              }
            }}
          >
            <RefreshCw size={13} />
            {reloadingFolder ? "Reloading…" : "Reload Folder"}
          </button>
        </div>
      </div>

      {customThemes.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="theme-studio-kicker">YOUR CUSTOM &amp; IMPORTED THEMES ({customThemes.length})</div>
          <div className="theme-grid">{customThemes.map(renderCard)}</div>
        </div>
      )}

      <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
        <div className="theme-studio-kicker">
          FAMOUS &amp; CURATED PRESETS ({BUILTIN_THEMES.filter((t) => !t.signature).length})
        </div>
        <div className="theme-grid">
          {BUILTIN_THEMES.filter((t) => !t.signature).map(renderCard)}
        </div>
      </div>
    </div>
  );
}
