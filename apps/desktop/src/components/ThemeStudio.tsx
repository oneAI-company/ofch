import { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Copy,
  Download,
  FolderOpen,
  Pencil,
  Plus,
  RefreshCw,
  Sparkles,
  Trash2,
  Upload,
} from "lucide-react";
import { nativeOpenThemesFolder } from "../lib/api";
import type {
  CustomTheme,
  DeskSettings,
  MonoFontId,
  ThemeMode,
  ThemeTokens,
  UiDensity,
  UiFontId,
} from "../lib/types";
import {
  BUILTIN_THEMES,
  DENSITY_OPTIONS,
  MONO_FONT_OPTIONS,
  TOKEN_FIELDS,
  UI_FONT_OPTIONS,
  applyThemeToDocument,
  contrastRatio,
  exportThemeJson,
  getAllThemes,
  harmonizeTokensFromSeeds,
  makeCustomThemeId,
  normalizeHex,
  parseImportedThemeJson,
  resolveActiveTheme,
} from "../lib/themes";
import { FlatSelect } from "./FlatSelect";

interface ThemeStudioProps {
  activeThemeId: string;
  customThemes: CustomTheme[];
  themesDir?: string;
  fontSans: UiFontId;
  fontMono: MonoFontId;
  uiDensity: UiDensity;
  onCommit: (patch: Partial<DeskSettings>) => Promise<void>;
  onReloadFolder: () => Promise<void>;
  onNotify: (msg: string) => void;
}

function contrastGrade(ratio: number): { label: string; warn: boolean } {
  if (ratio >= 7) return { label: "AAA", warn: false };
  if (ratio >= 4.5) return { label: "AA", warn: false };
  if (ratio >= 3) return { label: "AA Large", warn: true };
  return { label: "Low", warn: true };
}

