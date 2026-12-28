import type { SkillItem } from "./types";

export type ComposerTriggerKind = "slash-command" | "skill";

export interface ComposerTrigger {
  kind: ComposerTriggerKind;
  query: string;
  rangeStart: number;
  rangeEnd: number;
  atPromptStart: boolean;
}

export type DesktopSlashCommandId =
  | "new"
  | "skills"
  | "terminal"
  | "inspector"
  | "trust"
  | "settings";

export interface DesktopSlashCommandDef {
  id: DesktopSlashCommandId;
  label: string;
  description: string;
  shortcut?: string;
}

export const DESKTOP_SLASH_COMMANDS: ReadonlyArray<DesktopSlashCommandDef> = [
  {
    id: "new",
    label: "/new",
    description: "Start a new thread in this project",
    shortcut: "⇧⌘O",
  },
  {
    id: "skills",
    label: "/skills",
    description: "Inspect and refresh discovered SKILL.md files",
  },
  {
    id: "terminal",
    label: "/terminal",
    description: "Toggle local shell and terminal drawer",
    shortcut: "⌘J",
  },
  {
    id: "inspector",
    label: "/inspector",
    description: "Toggle inspector panel (artifacts, browser, git)",
    shortcut: "⌘D",
  },
  {
    id: "trust",
    label: "/trust",
    description: "Toggle Trust Mode vs Sandboxed Mode",
  },
  {
    id: "settings",
    label: "/settings",
    description: "Open OFCH settings",
    shortcut: "⌘,",
  },
];

export type NormalizedSkillScope = "project" | "personal" | "company" | "builtin";

export type ComposerMenuItem =
  | {
      id: string;
      type: "slash-command";
      command: DesktopSlashCommandId;
      label: string;
      description: string;
      shortcut?: string;
    }
  | {
      id: string;
      type: "skill";
      skill: SkillItem;
      label: string;
      description: string;
      scope: NormalizedSkillScope;
      /** True when displayed as `/skill:<name>` (explicit filter or name collision). */
      namespacedSlash: boolean;
    };

const CURRENCY_AMOUNT_PATTERN =
  /^\.?\d[\d,._]*(?:[-–]\$?\d[\d,._]*)?(?:\+[a-z]*|%)?(?:\/\$?(?:\d[\d,._]*)?[a-z]*)*[.,;:!?)\]}"']*$/i;

/**
 * Guard against prose prices like `$5`, `$10k`, `$9.99`, `$5-10`, `$20/month`, `$1,000+`
 * so currency amounts never flash the `$` skill picker (modeled on T3 Code).
 */
export function isCurrencyAmountQuery(query: string): boolean {
  if (!query) return false;
  if (/^\.?\d[\d,._]*(?:k|m|b|t|mn|bn|tn|usd|eur|gbp)?[.,;:!?)\]}"']*$/i.test(query)) {
    return true;
  }
  return CURRENCY_AMOUNT_PATTERN.test(query);
}

function isPathWord(text: string, wordStart: number, cursor: number): boolean {
  let wordEnd = cursor;
  while (wordEnd < text.length && !/\s/.test(text[wordEnd] ?? "")) {
    wordEnd += 1;
  }
  return /[/\\]/.test(text.slice(wordStart + 1, wordEnd));
}

