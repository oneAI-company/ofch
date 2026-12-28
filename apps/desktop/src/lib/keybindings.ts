import type { KeybindingRule } from "./types";

export interface CommandDefinition {
  id: string;
  label: string;
  description: string;
  category: "Navigation" | "Panels" | "Appearance" | "Workspace";
  defaultKey: string;
  defaultWhen?: string;
}

export const COMMAND_CATALOG: ReadonlyArray<CommandDefinition> = [
  {
    id: "command_palette",
    label: "Command Palette",
    description: "Search threads, messages, settings, and actions",
    category: "Navigation",
    defaultKey: "mod+k",
  },
  {
    id: "settings",
    label: "Open Settings",
    description: "Toggle Settings screen",
    category: "Navigation",
    defaultKey: "mod+,",
  },
  {
    id: "theme_picker",
    label: "Quick Theme Picker",
    description: "Switch themes live from anywhere (also recovers broken custom CSS)",
    category: "Appearance",
    defaultKey: "mod+alt+a",
  },
  {
    id: "cycle_appearance",
    label: "Cycle System / Light / Dark",
    description: "Step through System, Light, and Dark appearance modes",
    category: "Appearance",
    defaultKey: "mod+alt+shift+a",
  },
  {
    id: "toggle_sidebar",
    label: "Toggle Threads Sidebar",
    description: "Show or hide the left project & threads sidebar",
    category: "Panels",
    defaultKey: "mod+b",
  },
  {
    id: "toggle_inspector",
    label: "Toggle Right Inspector",
    description: "Show or hide Diff, Artifacts, Browser & Context pane",
    category: "Panels",
    defaultKey: "mod+d",
  },
  {
    id: "toggle_terminal",
    label: "Toggle Local Terminal",
    description: "Show or hide the shell drawer (bottom or right dock)",
    category: "Panels",
    defaultKey: "mod+j",
  },
  {
    id: "toggle_diff",
    label: "Open Diff Inspector",
    description: "Open or focus the Git Diff panel in the right inspector",
    category: "Panels",
    defaultKey: "mod+shift+d",
  },
  {
    id: "toggle_zen_mode",
    label: "Toggle Zen Mode",
    description: "Hide Sidebar, Inspector, and Terminal for distraction-free focus (restores previous panels)",
    category: "Panels",
    defaultKey: "mod+shift+z",
  },
  {
    id: "toggle_voice",
    label: "Toggle Voice Director",
    description: "Open or close Hands-Free Voice Director",
    category: "Panels",
    defaultKey: "mod+shift+v",
  },
  {
    id: "new_thread",
    label: "New Thread",
    description: "Start a new coding thread in the current project",
    category: "Workspace",
    defaultKey: "mod+shift+o",
  },
  {
    id: "focus_composer",
    label: "Focus Prompt Composer",
    description: "Jump cursor straight into the prompt box",
    category: "Navigation",
    defaultKey: "mod+l",
  },
  {
    id: "next_thread",
    label: "Next Thread",
    description: "Switch to the next thread in the sidebar",
    category: "Navigation",
    defaultKey: "mod+alt+arrowdown",
  },
  {
    id: "prev_thread",
    label: "Previous Thread",
    description: "Switch to the previous thread in the sidebar",
    category: "Navigation",
    defaultKey: "mod+alt+arrowup",
  },
  {
    id: "abort_run",
    label: "Stop Running Agent",
    description: "Interrupt the active agent run in the current thread",
    category: "Workspace",
    defaultKey: "escape",
    defaultWhen: "turnRunning && !modalOpen && (!editableFocus || composerEmpty)",
  },
  {
    id: "zoom_in",
    label: "Zoom In UI",
    description: "Increase interface zoom by 10%",
    category: "Appearance",
    defaultKey: "mod+=",
  },
  {
    id: "zoom_out",
    label: "Zoom Out UI",
    description: "Decrease interface zoom by 10%",
    category: "Appearance",
    defaultKey: "mod+-",
  },
  {
    id: "zoom_reset",
    label: "Reset UI Zoom",
    description: "Reset interface zoom back to 100%",
    category: "Appearance",
    defaultKey: "mod+0",
  },
];

