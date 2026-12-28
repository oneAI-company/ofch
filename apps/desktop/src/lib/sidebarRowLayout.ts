import type { SidebarRowLayout } from "./types";

export type SidebarLineKey = "top" | "middle" | "bottom" | "hidden";

export type SidebarRowItemId =
  | "status"
  | "title"
  | "branch"
  | "worktree"
  | "model"
  | "cost"
  | "turns"
  | "time"
  | "folders"
  | "pin"
  | "timer"
  | "spacer";

export interface ParsedSidebarItem {
  id: SidebarRowItemId;
  form?: string;
  raw: string;
}

export const SIDEBAR_ITEM_META: Record<
  SidebarRowItemId,
  { label: string; desc: string; forms?: readonly string[] }
> = {
  status: { label: "Status dot", desc: "Running / waiting / error indicator" },
  title: { label: "Title", desc: "Thread title (required)", forms: ["truncate", "wrap"] },
  branch: { label: "Git branch", desc: "Active git branch", forms: ["wide", "compact"] },
  worktree: { label: "Worktree badge", desc: "Isolated worktree vs local indicator" },
  model: { label: "Model", desc: "Short model label (e.g. opus, gemini)" },
  cost: { label: "Spend", desc: "Thread cost ($0.12)" },
  turns: { label: "Turns", desc: "Turn counter (e.g. 4t)" },
  time: { label: "Updated", desc: "Relative last-active timestamp" },
  folders: { label: "Extra folders", desc: "Count of attached extra folders" },
  pin: { label: "Pin icon", desc: "Shows when thread is pinned" },
  timer: { label: "Timer pill", desc: "Countdown for armed check-back timer" },
  spacer: { label: "Spacer", desc: "Flexible gap pushing later items right" },
};

export const DEFAULT_SIDEBAR_ROW_LAYOUT: SidebarRowLayout = {
  top: ["status", "title:truncate", "pin", "timer", "cost"],
  middle: [],
  bottom: [],
  hidden: ["branch:wide", "worktree", "model", "turns", "time", "folders"],
  keep: [],
};

export const SIDEBAR_LAYOUT_PRESETS: ReadonlyArray<{
  id: string;
  label: string;
  desc: string;
  layout: SidebarRowLayout;
}> = [
  {
    id: "minimal",
    label: "Minimal OFCH",
    desc: "Clean 1-line editorial row",
    layout: DEFAULT_SIDEBAR_ROW_LAYOUT,
  },
  {
    id: "git-dev",
    label: "Git Developer",
    desc: "Title + time on top, branch + worktree + cost below",
    layout: {
      top: ["status", "title:truncate", "pin", "time"],
      middle: ["branch:wide", "worktree", "spacer", "timer", "cost"],
      bottom: [],
      hidden: ["model", "turns", "folders"],
      keep: [],
    },
  },
  {
    id: "telemetry",
    label: "Power Telemetry",
    desc: "Wrapped title, branch, model, turns, folders & spend",
    layout: {
      top: ["status", "title:wrap", "pin", "time"],
      middle: ["branch:wide", "worktree", "folders"],
      bottom: ["model", "turns", "spacer", "timer", "cost"],
      hidden: [],
      keep: ["middle", "bottom"],
    },
  },
];

export function parseSidebarItem(raw: string): ParsedSidebarItem | null {
  const [id, form] = raw.split(":");
  if (!(id in SIDEBAR_ITEM_META)) return null;
  const typedId = id as SidebarRowItemId;
  const forms = SIDEBAR_ITEM_META[typedId].forms;
  const resolvedForm = forms ? (form && forms.includes(form) ? form : forms[0]) : undefined;
  return {
    id: typedId,
    form: resolvedForm,
    raw: resolvedForm ? `${typedId}:${resolvedForm}` : typedId,
  };
}

