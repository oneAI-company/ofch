import type {
  CustomTheme,
  MonoFontId,
  ThemeMode,
  ThemeTokens,
  UiDensity,
  UiFontId,
} from "./types";

export const THEME_CHANGE_EVENT = "ofch-theme-changed";
const THEME_CACHE_KEY = "ofch_cached_theme_v1";
const TYPO_CACHE_KEY = "ofch_cached_typography_v1";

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
  { id: "compact", label: "Compact", meta: "14px · tight" },
  { id: "default", label: "Default", meta: "15.5px · editorial" },
  { id: "comfortable", label: "Comfortable", meta: "16.5px · airy" },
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
  // ── Signature One AI Company / OFCH Themes ───────────────────────────────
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

  // ── Top 5 Most Famous Developer Themes ───────────────────────────────────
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
  },

  // ── Additional Curated Editorial & Classic Presets ───────────────────────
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

/**
 * Derive balanced surface, ink, and border tokens from 3 seed colors
 * (Canvas, Primary Ink, Primary Accent) + Error Accent.
 */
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
  if (contrastRatio(softened, bgPage) >= targetRatio) {
    return softened;
  }
  if (contrastRatio(inkMuted, bgPage) >= targetRatio) {
    return inkMuted;
  }
  // Nudge gently toward primary ink when muted ink itself sits slightly under 4.5:1
  for (const w of [0.1, 0.18, 0.26]) {
    const candidate = mixHex(inkMuted, inkPrimary, w);
    if (contrastRatio(candidate, bgPage) >= targetRatio) {
      return candidate;
    }
  }
  return mixHex(inkMuted, inkPrimary, 0.26);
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

export function applyTypographyAndDensity(
  opts: {
    fontSans?: UiFontId;
    fontMono?: MonoFontId;
    density?: UiDensity;
  },
  persistCache = true,
): void {
  const root = document.documentElement;
  const sans = UI_FONT_OPTIONS.find((f) => f.id === opts.fontSans) || UI_FONT_OPTIONS[0];
  const mono = MONO_FONT_OPTIONS.find((f) => f.id === opts.fontMono) || MONO_FONT_OPTIONS[0];
  const density: UiDensity =
    opts.density === "compact" || opts.density === "comfortable" ? opts.density : "default";

  root.style.setProperty("--font-sans", sans.stack);
  root.style.setProperty("--font-mono", mono.stack);
  root.setAttribute("data-density", density);

  if (persistCache) {
    try {
      localStorage.setItem(
        TYPO_CACHE_KEY,
        JSON.stringify({ fontSans: sans.id, fontMono: mono.id, density }),
      );
    } catch {
      /* ignore storage errors */
    }
  }
}

export function hydrateCachedTheme(): void {
  try {
    const raw = localStorage.getItem(THEME_CACHE_KEY);
    if (raw) {
      const cached = JSON.parse(raw) as {
        id?: string;
        mode?: string;
        vars?: Record<string, string>;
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
        density?: UiDensity;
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
  if (persistCache) {
    try {
      localStorage.setItem(
        THEME_CACHE_KEY,
        JSON.stringify({ id: theme.id, mode: theme.mode, vars }),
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
  const payload = {
    schema: "ofch-theme/v1",
    name: theme.name,
    mode: theme.mode,
    description: theme.description || "",
    tokens: theme.tokens,
  };
  return JSON.stringify(payload, null, 2);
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
    return { ok: false, error: "Theme JSON is missing a non-empty \"name\" field." };
  }
  const tokensObj = obj.tokens as Record<string, unknown> | undefined;
  if (!tokensObj || typeof tokensObj !== "object") {
    return { ok: false, error: "Theme JSON is missing a \"tokens\" object." };
  }

  const tokens = {} as ThemeTokens;
  for (const field of TOKEN_FIELDS) {
    const val = tokensObj[field.key];
    const hex = typeof val === "string" ? normalizeHex(val) : null;
    if (!hex) {
      return {
        ok: false,
        error: `Invalid or missing hex color for tokens.${field.key} (expected #RRGGBB).`,
      };
    }
    tokens[field.key] = hex;
  }

  const mode: ThemeMode =
    obj.mode === "dark" || obj.mode === "light"
      ? obj.mode
      : detectModeFromBg(tokens.bg_page);
  const description =
    typeof obj.description === "string" ? obj.description.trim().slice(0, 120) : "";

  const id = makeCustomThemeId(name, existingIds);
  return {
    ok: true,
    theme: {
      id,
      name,
      mode,
      description: description || undefined,
      tokens,
    },
  };
}
