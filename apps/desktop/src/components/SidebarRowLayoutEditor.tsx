import { ArrowLeft, ArrowRight, Eye, EyeOff, Plus, RotateCcw } from "lucide-react";
import {
  DEFAULT_SIDEBAR_ROW_LAYOUT,
  SIDEBAR_ITEM_META,
  SIDEBAR_LAYOUT_PRESETS,
  addSpacerToLine,
  moveSidebarItem,
  normalizeSidebarRowLayout,
  parseSidebarItem,
  reorderSidebarItem,
  toggleSidebarItemForm,
  type SidebarLineKey,
} from "../lib/sidebarRowLayout";
import type { SidebarRowLayout } from "../lib/types";

interface SidebarRowLayoutEditorProps {
  layout?: SidebarRowLayout;
  onChange: (next: SidebarRowLayout) => Promise<void> | void;
}

const LINE_META: ReadonlyArray<{ key: SidebarLineKey; label: string; hint: string }> = [
  { key: "top", label: "Top line", hint: "Always visible" },
  { key: "middle", label: "Middle line", hint: "Collapses if empty" },
  { key: "bottom", label: "Bottom line", hint: "Collapses if empty" },
  { key: "hidden", label: "Hidden", hint: "Not shown on rows" },
];

function renderPreviewItem(raw: string, idx: number) {
  const parsed = parseSidebarItem(raw);
  if (!parsed) return null;
  switch (parsed.id) {
    case "status":
      return <span key={idx} className="status-dot is-running" />;
    case "title":
      return (
        <span key={idx} className={`thread-title ${parsed.form === "wrap" ? "is-wrap" : ""}`}>
          Add VS Code theme import &amp; customizable keybindings
        </span>
      );
    case "branch":
      return (
        <span key={idx} className="sb-meta-pill is-branch">
          {parsed.form === "compact" ? "⎇" : "⎇ feat/customize"}
        </span>
      );
    case "worktree":
      return (
        <span key={idx} className="sb-meta-pill is-wt">
          wt
        </span>
      );
    case "model":
      return (
        <span key={idx} className="sb-meta-pill">
          opus-5.5
        </span>
      );
    case "cost":
      return (
        <span key={idx} className="sb-meta-pill is-mono">
          $0.14
        </span>
      );
    case "turns":
      return (
        <span key={idx} className="sb-meta-pill is-mono">
          6t
        </span>
      );
    case "time":
      return (
        <span key={idx} className="sb-meta-pill is-muted">
          2m
        </span>
      );
    case "folders":
      return (
        <span key={idx} className="sb-meta-pill is-muted">
          +2 dir
        </span>
      );
    case "pin":
      return (
        <span key={idx} className="sb-meta-pill is-accent">
          pinned
        </span>
      );
    case "timer":
      return (
        <span key={idx} className="thread-trailing is-timer">
          5m
        </span>
      );
    case "spacer":
      return <span key={idx} className="sb-row-spacer" />;
    default:
      return null;
  }
}

