import { useEffect, useState } from "react";
import { Keyboard, Palette, Plug, Sliders } from "lucide-react";
import { openExternalUrl } from "../lib/api";
import { resolveOrgProviderSummary } from "../lib/onboarding";
import type { CloudStatus, DeskSettings, KeybindingRule, ModelSpec } from "../lib/types";
import { FlatSelect } from "./FlatSelect";
import { KeybindingsSettings } from "./KeybindingsSettings";
import { McpSettings } from "./McpSettings";
import { ThemeStudio } from "./ThemeStudio";
import { UpdateSettings } from "./UpdateCard";
import type { Updater } from "../hooks/useUpdater";

export type SettingsTab = "general" | "mcp" | "themes" | "keybindings";

interface SettingsModalProps {
  settings: DeskSettings;
  models: ModelSpec[];
  cloudStatus: CloudStatus | null;
  initialTab?: SettingsTab;
  updater: Updater;
  keybindings: KeybindingRule[];
  keybindingsPath?: string;
  onSaveKeybindings: (rules: KeybindingRule[]) => Promise<void>;
  onSave: (patch: Partial<DeskSettings>) => Promise<void>;
  onThemePatch: (patch: Partial<DeskSettings>) => Promise<void>;
  onResetDefaults: () => Promise<void>;
  onReloadThemes: () => Promise<void>;
  onNotify: (msg: string) => void;
  onOpenCloudLogin: () => void;
  onCloudSignOut: () => Promise<void>;
  onSyncCloudSkills: () => Promise<void>;
  onClose: () => void;
}