function isBoundaryChar(ch: string | undefined): boolean {
  if (!ch) return true;
  return /\s|[([{'"`,;，。（]/.test(ch);
}

/**
 * Detect an active `/` (command/skill) or `$` (skill) trigger at `cursor`
 * (modeled on T3 Code's `detectComposerTrigger`).
 */
export function detectComposerTrigger(text: string, cursorInput: number): ComposerTrigger | null {
  const cursor = Math.max(0, Math.min(text.length, Math.floor(Number.isFinite(cursorInput) ? cursorInput : text.length)));
  let tokenIdx = cursor - 1;
  while (tokenIdx >= 0 && !/\s/.test(text[tokenIdx] ?? "")) {
    tokenIdx -= 1;
  }
  const tokenStart = tokenIdx + 1;
  const token = text.slice(tokenStart, cursor);
  if (!token) return null;

  if (token.startsWith("/")) {
    if (isPathWord(text, tokenStart, cursor)) return null;
    return {
      kind: "slash-command",
      query: token.slice(1),
      rangeStart: tokenStart,
      rangeEnd: cursor,
      atPromptStart: text.slice(0, tokenStart).trim() === "",
    };
  }

  // Allow `$skill` either at the start of the word or immediately after opening punctuation like `($skill`
  const dollarRel = token.lastIndexOf("$");
  if (dollarRel >= 0) {
    const absStart = tokenStart + dollarRel;
    const beforeChar = absStart > 0 ? text[absStart - 1] : undefined;
    if (isBoundaryChar(beforeChar)) {
      const query = token.slice(dollarRel + 1);
      if (/[/\\]/.test(query)) return null;
      if (isCurrencyAmountQuery(query)) return null;
      return {
        kind: "skill",
        query,
        rangeStart: absStart,
        rangeEnd: cursor,
        atPromptStart: text.slice(0, absStart).trim() === "",
      };
    }
  }

  return null;
}

export function normalizeSkillScope(skill: Pick<SkillItem, "scope" | "source">): NormalizedSkillScope {
  const raw = (skill.scope || skill.source || "").trim().toLowerCase();
  if (raw.startsWith("project")) return "project";
  if (raw.startsWith("personal") || raw === "user") return "personal";
  if (raw.startsWith("company")) return "company";
  if (raw.startsWith("built")) return "builtin";
  return "project";
}

function scopeMenuRank(scope: NormalizedSkillScope): number {
  switch (scope) {
    case "project":
      return 0;
    case "company":
      return 1;
    case "builtin":
      return 2;
    case "personal":
      return 3;
  }
}

function scoreFieldMatch(
  haystack: string,
  query: string,
  exactBase: number,
  prefixBase: number,
  boundaryBase: number,
  includesBase: number,
  fuzzyBase?: number,
): number | null {
  if (!query || !haystack) return null;
  if (haystack === query) return exactBase;
  if (haystack.startsWith(query)) return prefixBase;
  const idx = haystack.indexOf(query);
  if (idx >= 0) {
    const prev = idx > 0 ? haystack[idx - 1] : "";
    const isBoundary = idx === 0 || /[-_/: .]/.test(prev);
    return isBoundary ? boundaryBase : includesBase;
  }
  if (fuzzyBase === undefined) return null;
  let pos = 0;
  let firstPos = -1;
  let prevPos = -1;
  let gaps = 0;
  for (let i = 0; i < query.length; i += 1) {
    const found = haystack.indexOf(query[i], pos);
    if (found < 0) return null;
    if (firstPos < 0) firstPos = found;
    if (prevPos >= 0) gaps += Math.max(0, found - prevPos - 1);
    prevPos = found;
    pos = found + 1;
  }
  return fuzzyBase + Math.min(gaps, 900) + Math.min(Math.max(firstPos, 0), 50);
}

export function scoreSkillItem(skill: SkillItem, rawQuery: string): number | null {
  if (skill.user_invocable === false) return null;
  const cleaned = rawQuery.trim().replace(/^[/\$]+/, "").toLowerCase();
  const query = cleaned.startsWith("skill:") ? cleaned.slice("skill:".length) : cleaned;
  const scope = normalizeSkillScope(skill);
  if (!query) return scopeMenuRank(scope);

  const name = skill.name.toLowerCase();
  const desc = (skill.description || "").toLowerCase();
  const src = (skill.source || "").toLowerCase();

  const scores = [
    scoreFieldMatch(name, query, 0, 2, 4, 6, 100),
    scoreFieldMatch(desc, query, 20, 22, 24, 26),
    scoreFieldMatch(scope, query, 40, 42, 44, 46),
    scoreFieldMatch(src, query, 41, 43, 45, 47),
  ].filter((s): s is number => s !== null);

  return scores.length > 0 ? Math.min(...scores) : null;
}

function scoreCommand(cmd: DesktopSlashCommandDef, query: string): number | null {
  const name = cmd.id.toLowerCase();
  const desc = cmd.description.toLowerCase();
  const scores = [
    scoreFieldMatch(name, query, 0, 2, 4, 6, 100),
    scoreFieldMatch(desc, query, 20, 22, 24, 26),
  ].filter((s): s is number => s !== null);
  return scores.length > 0 ? Math.min(...scores) : null;
}

function dedupeUserInvocableSkills(skills: ReadonlyArray<SkillItem>): SkillItem[] {
  const seen = new Set<string>();
  const out: SkillItem[] = [];
  for (const s of skills) {
    if (s.user_invocable === false) continue;
    const key = s.name.trim().toLowerCase();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(s);
  }
  return out;
}

export function buildComposerMenuItems(
  trigger: ComposerTrigger | null,
  skills: ReadonlyArray<SkillItem>,
): ComposerMenuItem[] {
  if (!trigger) return [];
  const invocableSkills = dedupeUserInvocableSkills(skills);
  const cmdNameSet = new Set<string>(DESKTOP_SLASH_COMMANDS.map((c) => c.id));

  if (trigger.kind === "skill") {
    const scored = invocableSkills
      .map((skill) => {
        const score = scoreSkillItem(skill, trigger.query);
        if (score === null) return null;
        const scope = normalizeSkillScope(skill);
        return { skill, score, scope };
      })
      .filter((x): x is { skill: SkillItem; score: number; scope: NormalizedSkillScope } => x !== null)
      .sort(
        (a, b) =>
          a.score - b.score ||
          scopeMenuRank(a.scope) - scopeMenuRank(b.scope) ||
          a.skill.name.toLowerCase().localeCompare(b.skill.name.toLowerCase()),
      );

    return scored.map(({ skill, scope }) => ({
      id: `skill:${skill.name}`,
      type: "skill" as const,
      skill,
      label: `$${skill.name}`,
      description: skill.description || `${scope} skill`,
      scope,
      namespacedSlash: false,
    }));
  }

  // trigger.kind === "slash-command"
  const rawQuery = trigger.query.trim().toLowerCase();
  const explicitSkillFilter = rawQuery.startsWith("skill:");
  const skillFilterQuery = explicitSkillFilter ? rawQuery.slice("skill:".length) : rawQuery;

  // Mid-prompt `/` or explicit `/skill:<q>` narrows to skills only (T3 Code behavior).
  if (!trigger.atPromptStart || explicitSkillFilter) {
    const scored = invocableSkills
      .map((skill) => {
        const score = scoreSkillItem(skill, skillFilterQuery);
        if (score === null) return null;
        const scope = normalizeSkillScope(skill);
        return { skill, score, scope };
      })
      .filter((x): x is { skill: SkillItem; score: number; scope: NormalizedSkillScope } => x !== null)
      .sort(
        (a, b) =>
          a.score - b.score ||
          scopeMenuRank(a.scope) - scopeMenuRank(b.scope) ||
          a.skill.name.toLowerCase().localeCompare(b.skill.name.toLowerCase()),
      );

    return scored.map(({ skill, scope }) => ({
      id: `skill:${skill.name}`,
      type: "skill" as const,
      skill,
      label: explicitSkillFilter ? `/skill:${skill.name}` : `/${skill.name}`,
      description: skill.description || `${scope} skill`,
      scope,
      namespacedSlash: explicitSkillFilter,
    }));
  }

  // At prompt start with empty query: project skills first, then built-in Desktop commands, then other skills.
  if (!rawQuery) {
    const projectSkills: ComposerMenuItem[] = [];
    const otherSkills: ComposerMenuItem[] = [];
    const sortedSkills = [...invocableSkills].sort((a, b) => {
      const sa = scopeMenuRank(normalizeSkillScope(a));
      const sb = scopeMenuRank(normalizeSkillScope(b));
      return sa - sb || a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    });
    for (const skill of sortedSkills) {
      const scope = normalizeSkillScope(skill);
      const collides = cmdNameSet.has(skill.name.toLowerCase());
      const item: ComposerMenuItem = {
        id: `skill:${skill.name}`,
        type: "skill",
        skill,
        label: collides ? `/skill:${skill.name}` : `/${skill.name}`,
        description: skill.description || `${scope} skill`,
        scope,
        namespacedSlash: collides,
      };
      if (scope === "project") projectSkills.push(item);
      else otherSkills.push(item);
    }
    const builtIns: ComposerMenuItem[] = DESKTOP_SLASH_COMMANDS.map((cmd) => ({
      id: `cmd:${cmd.id}`,
      type: "slash-command",
      command: cmd.id,
      label: cmd.label,
      description: cmd.description,
      shortcut: cmd.shortcut,
    }));
    return [...projectSkills, ...builtIns, ...otherSkills];
  }

  // Ranked combined search at prompt start across built-in Desktop commands + user-invocable skills
  const ranked: Array<{ score: number; tier: number; key: string; item: ComposerMenuItem }> = [];
  for (const cmd of DESKTOP_SLASH_COMMANDS) {
    const score = scoreCommand(cmd, rawQuery);
    if (score !== null) {
      ranked.push({
        score,
        tier: 0,
        key: cmd.id,
        item: {
          id: `cmd:${cmd.id}`,
          type: "slash-command",
          command: cmd.id,
          label: cmd.label,
          description: cmd.description,
          shortcut: cmd.shortcut,
        },
      });
    }
  }
  for (const skill of invocableSkills) {
    const score = scoreSkillItem(skill, rawQuery);
    if (score !== null) {
      const scope = normalizeSkillScope(skill);
      const collides = cmdNameSet.has(skill.name.toLowerCase());
      ranked.push({
        score,
        tier: scope === "project" ? 1 : 2,
        key: skill.name.toLowerCase(),
        item: {
          id: `skill:${skill.name}`,
          type: "skill",
          skill,
          label: collides ? `/skill:${skill.name}` : `/${skill.name}`,
          description: skill.description || `${scope} skill`,
          scope,
          namespacedSlash: collides,
        },
      });
    }
  }
  ranked.sort((a, b) => a.score - b.score || a.tier - b.tier || a.key.localeCompare(b.key));
  return ranked.map((r) => r.item);
}

/**
 * Replace `[rangeStart, rangeEnd)` with `replacement`, swallowing a single trailing space
 * already present after `rangeEnd` when `replacement` ends with a space (exact T3 Code behavior).
 */
export function replaceTriggerRange(
  text: string,
  rangeStart: number,
  rangeEnd: number,
  replacement: string,
): { text: string; cursor: number } {
  const safeStart = Math.max(0, Math.min(text.length, rangeStart));
  let safeEnd = Math.max(safeStart, Math.min(text.length, rangeEnd));
  if (replacement.endsWith(" ") && text[safeEnd] === " ") {
    safeEnd += 1;
  }
  const nextText = `${text.slice(0, safeStart)}${replacement}${text.slice(safeEnd)}`;
  return { text: nextText, cursor: safeStart + replacement.length };
}

export function skillReplacementText(
  trigger: ComposerTrigger,
  item: Extract<ComposerMenuItem, { type: "skill" }>,
): string {
  if (trigger.kind === "slash-command" && trigger.atPromptStart) {
    return item.namespacedSlash ? `/skill:${item.skill.name} ` : `/${item.skill.name} `;
  }
  return `$${item.skill.name} `;
}