export function SidebarRowLayoutEditor({ layout, onChange }: SidebarRowLayoutEditorProps) {
  const current = normalizeSidebarRowLayout(layout);
  const keepUniform = Boolean(current.keep && current.keep.length > 0);

  const visibleLines = (["top", "middle", "bottom"] as const).filter(
    (line) => current[line].length > 0 || (keepUniform && line !== "top"),
  );

  return (
    <div className="typo-panel">
      <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
        <div>
          <div className="theme-studio-kicker">SIDEBAR THREAD ROWS</div>
          <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
            Choose which metadata appears on each line of a thread row in the sidebar—or ask your agent to arrange them.
          </div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          {SIDEBAR_LAYOUT_PRESETS.map((preset) => (
            <button
              key={preset.id}
              type="button"
              className="ghost-btn"
              style={{ height: 28, fontSize: 12 }}
              title={preset.desc}
              onClick={() => void onChange(preset.layout)}
            >
              {preset.label}
            </button>
          ))}
          <button
            type="button"
            className="ghost-btn"
            style={{ height: 28, fontSize: 12, display: "inline-flex", alignItems: "center", gap: 4 }}
            onClick={() => void onChange(DEFAULT_SIDEBAR_ROW_LAYOUT)}
            title="Reset sidebar rows to default"
          >
            <RotateCcw size={11} />
            Reset
          </button>
        </div>
      </div>

      {/* Live Preview of a Sidebar Row */}
      <div className="sb-layout-preview-wrap">
        <div className="sb-layout-preview-label">LIVE ROW PREVIEW</div>
        <div className="sb-layout-preview-card">
          <div className="thread-row is-active is-multiline" style={{ cursor: "default" }}>
            <div className="thread-row-lines">
              {visibleLines.map((lineKey) => (
                <div key={lineKey} className={`thread-row-line is-${lineKey}`}>
                  {current[lineKey].map((raw, idx) => renderPreviewItem(raw, idx))}
                </div>
              ))}
            </div>
          </div>
        </div>
      </div>

      {/* 4 Line Zones */}
      <div className="sb-layout-zones">
        {LINE_META.map((zone) => {
          const items = current[zone.key];
          return (
            <div key={zone.key} className="sb-layout-zone">
              <div className="sb-layout-zone-head">
                <span className="sb-layout-zone-title">{zone.label}</span>
                <span className="sb-layout-zone-hint">{zone.hint}</span>
                {zone.key !== "hidden" && (
                  <button
                    type="button"
                    className="sb-layout-add-spacer"
                    onClick={() => void onChange(addSpacerToLine(current, zone.key as "top" | "middle" | "bottom"))}
                    title="Add flexible spacer to push following items right"
                  >
                    <Plus size={10} />
                    Spacer
                  </button>
                )}
              </div>
              <div className="sb-layout-chips">
                {items.length === 0 ? (
                  <span className="sb-layout-empty">Empty</span>
                ) : (
                  items.map((raw, idx) => {
                    const parsed = parseSidebarItem(raw);
                    if (!parsed) return null;
                    const meta = SIDEBAR_ITEM_META[parsed.id];
                    const hasForms = Boolean(meta.forms && meta.forms.length > 1);
                    const nextLine: SidebarLineKey =
                      zone.key === "hidden"
                        ? "top"
                        : zone.key === "top"
                          ? "middle"
                          : zone.key === "middle"
                            ? "bottom"
                            : "top";

                    return (
                      <div key={`${zone.key}-${idx}-${raw}`} className="sb-layout-chip" title={meta.desc}>
                        <span className="sb-layout-chip-name">{meta.label}</span>
                        {hasForms && parsed.form && (
                          <button
                            type="button"
                            className="sb-layout-chip-form"
                            onClick={() => void onChange(toggleSidebarItemForm(current, zone.key, idx))}
                            title={`Switch ${meta.label} style (${meta.forms?.join(" / ")})`}
                          >
                            {parsed.form}
                          </button>
                        )}
                        {zone.key !== "hidden" && (
                          <>
                            <button
                              type="button"
                              className="sb-layout-chip-act"
                              disabled={idx === 0}
                              onClick={() => void onChange(reorderSidebarItem(current, zone.key, idx, -1))}
                              title="Move left"
                            >
                              <ArrowLeft size={10} />
                            </button>
                            <button
                              type="button"
                              className="sb-layout-chip-act"
                              disabled={idx === items.length - 1}
                              onClick={() => void onChange(reorderSidebarItem(current, zone.key, idx, 1))}
                              title="Move right"
                            >
                              <ArrowRight size={10} />
                            </button>
                            <button
                              type="button"
                              className="sb-layout-chip-act"
                              onClick={() => void onChange(moveSidebarItem(current, zone.key, idx, nextLine))}
                              title={`Move to ${nextLine} line`}
                            >
                              ↓
                            </button>
                          </>
                        )}
                        {zone.key === "hidden" ? (
                          <button
                            type="button"
                            className="sb-layout-chip-act"
                            onClick={() => void onChange(moveSidebarItem(current, "hidden", idx, "middle"))}
                            title="Show on row"
                          >
                            <Eye size={10} />
                          </button>
                        ) : parsed.id !== "title" ? (
                          <button
                            type="button"
                            className="sb-layout-chip-act"
                            onClick={() => void onChange(moveSidebarItem(current, zone.key, idx, "hidden"))}
                            title={parsed.id === "spacer" ? "Remove spacer" : "Hide item"}
                          >
                            <EyeOff size={10} />
                          </button>
                        ) : null}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          );
        })}
      </div>

      <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, fontSize: 13, cursor: "pointer" }}>
        <span>Keep uniform row height (reserve middle &amp; bottom lines even when empty)</span>
        <input
          type="checkbox"
          checked={keepUniform}
          onChange={(e) =>
            void onChange({
              ...current,
              keep: e.target.checked ? ["middle", "bottom"] : [],
            })
          }
        />
      </label>
    </div>
  );
}