export interface KeybindingContext {
  composerFocus: boolean;
  composerEmpty: boolean;
  editableFocus: boolean;
  terminalOpen: boolean;
  inspectorOpen: boolean;
  sidebarOpen: boolean;
  turnRunning: boolean;
  modalOpen: boolean;
  isMac: boolean;
}

export const IS_MAC =
  typeof navigator !== "undefined" && /mac|iphone|ipad|ipod/i.test(navigator.platform || navigator.userAgent);

/** Evaluate VS Code-style `when` boolean expressions (`!`, `&&`, `||`, parentheses). */
export function evaluateWhenClause(when: string | undefined, ctx: KeybindingContext): boolean {
  if (!when || !when.trim()) return true;
  const tokens = when.match(/&&|\|\||!|\(|\)|[A-Za-z_][A-Za-z0-9_]*/g);
  if (!tokens || tokens.length === 0) return true;
  let pos = 0;

  const parseOr = (): boolean => {
    let val = parseAnd();
    while (tokens[pos] === "||") {
      pos++;
      const rhs = parseAnd();
      val = val || rhs;
    }
    return val;
  };
  const parseAnd = (): boolean => {
    let val = parseUnary();
    while (tokens[pos] === "&&") {
      pos++;
      const rhs = parseUnary();
      val = val && rhs;
    }
    return val;
  };
  const parseUnary = (): boolean => {
    if (tokens[pos] === "!") {
      pos++;
      return !parseUnary();
    }
    if (tokens[pos] === "(") {
      pos++;
      const inner = parseOr();
      if (tokens[pos] === ")") pos++;
      return inner;
    }
    const ident = tokens[pos++] || "";
    return Boolean((ctx as unknown as Record<string, boolean>)[ident]);
  };

  return parseOr();
}

function normalizeMainKey(e: KeyboardEvent): string {
  // Prefer physical key for Option/Alt combos on macOS (where Option+A produces `å`)
  if (e.altKey && e.code) {
    if (/^Key([A-Z])$/.test(e.code)) return e.code.slice(3).toLowerCase();
    if (/^Digit([0-9])$/.test(e.code)) return e.code.slice(5);
  }
  const k = e.key;
  if (k === " ") return "space";
  if (k === "+" || e.code === "NumpadAdd") return "=";
  if (k === "_" || e.code === "NumpadSubtract") return "-";
  if (e.code === "Numpad0") return "0";
  return k.toLowerCase();
}

export function eventToKeyCombo(e: KeyboardEvent): string | null {
  const rawKey = e.key;
  if (["Meta", "Control", "Alt", "Shift", "OS"].includes(rawKey)) return null;
  const parts: string[] = [];
  const mod = IS_MAC ? e.metaKey : e.ctrlKey;
  if (mod) parts.push("mod");
  if (IS_MAC && e.ctrlKey) parts.push("ctrl");
  if (!IS_MAC && e.metaKey) parts.push("meta");
  if (e.altKey) parts.push("alt");
  if (e.shiftKey && !["+", "_"].includes(rawKey)) parts.push("shift");
  parts.push(normalizeMainKey(e));
  return parts.join("+");
}

export function normalizeStoredCombo(combo: string): string {
  const rawParts = combo
    .toLowerCase()
    .split("+")
    .map((p) => p.trim())
    .filter(Boolean);
  if (rawParts.length === 0) return "";
  const mods = new Set<string>();
  let key = "";
  for (const p of rawParts) {
    if (p === "mod" || p === "cmd" || p === "command" || (IS_MAC && p === "meta")) mods.add("mod");
    else if (p === "ctrl" || p === "control") mods.add(IS_MAC ? "ctrl" : "mod");
    else if (p === "alt" || p === "option" || p === "opt") mods.add("alt");
    else if (p === "shift") mods.add("shift");
    else if (p === "meta") mods.add("meta");
    else if (p === "plus") key = "=";
    else if (p === "esc") key = "escape";
    else key = p;
  }
  if (!key) return "";
  const ordered: string[] = [];
  for (const m of ["mod", "ctrl", "meta", "alt", "shift"]) {
    if (mods.has(m)) ordered.push(m);
  }
  ordered.push(key);
  return ordered.join("+");
}