export function ThemeStudio({
  activeThemeId,
  customThemes,
  themesDir,
  fontSans,
  fontMono,
  uiDensity,
  onCommit,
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
  const fileInputRef = useRef<HTMLInputElement | null>(null);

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

  function openEditorFor(theme: CustomTheme, createNew: boolean) {
    setIsCreatingNew(createNew);
    setEditing({
      id: theme.id,
      name: theme.name,
      mode: theme.mode,
      description: theme.description || "",
      tokens: { ...theme.tokens },
    });
    setHexDrafts({ ...theme.tokens });
    setImportOpen(false);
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

  async function handleSelectTheme(id: string) {
    setEditing(null);
    await onCommit({ theme: id });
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

    const finalTheme: CustomTheme = {
      id: finalId,
      name: trimmedName.slice(0, 64),
      mode: editing.mode,
      description: editing.description?.trim().slice(0, 120) || undefined,
      tokens: cleanedTokens,
    };

    const nextCustom = isCreatingNew
      ? [...customThemes.filter((t) => t.id !== finalId), finalTheme]
      : customThemes.map((t) => (t.id === finalId ? finalTheme : t));

    setSavingTheme(true);
    try {
      await onCommit({ theme: finalTheme.id, custom_themes: nextCustom });
      setEditing(null);
      onNotify(`Saved custom theme "${finalTheme.name}"`);
    } finally {
      setSavingTheme(false);
    }
  }

  async function handleDeleteCustom(theme: CustomTheme) {
    const nextCustom = customThemes.filter((t) => t.id !== theme.id);
    const nextActive = activeThemeId === theme.id ? "light" : activeThemeId;
    if (editing?.id === theme.id) setEditing(null);
    await onCommit({ theme: nextActive, custom_themes: nextCustom });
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

  async function handleImportJsonText(raw: string) {
    const existingIds = new Set(allThemes.map((t) => t.id));
    const res = parseImportedThemeJson(raw, existingIds);
    if (!res.ok) {
      setImportError(res.error);
      return;
    }
    setImportError("");
    const nextCustom = [...customThemes, res.theme];
    await onCommit({ theme: res.theme.id, custom_themes: nextCustom });
    setImportOpen(false);
    setImportText("");
    onNotify(`Imported and applied "${res.theme.name}"`);
  }

  const textContrast = editing
    ? contrastRatio(editing.tokens.ink_primary, editing.tokens.bg_page)
    : 0;
  const accentContrast = editing
    ? contrastRatio(editing.tokens.accent_pine, editing.tokens.bg_page)
    : 0;
  const textGrade = contrastGrade(textContrast);
  const accentGrade = contrastGrade(accentContrast);

  const renderCard = (theme: CustomTheme) => {
    const isActive = !editing && activeTheme.id === theme.id;
    const isBeingEdited = editing?.id === theme.id && !isCreatingNew;
    const t = theme.tokens;

    return (
      <div
        key={theme.id}
        className={`theme-card ${isActive || isBeingEdited ? "is-active" : ""}`}
      >
        <button
          type="button"
          className="theme-card-preview-btn"
          onClick={() => void handleSelectTheme(theme.id)}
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
              <div
                className="theme-mini-line"
                style={{ width: "80%", background: t.accent_pine }}
              />
              <div
                className="theme-mini-line"
                style={{ width: "100%", background: t.ink_muted, opacity: 0.45 }}
              />
              <div
                className="theme-mini-line"
                style={{ width: "68%", background: t.ink_muted, opacity: 0.35 }}
              />
            </div>
            <div className="theme-mini-main">
              <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                <div
                  className="theme-mini-line"
                  style={{ width: "56%", background: t.ink_primary }}
                />
                <div
                  className="theme-mini-line"
                  style={{ width: "84%", background: t.ink_secondary, opacity: 0.5 }}
                />
              </div>
              <div
                className="theme-mini-composer"
                style={{
                  background: t.bg_white,
                  borderColor: t.border_primary,
                }}
              >
                <div
                  className="theme-mini-line"
                  style={{ width: "44%", background: t.ink_muted, opacity: 0.4 }}
                />
                <div
                  className="theme-mini-send"
                  style={{ background: t.accent_pine }}
                />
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
          <div style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
            <span>{theme.mode === "dark" ? "dark" : "light"}</span>
            {!theme.builtin && theme.source_file && (
              <span className="theme-file-badge" title={`themes/${theme.source_file}`}>
                {theme.source_file}
              </span>
            )}
          </div>
          <div className="theme-card-icon-row">
            {!theme.builtin && (
              <button
                type="button"
                className="theme-icon-btn"
                onClick={() => openEditorFor(theme, false)}
                title="Edit custom theme"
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
          <div className="theme-studio-kicker">APPEARANCE &amp; CUSTOM THEMES</div>
          <div style={{ fontSize: 13.5, color: "var(--ink-secondary)", marginTop: 3 }}>
            Pick a curated editorial preset, or craft and share your own custom palette with live preview.
          </div>
        </div>
        <div className="theme-studio-actions">
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
            onClick={() => {
              setImportOpen((v) => !v);
              setImportError("");
            }}
          >
            <Upload size={13} />
            Import JSON
          </button>
          <button
            type="button"
            className="send-btn"
            style={{ height: 34, padding: "0 14px", fontSize: 13 }}
            onClick={() => startNewFrom(activeTheme)}
          >
            <Plus size={14} />
            New Custom Theme
          </button>
        </div>
      </div>

      {/* Hidden file picker for .json import */}
      <input
        ref={fileInputRef}
        type="file"
        accept=".json,application/json"
        style={{ display: "none" }}
        onChange={async (e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file) return;
          const text = await file.text();
          setImportText(text);
          await handleImportJsonText(text);
        }}
      />

      {importOpen && (
        <div className="theme-import-box">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
              PASTE OFCH THEME JSON OR LOAD A .JSON FILE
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
            placeholder='{"name":"My Theme","mode":"dark","tokens":{"bg_page":"#111816",...}}'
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
                Changes preview immediately across the whole harness. Save to persist locally in{" "}
                <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>settings.json</code>.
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
              <button
                type="button"
                className="ghost-btn"
                onClick={() => setEditing(null)}
              >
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
              style={{
                height: 26,
                fontSize: 12,
                display: "inline-flex",
                alignItems: "center",
                gap: 5,
              }}
              onClick={handleHarmonize}
              title="Auto-generate Paper, Elevated, Secondary Ink, Muted Ink & Borders from Canvas, Primary Ink, and Accent"
            >
              <Sparkles size={12} />
              Harmonize from Canvas + Ink + Accent
            </button>
          </div>
        </div>
      )}

      <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
        <div className="theme-studio-kicker">OFCH SIGNATURE</div>
        <div className="theme-grid">
          {BUILTIN_THEMES.filter((t) => t.signature).map(renderCard)}
        </div>
      </div>

      {/* Typography & Density Controls */}
      <div className="typo-panel">
        <div>
          <div className="theme-studio-kicker">TYPOGRAPHY &amp; DENSITY</div>
          <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
            Dial in your UI typeface, coding monospace font, and information density.
          </div>
        </div>

        <div className="typo-controls-grid">
          <div className="field-label">
            <span>UI Font</span>
            <FlatSelect
              variant="field"
              direction="down"
              minMenuWidth={220}
              value={fontSans}
              options={UI_FONT_OPTIONS.map((f) => ({
                value: f.id,
                label: f.label,
                meta: f.meta,
              }))}
              onChange={(val) => void onCommit({ font_sans: val as UiFontId })}
            />
          </div>

          <div className="field-label">
            <span>Monospace / Code Font</span>
            <FlatSelect
              variant="field"
              direction="down"
              minMenuWidth={220}
              value={fontMono}
              options={MONO_FONT_OPTIONS.map((f) => ({
                value: f.id,
                label: f.label,
                meta: f.meta,
              }))}
              onChange={(val) => void onCommit({ font_mono: val as MonoFontId })}
            />
          </div>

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
        </div>

        <div className="typo-preview-strip">
          <span className="typo-preview-prose">
            Lean turns, zero bloat — synced live with your terminal harness.
          </span>
          <code className="typo-preview-code">
            ofch --theme {activeTheme.id} // =&gt; −79% tokens
          </code>
        </div>
      </div>

      {/* Dotfiles Drop-In Folder & CLI Sync */}
      <div className="dotfiles-bar">
        <div style={{ minWidth: 0, flex: "1 1 280px" }}>
          <div className="theme-studio-kicker">DOTFILES THEMES FOLDER · SYNCED WITH OFCH CLI</div>
          <div className="dotfiles-path" style={{ marginTop: 3 }}>
            {themesDir || "~/.one-ai-company-ofch/themes"}/*.json
          </div>
          <div style={{ fontSize: 12, color: "var(--ink-muted)", marginTop: 2 }}>
            Drop any <code style={{ fontFamily: "var(--font-mono)" }}>.json</code> theme here from your dotfiles repo — both Desktop and the Rust CLI load it automatically.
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
                if (opened) {
                  onNotify(`Opened ${opened}`);
                } else {
                  onNotify(`Themes folder: ${themesDir || "~/.one-ai-company-ofch/themes"}`);
                }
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
          <div className="theme-studio-kicker">YOUR CUSTOM THEMES ({customThemes.length})</div>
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