export function SettingsModal({
  settings,
  models,
  cloudStatus,
  initialTab = "general",
  updater,
  keybindings,
  keybindingsPath,
  onSaveKeybindings,
  onSave,
  onThemePatch,
  onResetDefaults,
  onReloadThemes,
  onNotify,
  onOpenCloudLogin,
  onCloudSignOut,
  onSyncCloudSkills,
  onClose,
}: SettingsModalProps) {
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  const [form, setForm] = useState<DeskSettings>({ ...settings });
  const [saving, setSaving] = useState(false);
  const userRole = cloudStatus?.user?.role || "member";
  const isOrgAdmin = userRole === "owner" || userRole === "admin";

  useEffect(() => {
    setForm((prev) => ({
      ...prev,
      theme: settings.theme,
      appearance_mode: settings.appearance_mode,
      theme_light: settings.theme_light,
      theme_dark: settings.theme_dark,
      custom_themes: settings.custom_themes,
      themes_dir: settings.themes_dir,
      font_sans: settings.font_sans,
      font_mono: settings.font_mono,
      font_composer: settings.font_composer,
      font_size_ui: settings.font_size_ui,
      font_size_code: settings.font_size_code,
      font_size_composer: settings.font_size_composer,
      ui_density: settings.ui_density,
      chat_width: settings.chat_width,
      send_shortcut: settings.send_shortcut,
      sidebar_row_layout: settings.sidebar_row_layout,
      show_full_brand_name: settings.show_full_brand_name,
      trust_mode: settings.trust_mode,
      cloud_use_managed_llm: settings.cloud_use_managed_llm,
    }));
  }, [
    settings.theme,
    settings.appearance_mode,
    settings.theme_light,
    settings.theme_dark,
    settings.custom_themes,
    settings.themes_dir,
    settings.font_sans,
    settings.font_mono,
    settings.font_composer,
    settings.font_size_ui,
    settings.font_size_code,
    settings.font_size_composer,
    settings.ui_density,
    settings.chat_width,
    settings.send_shortcut,
    settings.sidebar_row_layout,
    settings.show_full_brand_name,
    settings.trust_mode,
    settings.cloud_use_managed_llm,
  ]);

  async function handleSave() {
    setSaving(true);
    try {
      await onSave(form);
      onClose();
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="settings-page" data-slot="settings">
      <div className="settings-page-dragbar" data-tauri-drag-region />
      <div className="settings-page-scroll">
        <div className="settings-page-col">
          <div className="settings-page-header">
            <div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 12.5, color: "var(--accent-pine)", fontWeight: 600, letterSpacing: "0.05em" }}>
                {tab === "themes"
                  ? "APPEARANCE, FONTS & CUSTOMIZATION"
                  : tab === "keybindings"
                    ? "SHORTCUTS & KEYBINDINGS.JSON"
                    : tab === "mcp"
                      ? "TOOLS FROM OTHER SERVICES"
                      : "DIRECT API PROVIDERS & BUDGETS"}
              </div>
              <h1 style={{ margin: "6px 0 0", fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 34, lineHeight: 1.15 }}>
                Settings
              </h1>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 10, flexShrink: 0 }}>
              <button type="button" className="ghost-btn" style={{ whiteSpace: "nowrap" }} onClick={onClose}>
                ← Back
              </button>
              {tab === "general" && (
                <button type="button" className="send-btn" style={{ whiteSpace: "nowrap" }} disabled={saving} onClick={handleSave}>
                  {saving ? "Saving…" : "Save settings"}
                </button>
              )}
            </div>
          </div>

          <div className="settings-tabs" role="tablist" aria-label="Settings sections">
            <button
              type="button"
              role="tab"
              aria-selected={tab === "general"}
              className={`settings-tab ${tab === "general" ? "is-active" : ""}`}
              onClick={() => setTab("general")}
            >
              <Sliders size={14} />
              Providers &amp; General
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "mcp"}
              className={`settings-tab ${tab === "mcp" ? "is-active" : ""}`}
              onClick={() => setTab("mcp")}
            >
              <Plug size={14} />
              MCP servers
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "themes"}
              className={`settings-tab ${tab === "themes" ? "is-active" : ""}`}
              onClick={() => setTab("themes")}
            >
              <Palette size={14} />
              Appearance &amp; Themes
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "keybindings"}
              className={`settings-tab ${tab === "keybindings" ? "is-active" : ""}`}
              onClick={() => setTab("keybindings")}
            >
              <Keyboard size={14} />
              Keybindings
            </button>
          </div>

          {tab === "themes" ? (
            <ThemeStudio
              activeThemeId={settings.theme || "light"}
              appearanceMode={settings.appearance_mode || "light"}
              themeLightId={settings.theme_light || "light"}
              themeDarkId={settings.theme_dark || "dark"}
              customThemes={settings.custom_themes || []}
              themesDir={settings.themes_dir}
              fontSans={settings.font_sans || "jakarta"}
              fontMono={settings.font_mono || "ibm-plex"}
              fontComposer={settings.font_composer || ""}
              fontSizeUi={settings.font_size_ui ?? 15}
              fontSizeCode={settings.font_size_code ?? 13}
              fontSizeComposer={settings.font_size_composer ?? 15}
              uiDensity={settings.ui_density || "default"}
              chatWidth={settings.chat_width || "comfortable"}
              sidebarRowLayout={settings.sidebar_row_layout}
              sidebarWidth={settings.sidebar_width ?? 0}
              inspectorWidth={settings.inspector_width ?? 0}
              terminalHeight={settings.terminal_height ?? 0}
              terminalPosition={settings.terminal_position || "bottom"}
              diffLayout={settings.diff_layout || "unified"}
              diffColorScheme={settings.diff_color_scheme || "standard"}
              diffIgnoreWhitespace={Boolean(settings.diff_ignore_whitespace)}
              diffDefaultExpanded={settings.diff_default_expanded !== false}
              autoOpenInspector={Boolean(settings.auto_open_inspector)}
              onCommit={onThemePatch}
              onResetDefaults={onResetDefaults}
              onReloadFolder={onReloadThemes}
              onNotify={onNotify}
            />
          ) : tab === "keybindings" ? (
            <KeybindingsSettings
              rules={keybindings}
              filePath={keybindingsPath}
              sendShortcut={settings.send_shortcut || "enter"}
              onSaveRules={onSaveKeybindings}
              onChangeSendShortcut={(next) => onThemePatch({ send_shortcut: next })}
              onNotify={onNotify}
            />
          ) : tab === "mcp" ? (
            <McpSettings onNotify={onNotify} />
          ) : (
            <>

          {/* One AI Company Cloud (SSO & Zero-Secret Teams Mode) */}
          <div
            style={{
              padding: "18px 0",
              borderTop: "1px solid var(--border-secondary)",
              borderBottom: "1px solid var(--border-secondary)",
              display: "flex",
              flexDirection: "column",
              gap: 12,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 20, flexWrap: "wrap" }}>
              <div style={{ minWidth: 0, flex: "1 1 320px" }}>
                <div style={{ fontFamily: "var(--font-mono)", fontSize: 12, fontWeight: 600, color: "var(--accent-pine)", letterSpacing: "0.04em" }}>
                  ONE AI COMPANY CLOUD · SSO &amp; TEAMS
                </div>
                <div style={{ fontSize: 14.5, color: "var(--ink-secondary)", marginTop: 4, lineHeight: 1.5 }}>
                  {cloudStatus?.signed_in
                    ? `${cloudStatus.org?.name || "Connected"} · ${cloudStatus.user?.email || ""} (${cloudStatus.user?.role || "member"})`
                    : "Sign in for Corporate SSO, Zero-Secret Team Billing, Company SKILL.md sync & 24/7 Autopilot."}
                </div>
              </div>
              {cloudStatus?.signed_in ? (
                <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
                  <button type="button" className="ghost-btn" style={{ whiteSpace: "nowrap" }} onClick={() => openExternalUrl(cloudStatus.admin_url)}>
                    {isOrgAdmin ? "Admin ↗" : "Portal ↗"}
                  </button>
                  <button type="button" className="ghost-btn" style={{ whiteSpace: "nowrap" }} onClick={onSyncCloudSkills}>
                    Sync skills
                  </button>
                  <button type="button" className="ghost-btn" style={{ whiteSpace: "nowrap" }} onClick={onCloudSignOut}>
                    Sign out
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="send-btn"
                  style={{ whiteSpace: "nowrap", flexShrink: 0, height: 38, padding: "0 18px" }}
                  onClick={() => {
                    onClose();
                    onOpenCloudLogin();
                  }}
                >
                  Sign in →
                </button>
              )}
            </div>

          {cloudStatus?.signed_in && (() => {
            const { labels: orgProviders } = resolveOrgProviderSummary(cloudStatus);
            return (
              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, fontSize: 13.5 }}>
                <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                  <span>Use Organization provider setup (zero raw provider keys stored on this Mac)</span>
                  <span
                    style={{
                      fontFamily: "var(--font-mono)",
                      fontSize: 12,
                      color: orgProviders.length > 0 ? "var(--accent-pine)" : "var(--ink-muted)",
                    }}
                  >
                    {orgProviders.length > 0
                      ? `Active in workspace: ${orgProviders.join(", ")}`
                      : isOrgAdmin
                        ? "No workspace provider configured yet in Admin Console"
                        : "No workspace provider configured yet (ask your workspace admin)"}
                  </span>
                </span>
                <input
                  type="checkbox"
                  checked={Boolean(form.cloud_use_managed_llm)}
                  onChange={(e) => setForm({ ...form, cloud_use_managed_llm: e.target.checked })}
                />
              </label>
            );
          })()}
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)", gap: 12 }}>
          <label className="field-label">
            <span>GCP Vertex Project ID (ADC)</span>
            <input
              className="field-input"
              value={form.vertex_project || ""}
              onChange={(e) => setForm({ ...form, vertex_project: e.target.value })}
              placeholder="my-gcp-project"
            />
          </label>
          <div className="field-label">
            <span>Vertex Location</span>
            <FlatSelect
              variant="field"
              direction="down"
              minMenuWidth={220}
              value={form.vertex_location || "global"}
              options={[
                { value: "global", label: "global (Recommended)", meta: "all Gemini models" },
                { value: "us-central1", label: "us-central1", meta: "Iowa" },
                { value: "europe-west4", label: "europe-west4", meta: "Netherlands" },
                { value: "europe-west1", label: "europe-west1", meta: "Belgium" },
                { value: "us-east5", label: "us-east5", meta: "Ohio" },
                { value: "asia-northeast1", label: "asia-northeast1", meta: "Tokyo" },
              ]}
              onChange={(val) => setForm({ ...form, vertex_location: val })}
            />
          </div>
        </div>

        <label className="field-label">
          <span>Anthropic API Key {settings.anthropic_api_key_set ? "(configured)" : ""}</span>
          <input
            type="password"
            className="field-input"
            value={form.anthropic_api_key || ""}
            onChange={(e) => setForm({ ...form, anthropic_api_key: e.target.value })}
            placeholder="sk-ant-…"
          />
        </label>

        <label className="field-label">
          <span>OpenAI API Key {settings.openai_api_key_set ? "(configured)" : ""}</span>
          <input
            type="password"
            className="field-input"
            value={form.openai_api_key || ""}
            onChange={(e) => setForm({ ...form, openai_api_key: e.target.value })}
            placeholder="sk-…"
          />
        </label>

        <label className="field-label">
          <span>Gemini AI Studio Key {settings.gemini_api_key_set ? "(configured)" : ""}</span>
          <input
            type="password"
            className="field-input"
            value={form.gemini_api_key || ""}
            onChange={(e) => setForm({ ...form, gemini_api_key: e.target.value })}
            placeholder="AIza…"
          />
        </label>

        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1.4fr) minmax(0, 0.85fr)", gap: 12 }}>
          <label className="field-label">
            <span>AWS Bedrock API Key {settings.bedrock_api_key_set ? "(configured)" : ""}</span>
            <input
              type="password"
              className="field-input"
              value={form.bedrock_api_key || ""}
              onChange={(e) => setForm({ ...form, bedrock_api_key: e.target.value })}
              placeholder="ABSK…"
            />
          </label>
          <div className="field-label">
            <span>AWS Region</span>
            <FlatSelect
              variant="field"
              direction="up"
              minMenuWidth={200}
              value={form.bedrock_region || "us-east-1"}
              options={[
                { value: "us-east-1", label: "us-east-1", meta: "N. Virginia" },
                { value: "us-west-2", label: "us-west-2", meta: "Oregon" },
                { value: "eu-central-1", label: "eu-central-1", meta: "Frankfurt" },
                { value: "eu-west-1", label: "eu-west-1", meta: "Ireland" },
                { value: "ap-southeast-1", label: "ap-southeast-1", meta: "Singapore" },
                { value: "ap-northeast-1", label: "ap-northeast-1", meta: "Tokyo" },
              ]}
              onChange={(val) => setForm({ ...form, bedrock_region: val })}
            />
          </div>
        </div>

        <div className="field-label">
          <span>Default Model</span>
          <FlatSelect
            variant="field"
            direction="up"
            minMenuWidth={256}
            value={form.default_model}
            options={models.map((m) => ({ value: m.id, label: m.label, meta: m.provider }))}
            onChange={(val) => setForm({ ...form, default_model: val })}
          />
        </div>

        <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "8px 0", cursor: "pointer" }}>
          <span>Enforce spend caps (default: off)</span>
          <input
            type="checkbox"
            checked={Boolean(form.cost_caps_enabled)}
            onChange={(e) => setForm({ ...form, cost_caps_enabled: e.target.checked })}
          />
        </label>

        {form.cost_caps_enabled && (
          <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)", gap: 12, paddingBottom: 8 }}>
            <label className="field-label">
              <span>Per-Run Cap (USD, 0 = off)</span>
              <input
                type="number"
                min="0"
                step="0.25"
                className="field-input"
                value={form.default_max_cost_usd}
                onChange={(e) => {
                  const raw = e.target.value;
                  const n = raw === "" ? 0 : Math.max(0, Number(raw));
                  setForm({ ...form, default_max_cost_usd: Number.isFinite(n) ? n : 0 });
                }}
              />
            </label>
            <label className="field-label">
              <span>Daily Cap (USD, 0 = off)</span>
              <input
                type="number"
                min="0"
                step="1"
                className="field-input"
                value={form.daily_cost_cap_usd}
                onChange={(e) => {
                  const raw = e.target.value;
                  const n = raw === "" ? 0 : Math.max(0, Number(raw));
                  setForm({ ...form, daily_cost_cap_usd: Number.isFinite(n) ? n : 0 });
                }}
              />
            </label>
          </div>
        )}

        <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "8px 0" }}>
          <span>Show model reasoning traces (default: off)</span>
          <input
            type="checkbox"
            checked={Boolean(form.show_reasoning)}
            onChange={(e) => setForm({ ...form, show_reasoning: e.target.checked })}
          />
        </label>

        <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "8px 0" }}>
          <span>Show intermediate tool &amp; turn logs (default: off)</span>
          <input
            type="checkbox"
            checked={Boolean(form.show_tool_turns)}
            onChange={(e) => setForm({ ...form, show_tool_turns: e.target.checked })}
          />
        </label>

        <label
          style={{
            display: "flex",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: 14,
            padding: "8px 0",
            cursor: "pointer",
          }}
        >
          <div>
            <span>Show full uncensored brand name (default: off)</span>
            <div style={{ fontSize: 12, color: "var(--ink-muted)", lineHeight: 1.4, marginTop: 2 }}>
              Display the original full product name in the top bar instead of OFCH. Also synced with the Rust CLI.
            </div>
          </div>
          <input
            type="checkbox"
            style={{ marginTop: 3 }}
            checked={Boolean(form.show_full_brand_name)}
            onChange={(e) => setForm({ ...form, show_full_brand_name: e.target.checked })}
          />
        </label>

        <label
          style={{
            display: "flex",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: 14,
            padding: "10px 0",
            borderTop: "1px solid var(--border-secondary)",
            cursor: "pointer",
          }}
        >
          <div>
            <div style={{ fontSize: 13.5, fontWeight: 500 }}>Trust / Bypass Sandbox Mode</div>
            <div style={{ fontSize: 12, color: "var(--ink-muted)", lineHeight: 1.45, marginTop: 2 }}>
              Let agent bash use your Mac&apos;s{" "}
              <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>gh</code>,{" "}
              <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>gcloud</code>,{" "}
              <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>aws</code>,{" "}
              <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>ssh</code>, and Keychain credentials
              without per-command approval prompts. Read-only folders and outbound secret redaction stay enforced.
            </div>
          </div>
          <input
            type="checkbox"
            style={{ marginTop: 3 }}
            checked={Boolean(form.trust_mode)}
            onChange={(e) => setForm({ ...form, trust_mode: e.target.checked })}
          />
        </label>

        <UpdateSettings updater={updater} />

        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", paddingTop: 14, borderTop: "1px solid var(--border-secondary)" }}>
          <span style={{ fontFamily: "var(--font-mono)", fontSize: 12.5, color: "var(--accent-pine)" }}>
            Zero telemetry · stored locally in ~/.one-ai-company-ofch/
          </span>
          <button type="button" className="send-btn" style={{ whiteSpace: "nowrap" }} disabled={saving} onClick={handleSave}>
            {saving ? "Saving…" : "Save settings"}
          </button>
        </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
