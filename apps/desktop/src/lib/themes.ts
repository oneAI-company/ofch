import { api } from "./api";
import { DEFAULT_SIDEBAR_ROW_LAYOUT } from "./sidebarRowLayout";
import type {
  AppearanceMode,
  ChatWidth,
  CustomTheme,
  DeskSettings,
  MonoFontId,
  ThemeMode,
  ThemeSyntaxMap,
  ThemeTokens,
  UiDensity,
  UiFontId,
} from "./types";

export const DEFAULT_APPEARANCE_PATCH: Partial<DeskSettings> = {
  theme: "light",
  appearance_mode: "light",
  theme_light: "light",
  theme_dark: "dark",
  font_sans: "jakarta",
  font_mono: "ibm-plex",
  font_composer: "",
  font_size_ui: 15,
  font_size_code: 13,
  font_size_composer: 15,
  ui_density: "default",
  chat_width: "comfortable",
  sidebar_row_layout: DEFAULT_SIDEBAR_ROW_LAYOUT,
  sidebar_width: 0,
  inspector_width: 0,
  terminal_height: 0,
  terminal_position: "bottom",
  diff_layout: "unified",
  diff_color_scheme: "standard",
  diff_ignore_whitespace: false,
  diff_default_expanded: true,
  auto_open_inspector: false,
};

export function hasNonDefaultAppearance(settings?: DeskSettings | null): boolean {
  if (!settings) return false;
  if ((settings.theme || "light") !== "light") return true;
  if ((settings.appearance_mode || "light") !== "light") return true;
  if ((settings.theme_light || "light") !== "light") return true;
  if ((settings.theme_dark || "dark") !== "dark") return true;
  if ((settings.font_sans || "jakarta") !== "jakarta") return true;
  if ((settings.font_mono || "ibm-plex") !== "ibm-plex") return true;
  if ((settings.font_composer || "") !== "") return true;
  if ((settings.font_size_ui ?? 15) !== 15) return true;
  if ((settings.font_size_code ?? 13) !== 13) return true;
  if ((settings.font_size_composer ?? 15) !== 15) return true;
  if ((settings.ui_density || "default") !== "default") return true;
  if ((settings.chat_width || "comfortable") !== "comfortable") return true;
  if ((settings.sidebar_width ?? 0) > 0) return true;
  if ((settings.inspector_width ?? 0) > 0) return true;
  if ((settings.terminal_height ?? 0) > 0) return true;
  if ((settings.terminal_position || "bottom") !== "bottom") return true;
  if ((settings.diff_layout || "unified") !== "unified") return true;
  if ((settings.diff_color_scheme || "standard") !== "standard") return true;
  if (Boolean(settings.diff_ignore_whitespace)) return true;
  if (settings.diff_default_expanded === false) return true;
  if (Boolean(settings.auto_open_inspector)) return true;
  if (
    settings.sidebar_row_layout &&
    JSON.stringify(settings.sidebar_row_layout) !== JSON.stringify(DEFAULT_SIDEBAR_ROW_LAYOUT)
  ) {
    return true;
  }
  return false;
}

export const THEME_CHANGE_EVENT = "ofch-theme-changed";
const THEME_CACHE_KEY = "ofch_cached_theme_v2";
const TYPO_CACHE_KEY = "ofch_cached_typography_v2";
const CUSTOM_CSS_STYLE_ID = "ofch-custom-theme-css";

export const THEME_CSS_HOOKS: ReadonlyArray<{ selector: string; desc: string }> = [
  { selector: '[data-slot="titlebar"]', desc: "Top window bar" },
  { selector: '[data-slot="sidebar"]', desc: "Projects & threads sidebar" },
  { selector: "[data-thread-item]", desc: "Sidebar thread row" },
  { selector: '[data-slot="chat-header"]', desc: "Active thread header bar" },
  { selector: '[data-workspace-area="conversation"]', desc: "Conversation background area" },
  { selector: '[data-slot="stream"]', desc: "Message stream inner column" },
  { selector: '[data-message-role="user"]', desc: "User message block" },
  { selector: '[data-message-role="assistant"]', desc: "Assistant turn block" },
  { selector: "[data-code-block]", desc: "Fenced code block container" },
  { selector: '[data-slot="composer"]', desc: "Floating composer capsule" },
  { selector: '[data-slot="composer-input"]', desc: "Prompt textarea" },
  { selector: '[data-slot="inspector"]', desc: "Right inspector panel" },
  { selector: '[data-slot="terminal"]', desc: "Bottom terminal drawer" },
  { selector: '[data-slot="settings"]', desc: "Settings page" },
];

export const UI_FONT_OPTIONS: {
  id: UiFontId;
  label: string;
  meta: string;
  stack: string;
}[] = [
  {
    id: "jakarta",
    label: "Plus Jakarta Sans",
    meta: "OFCH default",
    stack: '"Plus Jakarta Sans", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
  },
  {
    id: "inter",
    label: "Inter",
    meta: "crisp UI",
    stack: '"Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
  },
  {
    id: "system",
    label: "SF Pro / System",
    meta: "native macOS",
    stack: '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", sans-serif',
  },
  {
    id: "editorial",
    label: "Newsreader Editorial",
    meta: "book serif",
    stack: '"Newsreader", Georgia, "Times New Roman", serif',
  },
];