export function formatKeyCombo(combo: string): string {
  if (!combo) return "Unbound";
  const norm = normalizeStoredCombo(combo);
  if (!norm) return "Unbound";
  const parts = norm.split("+");
  const pretty = parts.map((p) => {
    if (p === "mod") return IS_MAC ? "⌘" : "Ctrl";
    if (p === "ctrl") return IS_MAC ? "⌃" : "Ctrl";
    if (p === "alt") return IS_MAC ? "⌥" : "Alt";
    if (p === "shift") return IS_MAC ? "⇧" : "Shift";
    if (p === "meta") return IS_MAC ? "⌘" : "Win";
    if (p === "arrowup") return "↑";
    if (p === "arrowdown") return "↓";
    if (p === "arrowleft") return "←";
    if (p === "arrowright") return "→";
    if (p === "escape") return "Esc";
    if (p === "enter") return "↵";
    if (p === "space") return "Space";
    if (p === "=") return "+";
    return p.length === 1 ? p.toUpperCase() : p;
  });
  return IS_MAC ? pretty.join("") : pretty.join("+");
}

export interface EffectiveKeybinding {
  command: string;
  key: string;
  when?: string;
  isCustom: boolean;
  disabled: boolean;
}

/** Merge default command bindings with user overrides from `keybindings.json`. */
export function buildEffectiveKeybindings(userRules: KeybindingRule[]): EffectiveKeybinding[] {
  const byCmd = new Map<string, KeybindingRule>();
  const extraRules: KeybindingRule[] = [];
  const knownIds = new Set(COMMAND_CATALOG.map((c) => c.id));

  for (const rule of userRules) {
    if (knownIds.has(rule.command)) {
      byCmd.set(rule.command, rule);
    } else {
      extraRules.push(rule);
    }
  }

  const out: EffectiveKeybinding[] = COMMAND_CATALOG.map((cmd) => {
    const ov = byCmd.get(cmd.id);
    if (!ov) {
      return {
        command: cmd.id,
        key: normalizeStoredCombo(cmd.defaultKey),
        when: cmd.defaultWhen,
        isCustom: false,
        disabled: false,
      };
    }
    return {
      command: cmd.id,
      key: ov.disabled ? "" : normalizeStoredCombo(ov.key),
      when: ov.when !== undefined ? ov.when : cmd.defaultWhen,
      isCustom: true,
      disabled: Boolean(ov.disabled),
    };
  });

  // Legacy alias: `mod+t` also toggles sidebar unless user rebound `mod+t` or `toggle_sidebar`
  if (!byCmd.has("toggle_sidebar") && !userRules.some((r) => normalizeStoredCombo(r.key) === "mod+t")) {
    out.push({
      command: "toggle_sidebar",
      key: "mod+t",
      isCustom: false,
      disabled: false,
    });
  }

  for (const r of extraRules) {
    if (r.disabled || !r.key) continue;
    out.push({
      command: r.command,
      key: normalizeStoredCombo(r.key),
      when: r.when,
      isCustom: true,
      disabled: false,
    });
  }

  return out;
}

/** Match a KeyboardEvent against effective bindings (last matching rule wins, matching VS Code/T3 Code). */
export function matchKeybinding(
  e: KeyboardEvent,
  bindings: EffectiveKeybinding[],
  ctx: KeybindingContext,
): string | null {
  const combo = eventToKeyCombo(e);
  if (!combo) return null;
  let matched: string | null = null;
  for (const b of bindings) {
    if (b.disabled || !b.key) continue;
    if (b.key !== combo) continue;
    if (!evaluateWhenClause(b.when, ctx)) continue;
    matched = b.command;
  }
  return matched;
}