export function normalizeSidebarRowLayout(layout?: SidebarRowLayout | null): SidebarRowLayout {
  if (!layout || typeof layout !== "object") return DEFAULT_SIDEBAR_ROW_LAYOUT;
  const seen = new Set<string>();
  const lines: Record<SidebarLineKey, string[]> = {
    top: [],
    middle: [],
    bottom: [],
    hidden: [],
  };
  for (const line of ["top", "middle", "bottom", "hidden"] as const) {
    const arr = Array.isArray(layout[line]) ? layout[line] : [];
    for (const raw of arr) {
      if (typeof raw !== "string") continue;
      const parsed = parseSidebarItem(raw);
      if (!parsed) continue;
      if (parsed.id === "spacer") {
        if (line !== "hidden") lines[line].push("spacer");
        continue;
      }
      if (parsed.id === "title" && line === "hidden") continue;
      if (seen.has(parsed.id)) continue;
      seen.add(parsed.id);
      lines[line].push(parsed.raw);
    }
  }
  if (!seen.has("title")) {
    lines.top.unshift("title:truncate");
    seen.add("title");
  }
  for (const id of Object.keys(SIDEBAR_ITEM_META) as SidebarRowItemId[]) {
    if (id === "spacer" || seen.has(id)) continue;
    const forms = SIDEBAR_ITEM_META[id].forms;
    lines.hidden.push(forms ? `${id}:${forms[0]}` : id);
  }
  const keep = Array.isArray(layout.keep)
    ? layout.keep.filter((x) => x === "middle" || x === "bottom")
    : [];
  return { ...lines, keep };
}

export function moveSidebarItem(
  layout: SidebarRowLayout,
  fromLine: SidebarLineKey,
  fromIndex: number,
  toLine: SidebarLineKey,
): SidebarRowLayout {
  const next: SidebarRowLayout = {
    top: [...layout.top],
    middle: [...layout.middle],
    bottom: [...layout.bottom],
    hidden: [...layout.hidden],
    keep: [...(layout.keep || [])],
  };
  const item = next[fromLine][fromIndex];
  if (!item) return layout;
  const parsed = parseSidebarItem(item);
  if (!parsed) return layout;
  if (parsed.id === "title" && toLine === "hidden") return layout;
  next[fromLine].splice(fromIndex, 1);
  if (parsed.id === "spacer" && toLine === "hidden") {
    return next;
  }
  next[toLine].push(parsed.raw);
  return next;
}

export function reorderSidebarItem(
  layout: SidebarRowLayout,
  line: SidebarLineKey,
  index: number,
  delta: -1 | 1,
): SidebarRowLayout {
  const arr = [...layout[line]];
  const target = index + delta;
  if (target < 0 || target >= arr.length) return layout;
  const [moved] = arr.splice(index, 1);
  arr.splice(target, 0, moved);
  return { ...layout, [line]: arr };
}

export function toggleSidebarItemForm(
  layout: SidebarRowLayout,
  line: SidebarLineKey,
  index: number,
): SidebarRowLayout {
  const arr = [...layout[line]];
  const parsed = parseSidebarItem(arr[index] || "");
  if (!parsed) return layout;
  const forms = SIDEBAR_ITEM_META[parsed.id].forms;
  if (!forms || forms.length < 2) return layout;
  const nextIdx = (forms.indexOf(parsed.form || forms[0]) + 1) % forms.length;
  arr[index] = `${parsed.id}:${forms[nextIdx]}`;
  return { ...layout, [line]: arr };
}

export function addSpacerToLine(layout: SidebarRowLayout, line: Exclude<SidebarLineKey, "hidden">): SidebarRowLayout {
  const totalSpacers =
    layout.top.filter((x) => x === "spacer").length +
    layout.middle.filter((x) => x === "spacer").length +
    layout.bottom.filter((x) => x === "spacer").length;
  if (totalSpacers >= 6) return layout;
  return { ...layout, [line]: [...layout[line], "spacer"] };
}