export const MONO_FONT_OPTIONS: {
  id: MonoFontId;
  label: string;
  meta: string;
  stack: string;
}[] = [
  {
    id: "ibm-plex",
    label: "IBM Plex Mono",
    meta: "OFCH default",
    stack: '"IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
  {
    id: "jetbrains",
    label: "JetBrains Mono",
    meta: "IDE classic",
    stack: '"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
  {
    id: "fira-code",
    label: "Fira Code",
    meta: "ligatures",
    stack: '"Fira Code", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
  {
    id: "geist-mono",
    label: "Geist Mono",
    meta: "modern minimal",
    stack: '"Geist Mono", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
  {
    id: "system-mono",
    label: "Berkeley / SF Mono",
    meta: "local system",
    stack: '"Berkeley Mono", "SF Mono", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
];

export const DENSITY_OPTIONS: {
  id: UiDensity;
  label: string;
  meta: string;
}[] = [
  { id: "compact", label: "Compact", meta: "tight spacing" },
  { id: "default", label: "Default", meta: "balanced editorial" },
  { id: "comfortable", label: "Comfortable", meta: "airy spacing" },
];

export const CHAT_WIDTH_OPTIONS: {
  id: ChatWidth;
  label: string;
  meta: string;
}[] = [
  { id: "comfortable", label: "Comfortable", meta: "800px · editorial" },
  { id: "wide", label: "Wide", meta: "1080px · spacious" },
  { id: "full", label: "Full", meta: "100% · edge to edge" },
];

export const TOKEN_FIELDS: {
  key: keyof ThemeTokens;
  label: string;
  group: "Surfaces" | "Ink" | "Borders & Accents";
  hint: string;
}[] = [
  { key: "bg_page", label: "Canvas", group: "Surfaces", hint: "Main app background & sidebar" },
  { key: "bg_paper", label: "Paper", group: "Surfaces", hint: "Code blocks, pills & secondary bars" },
  { key: "bg_white", label: "Elevated", group: "Surfaces", hint: "Composer capsule, inputs & menus" },
  { key: "ink_primary", label: "Primary Ink", group: "Ink", hint: "Headings & primary text" },
  { key: "ink_secondary", label: "Secondary Ink", group: "Ink", hint: "Body copy & labels" },
  { key: "ink_muted", label: "Muted Ink", group: "Ink", hint: "Timestamps, metadata & hints" },
  { key: "border_primary", label: "Hairline Border", group: "Borders & Accents", hint: "1px structural hairlines" },
  { key: "accent_pine", label: "Primary Accent", group: "Borders & Accents", hint: "Active states, badges & primary actions" },
  { key: "accent_error", label: "Error Accent", group: "Borders & Accents", hint: "Alerts, errors & destructive actions" },
];

export const BUILTIN_THEMES: CustomTheme[] = [
  {
    id: "light",
    name: "OFCH Light",
    mode: "light",
    description: "Our signature Alabaster Linen & Botanical Pine",
    builtin: true,
    signature: true,
    tokens: {
      bg_page: "#f6f6f2",
      bg_paper: "#fbfbf8",
      bg_white: "#ffffff",
      ink_primary: "#141917",
      ink_secondary: "#313a37",
      ink_muted: "#66706c",
      border_primary: "#c5ccc4",
      accent_pine: "#154236",
      accent_error: "#9e3b2e",
    },
  },
  {
    id: "dark",
    name: "OFCH Dark",
    mode: "dark",
    description: "Our signature Deep Pine Slate & Sage Mint",
    builtin: true,
    signature: true,
    tokens: {
      bg_page: "#111816",
      bg_paper: "#17211e",
      bg_white: "#1c2824",
      ink_primary: "#f4f5f0",
      ink_secondary: "#ccd4cf",
      ink_muted: "#93a09a",
      border_primary: "#303f3a",
      accent_pine: "#76c9ad",
      accent_error: "#df7d6e",
    },
  },
  {
    id: "dracula",
    name: "Dracula",
    mode: "dark",
    description: "Iconic midnight charcoal & vibrant vampire violet",
    builtin: true,
    tokens: {
      bg_page: "#282a36",
      bg_paper: "#21222c",
      bg_white: "#313444",
      ink_primary: "#f8f8f2",
      ink_secondary: "#d6d8e3",
      ink_muted: "#9aa2c6",
      border_primary: "#44475a",
      accent_pine: "#bd93f9",
      accent_error: "#ff5555",
    },
    syntax: {
      comment: { color: "#6272a4", italic: true },
      keyword: { color: "#ff79c6" },
      string: { color: "#f1fa8c" },
      number: { color: "#bd93f9" },
      constant: { color: "#bd93f9" },
      function: { color: "#50fa7b" },
      type: { color: "#8be9fd" },
      property: { color: "#8be9fd" },
      operator: { color: "#ff79c6" },
      tag: { color: "#ff79c6" },
      attribute: { color: "#50fa7b" },
      inserted: { color: "#50fa7b" },
      deleted: { color: "#ff5555" },
      heading: { color: "#bd93f9", bold: true },
    },
  },
  {
    id: "catppuccin-mocha",
    name: "Catppuccin Mocha",
    mode: "dark",
    description: "Soothing pastel mocha & lavender mauve",
    builtin: true,
    tokens: {
      bg_page: "#1e1e2e",
      bg_paper: "#181825",
      bg_white: "#26263a",
      ink_primary: "#cdd6f4",
      ink_secondary: "#bac2de",
      ink_muted: "#9399b2",
      border_primary: "#45475a",
      accent_pine: "#cba6f7",
      accent_error: "#f38ba8",
    },
    syntax: {
      comment: { color: "#6c7086", italic: true },
      keyword: { color: "#cba6f7" },
      string: { color: "#a6e3a1" },
      number: { color: "#fab387" },
      constant: { color: "#fab387" },
      function: { color: "#89b4fa" },
      type: { color: "#f9e2af" },
      property: { color: "#89dceb" },
      operator: { color: "#94e2d5" },
      tag: { color: "#f38ba8" },
      attribute: { color: "#f9e2af" },
      inserted: { color: "#a6e3a1" },
      deleted: { color: "#f38ba8" },
      heading: { color: "#cba6f7", bold: true },
    },
  },
  {
    id: "one-dark-pro",
    name: "One Dark Pro",
    mode: "dark",
    description: "Atom & VS Code classic charcoal & electric blue",
    builtin: true,
    tokens: {
      bg_page: "#282c34",
      bg_paper: "#21252b",
      bg_white: "#2f343f",
      ink_primary: "#e6ebf4",
      ink_secondary: "#abb2bf",
      ink_muted: "#7f8796",
      border_primary: "#3e4451",
      accent_pine: "#61afef",
      accent_error: "#e06c75",
    },
    syntax: {
      comment: { color: "#7f848e", italic: true },
      keyword: { color: "#c678dd" },
      string: { color: "#98c379" },
      number: { color: "#d19a66" },
      constant: { color: "#d19a66" },
      function: { color: "#61afef" },
      type: { color: "#e5c07b" },
      property: { color: "#e06c75" },
      operator: { color: "#56b6c2" },
      tag: { color: "#e06c75" },
      attribute: { color: "#d19a66" },
      inserted: { color: "#98c379" },
      deleted: { color: "#e06c75" },
      heading: { color: "#61afef", bold: true },
    },
  },
  {
    id: "tokyo-night",
    name: "Tokyo Night",
    mode: "dark",
    description: "Deep Tokyo indigo & crisp periwinkle neon",
    builtin: true,
    tokens: {
      bg_page: "#1a1b26",
      bg_paper: "#16161e",
      bg_white: "#222436",
      ink_primary: "#c0caf5",
      ink_secondary: "#a9b1d6",
      ink_muted: "#787c99",
      border_primary: "#343a59",
      accent_pine: "#7aa2f7",
      accent_error: "#f7768e",
    },
    syntax: {
      comment: { color: "#565f89", italic: true },
      keyword: { color: "#bb9af7" },
      string: { color: "#9ece6a" },
      number: { color: "#ff9e64" },
      constant: { color: "#ff9e64" },
      function: { color: "#7aa2f7" },
      type: { color: "#2ac3de" },
      property: { color: "#73daca" },
      operator: { color: "#89ddff" },
      tag: { color: "#f7768e" },
      attribute: { color: "#bb9af7" },
      inserted: { color: "#9ece6a" },
      deleted: { color: "#f7768e" },
      heading: { color: "#7aa2f7", bold: true },
    },
  },
  {
    id: "gruvbox-dark",
    name: "Gruvbox Dark",
    mode: "dark",
    description: "Retro roasted umber & warm ochre gold",
    builtin: true,
    tokens: {
      bg_page: "#282828",
      bg_paper: "#1d2021",
      bg_white: "#32302f",
      ink_primary: "#ebdbb2",
      ink_secondary: "#d5c4a1",
      ink_muted: "#a89984",
      border_primary: "#504945",
      accent_pine: "#fabd2f",
      accent_error: "#fb4934",
    },
    syntax: {
      comment: { color: "#928374", italic: true },
      keyword: { color: "#fb4934" },
      string: { color: "#b8bb26" },
      number: { color: "#d3869b" },
      constant: { color: "#d3869b" },
      function: { color: "#fabd2f" },
      type: { color: "#8ec07c" },
      property: { color: "#83a598" },
      operator: { color: "#fe8019" },
      tag: { color: "#fb4934" },
      attribute: { color: "#fabd2f" },
      inserted: { color: "#b8bb26" },
      deleted: { color: "#fb4934" },
      heading: { color: "#fabd2f", bold: true },
    },
  },
  {
    id: "nord-frost",
    name: "Nord",
    mode: "dark",
    description: "Arctic polar slate & glacier frost blue",
    builtin: true,
    tokens: {
      bg_page: "#2e3440",
      bg_paper: "#272c36",
      bg_white: "#3b4252",
      ink_primary: "#eceff4",
      ink_secondary: "#d8dee9",
      ink_muted: "#9aa5b8",
      border_primary: "#4c566a",
      accent_pine: "#88c0d0",
      accent_error: "#bf616a",
    },
    syntax: {
      comment: { color: "#616e88", italic: true },
      keyword: { color: "#81a1c1" },
      string: { color: "#a3be8c" },
      number: { color: "#b48ead" },
      constant: { color: "#b48ead" },
      function: { color: "#88c0d0" },
      type: { color: "#8fbcbb" },
      property: { color: "#88c0d0" },
      operator: { color: "#81a1c1" },
      tag: { color: "#81a1c1" },
      attribute: { color: "#8fbcbb" },
      inserted: { color: "#a3be8c" },
      deleted: { color: "#bf616a" },
      heading: { color: "#88c0d0", bold: true },
    },
  },
  {
    id: "rose-pine",
    name: "Rosé Pine",
    mode: "dark",
    description: "Velvet plum charcoal & dusty rose",
    builtin: true,
    tokens: {
      bg_page: "#191724",
      bg_paper: "#1f1d2e",
      bg_white: "#26233a",
      ink_primary: "#e0def4",
      ink_secondary: "#c4c0dc",
      ink_muted: "#908caa",
      border_primary: "#3b3752",
      accent_pine: "#ebbcba",
      accent_error: "#eb6f92",
    },
    syntax: {
      comment: { color: "#6e6a86", italic: true },
      keyword: { color: "#31748f" },
      string: { color: "#f6c177" },
      number: { color: "#c4a7e7" },
      constant: { color: "#ebbcba" },
      function: { color: "#ebbcba" },
      type: { color: "#9ccfd8" },
      property: { color: "#9ccfd8" },
      operator: { color: "#908caa" },
      tag: { color: "#9ccfd8" },
      attribute: { color: "#c4a7e7" },
      inserted: { color: "#9ccfd8" },
      deleted: { color: "#eb6f92" },
      heading: { color: "#ebbcba", bold: true },
    },
  },
  {
    id: "solarized-linen",
    name: "Solarized Light",
    mode: "light",
    description: "Classic Ethan Schoonover cream & ocean cyan",
    builtin: true,
    tokens: {
      bg_page: "#fdf6e3",
      bg_paper: "#eee8d5",
      bg_white: "#fffcf2",
      ink_primary: "#073642",
      ink_secondary: "#2f535d",
      ink_muted: "#657b83",
      border_primary: "#cdc5b0",
      accent_pine: "#268bd2",
      accent_error: "#dc322f",
    },
  },
  {
    id: "paper-sepia",
    name: "Archival Sepia",
    mode: "light",
    description: "Warm book parchment & burnt sienna",
    builtin: true,
    tokens: {
      bg_page: "#f4efe6",
      bg_paper: "#faf6ef",
      bg_white: "#fffdf9",
      ink_primary: "#211a14",
      ink_secondary: "#43382e",
      ink_muted: "#77685a",
      border_primary: "#cfc4b4",
      accent_pine: "#9a4326",
      accent_error: "#b3362a",
    },
  },
  {
    id: "swiss-editorial",
    name: "Swiss Editorial",
    mode: "light",
    description: "Crisp gallery white & cobalt ink",
    builtin: true,
    tokens: {
      bg_page: "#f7f8fa",
      bg_paper: "#fcfcfd",
      bg_white: "#ffffff",
      ink_primary: "#101318",
      ink_secondary: "#333a45",
      ink_muted: "#646e7d",
      border_primary: "#c8ced8",
      accent_pine: "#1d4ed8",
      accent_error: "#c4322b",
    },
  },
];

export function normalizeHex(raw: string): string | null {
  const s = (raw || "").trim();
  if (!s.startsWith("#")) return null;
  const h = s.slice(1);
  if (/^[0-9a-fA-F]{3}$/.test(h)) {
    return `#${h[0]}${h[0]}${h[1]}${h[1]}${h[2]}${h[2]}`.toLowerCase();
  }
  if (/^[0-9a-fA-F]{6}$/.test(h)) {
    return `#${h.toLowerCase()}`;
  }
  if (/^[0-9a-fA-F]{8}$/.test(h)) {
    return `#${h.slice(0, 6).toLowerCase()}`;
  }
  return null;
}

export function hexToRgb(hex: string): [number, number, number] {
  const clean = normalizeHex(hex) || "#000000";
  return [
    parseInt(clean.slice(1, 3), 16),
    parseInt(clean.slice(3, 5), 16),
    parseInt(clean.slice(5, 7), 16),
  ];
}

export function rgbToHex(r: number, g: number, b: number): string {
  const clamp = (n: number) => Math.max(0, Math.min(255, Math.round(n)));
  return (
    "#" +
    [clamp(r), clamp(g), clamp(b)]
      .map((v) => v.toString(16).padStart(2, "0"))
      .join("")
  );
}

export function mixHex(hexA: string, hexB: string, weightB: number): string {
  const [r1, g1, b1] = hexToRgb(hexA);
  const [r2, g2, b2] = hexToRgb(hexB);
  const w = Math.max(0, Math.min(1, weightB));
  return rgbToHex(r1 + (r2 - r1) * w, g1 + (g2 - g1) * w, b1 + (b2 - b1) * w);
}

export function hexToRgba(hex: string, alpha: number): string {
  const [r, g, b] = hexToRgb(hex);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

export function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map((c) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrastRatio(hexA: string, hexB: string): number {
  const l1 = relativeLuminance(hexA);
  const l2 = relativeLuminance(hexB);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

export function pickOnAccentColor(accentHex: string): string {
  const lum = relativeLuminance(accentHex);
  return lum > 0.36 ? "#0e1513" : "#ffffff";
}

export function detectModeFromBg(bgHex: string): ThemeMode {
  return relativeLuminance(bgHex) < 0.24 ? "dark" : "light";
}

export function harmonizeTokensFromSeeds(
  bgPage: string,
  inkPrimary: string,
  accentPine: string,
  accentError?: string,
): { mode: ThemeMode; tokens: ThemeTokens } {
  const mode = detectModeFromBg(bgPage);
  const isDark = mode === "dark";
  const bg_paper = isDark ? mixHex(bgPage, "#ffffff", 0.045) : mixHex(bgPage, "#ffffff", 0.55);
  const bg_white = isDark ? mixHex(bgPage, "#ffffff", 0.085) : "#ffffff";
  const ink_secondary = mixHex(inkPrimary, bgPage, isDark ? 0.17 : 0.16);
  const ink_muted = mixHex(inkPrimary, bgPage, isDark ? 0.42 : 0.39);
  const border_primary = mixHex(bgPage, inkPrimary, isDark ? 0.18 : 0.2);
  const err = accentError && normalizeHex(accentError)
    ? normalizeHex(accentError)!
    : isDark
      ? "#df7d6e"
      : "#9e3b2e";

  return {
    mode,
    tokens: {
      bg_page: normalizeHex(bgPage) || (isDark ? "#111816" : "#f6f6f2"),
      bg_paper,
      bg_white,
      ink_primary: normalizeHex(inkPrimary) || (isDark ? "#f4f5f0" : "#141917"),
      ink_secondary,
      ink_muted,
      border_primary,
      accent_pine: normalizeHex(accentPine) || (isDark ? "#76c9ad" : "#154236"),
      accent_error: err,
    },
  };
}

function computeAccessibleSoftInk(inkMuted: string, inkPrimary: string, bgPage: string, isDark: boolean): string {
  const targetRatio = 4.5;
  const softened = mixHex(inkMuted, bgPage, isDark ? 0.14 : 0.1);
  if (contrastRatio(softened, bgPage) >= targetRatio) return softened;
  if (contrastRatio(inkMuted, bgPage) >= targetRatio) return inkMuted;
  for (const w of [0.1, 0.18, 0.26]) {
    const candidate = mixHex(inkMuted, inkPrimary, w);
    if (contrastRatio(candidate, bgPage) >= targetRatio) return candidate;
  }
  return mixHex(inkMuted, inkPrimary, 0.26);
}

// ── Client-side Safe CSS Guard (mirrors Rust sanitizer) ──────────────────────

function decodeCssEscapes(css: string): string {
  return css.replace(/\\([0-9a-fA-F]{1,6})[ \t\n\r\f]?|\\(.)/g, (_, hex?: string, ch?: string) => {
    if (hex) {
      const code = Math.min(parseInt(hex, 16), 0x10ffff);
      try {
        return String.fromCodePoint(code);
      } catch {
        return "";
      }
    }
    return ch ?? "";
  });
}

function stripCssComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, " ");
}

export function themeCssLoadsRemoteFiles(css: string): boolean {
  if (!css) return false;
  const norm = decodeCssEscapes(stripCssComments(css)).toLowerCase();
  if (/@import\b|@font-face\b|image-set\(/i.test(norm)) return true;
  if (/(?<![a-z0-9_-])src\(/i.test(norm)) return true;
  const urlRe = /(?<![a-z0-9_-])url\(([^)]*)/gi;
  let m: RegExpExecArray | null;
  while ((m = urlRe.exec(norm)) !== null) {
    const target = (m[1] || "").trim().replace(/^["']/, "").trim();
    if (!target.startsWith("#") && !target.startsWith("data:image/")) {
      return true;
    }
  }
  return false;
}

export function sanitizeThemeCssClient(css?: string): string {
  const raw = (css || "").trim().slice(0, 100_000);
  if (!raw) return "";
  if (!themeCssLoadsRemoteFiles(raw)) return raw;
  // Filter out individual declarations/rules that attempt external fetches
  return raw
    .split(/(?=[;{}])/)
    .filter((chunk) => !themeCssLoadsRemoteFiles(chunk))
    .join("")
    .trim();
}

function buildSyntaxCssVariables(theme: CustomTheme): Record<string, string> {
  const isDark = theme.mode === "dark";
  const t = theme.tokens;
  const defaults: Record<string, string> = isDark
    ? {
        comment: t.ink_muted,
        keyword: t.accent_pine,
        string: "#a3d9a5",
        number: "#e5b567",
        constant: "#c792ea",
        function: "#82aaff",
        type: "#89ddff",
        property: "#80cbc4",
        operator: t.ink_secondary,
        tag: t.accent_error,
        attribute: "#ffcb6b",
        inserted: "#9ece6a",
        deleted: t.accent_error,
        heading: t.accent_pine,
      }
    : {
        comment: t.ink_muted,
        keyword: t.accent_pine,
        string: "#2a6f4e",
        number: "#9a5b13",
        constant: "#6b3fa0",
        function: "#1d4ed8",
        type: "#0f766e",
        property: "#0e5a6f",
        operator: t.ink_secondary,
        tag: t.accent_error,
        attribute: "#854d0e",
        inserted: "#166534",
        deleted: t.accent_error,
        heading: t.accent_pine,
      };

  const syn: ThemeSyntaxMap = theme.syntax || {};
  const vars: Record<string, string> = {};
  for (const [key, fallback] of Object.entries(defaults)) {
    const entry = syn[key];
    const color = entry?.color && normalizeHex(entry.color) ? normalizeHex(entry.color)! : fallback;
    vars[`--syn-${key}`] = color;
    if (key === "comment") {
      vars["--syn-comment-style"] = entry?.italic === false ? "normal" : "italic";
    }
  }
  return vars;
}

export function buildCssVariables(theme: CustomTheme): Record<string, string> {
  const t = theme.tokens;
  const isDark = theme.mode === "dark";

  const bgHover = hexToRgba(t.ink_primary, isDark ? 0.05 : 0.04);
  const inkSoft = computeAccessibleSoftInk(t.ink_muted, t.ink_primary, t.bg_page, isDark);
  const borderSecondary = mixHex(t.border_primary, t.bg_page, isDark ? 0.36 : 0.45);
  const borderFaint = mixHex(t.border_primary, t.bg_page, isDark ? 0.64 : 0.72);
  const accentHover = isDark
    ? mixHex(t.accent_pine, "#ffffff", 0.16)
    : mixHex(t.accent_pine, "#000000", 0.18);
  const accentSoft = hexToRgba(t.accent_pine, isDark ? 0.13 : 0.085);
  const accentFocus = hexToRgba(t.accent_pine, isDark ? 0.16 : 0.11);
  const errorSoft = hexToRgba(t.accent_error, isDark ? 0.15 : 0.09);
  const inkOnAccent = pickOnAccentColor(t.accent_pine);

  return {
    "--bg-page": t.bg_page,
    "--bg-paper": t.bg_paper,
    "--bg-white": t.bg_white,
    "--bg-hover": bgHover,
    "--ink-primary": t.ink_primary,
    "--ink-secondary": t.ink_secondary,
    "--ink-muted": t.ink_muted,
    "--ink-soft": inkSoft,
    "--ink-on-accent": inkOnAccent,
    "--border-primary": t.border_primary,
    "--border-secondary": borderSecondary,
    "--border-faint": borderFaint,
    "--accent-pine": t.accent_pine,
    "--accent-pine-hover": accentHover,
    "--accent-pine-soft": accentSoft,
    "--accent-focus-ring": accentFocus,
    "--accent-error": t.accent_error,
    "--accent-error-soft": errorSoft,
    ...buildSyntaxCssVariables(theme),
  };
}

export function getAllThemes(customThemes?: CustomTheme[]): CustomTheme[] {
  const custom = Array.isArray(customThemes) ? customThemes : [];
  const builtinIds = new Set(BUILTIN_THEMES.map((t) => t.id));
  const filteredCustom = custom.filter((t) => t && t.id && !builtinIds.has(t.id));
  return [...BUILTIN_THEMES, ...filteredCustom];
}

export function resolveActiveTheme(themeId?: string, customThemes?: CustomTheme[]): CustomTheme {
  const all = getAllThemes(customThemes);
  const wanted = (themeId || "light").trim();
  return all.find((t) => t.id === wanted) || BUILTIN_THEMES[0];
}

/**
 * Resolve the effective theme respecting `appearance_mode` (`system` | `light` | `dark`)
 * and paired `theme_light` / `theme_dark` halves, while staying backward-compatible with `theme`.
 */
export function resolveEffectiveTheme(
  settings: Pick<DeskSettings, "theme" | "appearance_mode" | "theme_light" | "theme_dark" | "custom_themes"> | null | undefined,
  osPrefersDark: boolean,
): CustomTheme {
  if (!settings) return BUILTIN_THEMES[0];
  const all = getAllThemes(settings.custom_themes);
  const mode: AppearanceMode =
    settings.appearance_mode === "system" ||
    settings.appearance_mode === "dark" ||
    settings.appearance_mode === "light"
      ? settings.appearance_mode
      : resolveActiveTheme(settings.theme, settings.custom_themes).mode;

  if (mode === "system") {
    const targetId = osPrefersDark
      ? settings.theme_dark || "dark"
      : settings.theme_light || "light";
    return all.find((t) => t.id === targetId) || (osPrefersDark ? BUILTIN_THEMES[1] : BUILTIN_THEMES[0]);
  }
  // Explicit light or dark: prefer `settings.theme` if it matches the selected mode, otherwise paired half
  const direct = all.find((t) => t.id === settings.theme);
  if (direct && direct.mode === mode) return direct;
  const pairedId = mode === "dark" ? settings.theme_dark || "dark" : settings.theme_light || "light";
  return all.find((t) => t.id === pairedId) || direct || (mode === "dark" ? BUILTIN_THEMES[1] : BUILTIN_THEMES[0]);
}

function quoteCssFontFamily(raw: string): string {
  return raw
    .split(",")
    .map((part) => part.trim().replace(/[;"'{}()<>\\]/g, ""))
    .filter(Boolean)
    .map((name) => (/^[a-zA-Z][a-zA-Z0-9-]*$/.test(name) ? name : `"${name}"`))
    .join(", ");
}

export function resolveUiFontStack(idOrName?: string): string {
  const val = (idOrName || "jakarta").trim();
  const preset = UI_FONT_OPTIONS.find((f) => f.id === val);
  if (preset) return preset.stack;
  const quoted = quoteCssFontFamily(val);
  return quoted
    ? `${quoted}, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif`
    : UI_FONT_OPTIONS[0].stack;
}

export function resolveMonoFontStack(idOrName?: string): string {
  const val = (idOrName || "ibm-plex").trim();
  const preset = MONO_FONT_OPTIONS.find((f) => f.id === val);
  if (preset) return preset.stack;
  const quoted = quoteCssFontFamily(val);
  return quoted
    ? `${quoted}, ui-monospace, SFMono-Regular, Menlo, monospace`
    : MONO_FONT_OPTIONS[0].stack;
}

export function resolveComposerFontStack(idOrName?: string): string {
  const val = (idOrName || "").trim();
  if (!val) return "var(--font-sans)";
  if (val === "__mono__") return "var(--font-mono)";
  const uiPreset = UI_FONT_OPTIONS.find((f) => f.id === val);
  if (uiPreset) return uiPreset.stack;
  const monoPreset = MONO_FONT_OPTIONS.find((f) => f.id === val);
  if (monoPreset) return monoPreset.stack;
  const quoted = quoteCssFontFamily(val);
  return quoted ? `${quoted}, var(--font-sans)` : "var(--font-sans)";
}

export function applyTypographyAndDensity(
  opts: {
    fontSans?: UiFontId;
    fontMono?: MonoFontId;
    fontComposer?: string;
    fontSizeUi?: number;
    fontSizeCode?: number;
    fontSizeComposer?: number;
    density?: UiDensity;
    chatWidth?: ChatWidth;
    sidebarWidth?: number;
    inspectorWidth?: number;
    terminalHeight?: number;
  },
  persistCache = true,
): void {
  const root = document.documentElement;
  const density: UiDensity =
    opts.density === "compact" || opts.density === "comfortable" ? opts.density : "default";
  const chatWidth: ChatWidth =
    opts.chatWidth === "wide" || opts.chatWidth === "full" ? opts.chatWidth : "comfortable";

  const uiPx = Number.isFinite(opts.fontSizeUi) ? Math.max(12, Math.min(20, Math.round(opts.fontSizeUi!))) : null;
  const codePx = Number.isFinite(opts.fontSizeCode) ? Math.max(11, Math.min(20, Math.round(opts.fontSizeCode!))) : 13;
  const compPx = Number.isFinite(opts.fontSizeComposer) ? Math.max(12, Math.min(22, Math.round(opts.fontSizeComposer!))) : null;
  const sbPx = Number.isFinite(opts.sidebarWidth) && (opts.sidebarWidth || 0) > 0 ? Math.max(180, Math.min(480, Math.round(opts.sidebarWidth!))) : 0;
  const inspPx = Number.isFinite(opts.inspectorWidth) && (opts.inspectorWidth || 0) > 0 ? Math.max(300, Math.min(860, Math.round(opts.inspectorWidth!))) : 0;
  const termPx = Number.isFinite(opts.terminalHeight) && (opts.terminalHeight || 0) > 0 ? Math.max(120, Math.min(560, Math.round(opts.terminalHeight!))) : 0;

  root.style.setProperty("--font-sans", resolveUiFontStack(opts.fontSans));
  root.style.setProperty("--font-mono", resolveMonoFontStack(opts.fontMono));
  root.style.setProperty("--font-composer", resolveComposerFontStack(opts.fontComposer));
  root.setAttribute("data-density", density);
  root.setAttribute("data-chat-width", chatWidth);

  if (uiPx !== null) {
    root.style.setProperty("--ui-font-size", `${uiPx}px`);
  } else {
    root.style.removeProperty("--ui-font-size");
  }
  root.style.setProperty("--code-font-size", `${codePx}px`);
  if (compPx !== null) {
    root.style.setProperty("--composer-font-size", `${compPx}px`);
  } else {
    root.style.removeProperty("--composer-font-size");
  }
  if (sbPx > 0) root.style.setProperty("--sidebar-w", `${sbPx}px`);
  else root.style.removeProperty("--sidebar-w");
  if (inspPx > 0) root.style.setProperty("--inspector-w", `${inspPx}px`);
  else root.style.removeProperty("--inspector-w");
  if (termPx > 0) root.style.setProperty("--terminal-h", `${termPx}px`);
  else root.style.removeProperty("--terminal-h");

  if (persistCache) {
    try {
      localStorage.setItem(
        TYPO_CACHE_KEY,
        JSON.stringify({
          fontSans: opts.fontSans || "jakarta",
          fontMono: opts.fontMono || "ibm-plex",
          fontComposer: opts.fontComposer || "",
          fontSizeUi: uiPx,
          fontSizeCode: codePx,
          fontSizeComposer: compPx,
          density,
          chatWidth,
          sidebarWidth: sbPx,
          inspectorWidth: inspPx,
          terminalHeight: termPx,
        }),
      );
    } catch {
      /* ignore storage errors */
    }
  }
}

let activeBgBlobUrl: string | null = null;
let bgLoadGen = 0;

function applyCustomThemeCssElement(css?: string): void {
  const safe = sanitizeThemeCssClient(css);
  let styleEl = document.getElementById(CUSTOM_CSS_STYLE_ID) as HTMLStyleElement | null;
  if (!safe) {
    styleEl?.remove();
    return;
  }
  if (!styleEl) {
    styleEl = document.createElement("style");
    styleEl.id = CUSTOM_CSS_STYLE_ID;
    document.head.appendChild(styleEl);
  }
  if (styleEl.textContent !== safe) {
    styleEl.textContent = safe;
  }
}

function syncThemeBackgroundImage(theme: CustomTheme): void {
  const root = document.documentElement;
  const gen = ++bgLoadGen;
  if (!theme.background_image) {
    if (activeBgBlobUrl) {
      URL.revokeObjectURL(activeBgBlobUrl);
      activeBgBlobUrl = null;
    }
    root.style.removeProperty("--theme-background-image");
    return;
  }
  void api.themeBackgroundBlobUrl(theme.id).then((blobUrl) => {
    if (gen !== bgLoadGen) {
      if (blobUrl) URL.revokeObjectURL(blobUrl);
      return;
    }
    if (activeBgBlobUrl) {
      URL.revokeObjectURL(activeBgBlobUrl);
    }
    activeBgBlobUrl = blobUrl;
    if (blobUrl) {
      root.style.setProperty("--theme-background-image", `url("${blobUrl}")`);
    } else {
      root.style.removeProperty("--theme-background-image");
    }
  });
}

export function hydrateCachedTheme(): void {
  try {
    const raw = localStorage.getItem(THEME_CACHE_KEY);
    if (raw) {
      const cached = JSON.parse(raw) as {
        id?: string;
        mode?: string;
        vars?: Record<string, string>;
        css?: string;
      };
      if (cached && typeof cached === "object") {
        const root = document.documentElement;
        if (cached.mode === "dark" || cached.mode === "light") {
          root.setAttribute("data-theme", cached.mode);
          root.style.colorScheme = cached.mode;
        }
        if (typeof cached.id === "string") {
          root.setAttribute("data-theme-id", cached.id);
        }
        if (cached.vars && typeof cached.vars === "object") {
          for (const [k, v] of Object.entries(cached.vars)) {
            if (k.startsWith("--") && typeof v === "string") {
              root.style.setProperty(k, v);
            }
          }
        }
        if (typeof cached.css === "string") {
          applyCustomThemeCssElement(cached.css);
        }
      }
    }
  } catch {
    /* ignore storage errors */
  }
  try {
    const rawTypo = localStorage.getItem(TYPO_CACHE_KEY);
    if (rawTypo) {
      const typo = JSON.parse(rawTypo) as {
        fontSans?: UiFontId;
        fontMono?: MonoFontId;
        fontComposer?: string;
        fontSizeUi?: number;
        fontSizeCode?: number;
        fontSizeComposer?: number;
        density?: UiDensity;
        chatWidth?: ChatWidth;
        sidebarWidth?: number;
        inspectorWidth?: number;
        terminalHeight?: number;
      };
      if (typo && typeof typo === "object") {
        applyTypographyAndDensity(typo, false);
      }
    }
  } catch {
    /* ignore storage errors */
  }
}

export function applyThemeToDocument(theme: CustomTheme, persistCache = true): void {
  const root = document.documentElement;
  const vars = buildCssVariables(theme);
  root.setAttribute("data-theme", theme.mode);
  root.setAttribute("data-theme-id", theme.id);
  root.style.colorScheme = theme.mode;
  for (const [k, v] of Object.entries(vars)) {
    root.style.setProperty(k, v);
  }
  applyCustomThemeCssElement(theme.css);
  syncThemeBackgroundImage(theme);
  if (persistCache) {
    try {
      localStorage.setItem(
        THEME_CACHE_KEY,
        JSON.stringify({
          id: theme.id,
          mode: theme.mode,
          vars,
          css: sanitizeThemeCssClient(theme.css),
        }),
      );
    } catch {
      /* ignore storage errors */
    }
  }
  window.dispatchEvent(new CustomEvent(THEME_CHANGE_EVENT, { detail: theme }));
}

export function makeCustomThemeId(name: string, existingIds: Set<string>): string {
  const slug =
    name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 36) || "theme";
  let candidate = `custom-${slug}`;
  let idx = 2;
  while (existingIds.has(candidate)) {
    candidate = `custom-${slug}-${idx}`;
    idx += 1;
  }
  return candidate;
}

export function exportThemeJson(theme: CustomTheme): string {
  const payload: Record<string, unknown> = {
    schema: "ofch-theme/v1",
    name: theme.name,
    mode: theme.mode,
    description: theme.description || "",
    tokens: theme.tokens,
  };
  if (theme.css?.trim()) payload.css = theme.css;
  if (theme.syntax && Object.keys(theme.syntax).length > 0) payload.syntax = theme.syntax;
  if (theme.collection) payload.collection = theme.collection;
  return JSON.stringify(payload, null, 2);
}

/** Detect whether raw JSON/JSONC text looks like a VS Code color theme (rather than OFCH native schema). */
export function looksLikeVsCodeTheme(raw: string): boolean {
  return /"colors"\s*:\s*\{/.test(raw) && !/"tokens"\s*:\s*\{/.test(raw);
}

export function parseImportedThemeJson(
  raw: string,
  existingIds: Set<string>,
): { ok: true; theme: CustomTheme } | { ok: false; error: string } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { ok: false, error: "Invalid JSON syntax." };
  }
  if (!parsed || typeof parsed !== "object") {
    return { ok: false, error: "Theme JSON must be an object." };
  }
  const obj = parsed as Record<string, unknown>;
  const name = typeof obj.name === "string" ? obj.name.trim().slice(0, 64) : "";
  if (!name) {
    return { ok: false, error: 'Theme JSON is missing a non-empty "name" field.' };
  }

  let tokens: ThemeTokens;
  let mode: ThemeMode;

  const tokensObj = obj.tokens as Record<string, unknown> | undefined;
  if (tokensObj && typeof tokensObj === "object") {
    const out = {} as ThemeTokens;
    for (const field of TOKEN_FIELDS) {
      const val = tokensObj[field.key];
      const hex = typeof val === "string" ? normalizeHex(val) : null;
      if (!hex) {
        return {
          ok: false,
          error: `Invalid or missing hex color for tokens.${field.key} (expected #RRGGBB).`,
        };
      }
      out[field.key] = hex;
    }
    tokens = out;
    mode =
      obj.mode === "dark" || obj.mode === "light"
        ? obj.mode
        : detectModeFromBg(tokens.bg_page);
  } else if (typeof obj.canvas === "string" && typeof obj.accent === "string") {
    const bg = normalizeHex(obj.canvas);
    const acc = normalizeHex(obj.accent);
    if (!bg || !acc) {
      return { ok: false, error: "Minimal seed theme needs valid hex colors for canvas and accent." };
    }
    const autoMode = detectModeFromBg(bg);
    const ink =
      typeof obj.ink === "string" && normalizeHex(obj.ink)
        ? normalizeHex(obj.ink)!
        : autoMode === "dark"
          ? "#f0f2ee"
          : "#141917";
    const err = typeof obj.error === "string" ? normalizeHex(obj.error) || undefined : undefined;
    const harm = harmonizeTokensFromSeeds(bg, ink, acc, err);
    tokens = harm.tokens;
    mode = obj.mode === "dark" || obj.mode === "light" ? obj.mode : harm.mode;
  } else {
    return { ok: false, error: 'Theme JSON needs either a "tokens" object or "canvas" + "accent" seed colors.' };
  }

  const description =
    typeof obj.description === "string" ? obj.description.trim().slice(0, 120) : "";
  const css = typeof obj.css === "string" ? sanitizeThemeCssClient(obj.css) : undefined;
  const syntax =
    obj.syntax && typeof obj.syntax === "object" && !Array.isArray(obj.syntax)
      ? (obj.syntax as ThemeSyntaxMap)
      : undefined;

  const id = makeCustomThemeId(name, existingIds);
  return {
    ok: true,
    theme: {
      id,
      name,
      mode,
      description: description || undefined,
      css: css || undefined,
      syntax,
      tokens,
    },
  };
}
