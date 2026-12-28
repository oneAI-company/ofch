import { useEffect, useRef, type RefObject } from "react";
import { Building2, Folder, Sparkles, Terminal, User } from "lucide-react";
import type { ComposerMenuItem, ComposerTriggerKind, NormalizedSkillScope } from "../lib/composerTriggers";

interface ComposerSlashMenuProps {
  items: ComposerMenuItem[];
  triggerKind: ComposerTriggerKind;
  activeIdx: number;
  containerRef: RefObject<HTMLDivElement | null>;
  onHighlight: (idx: number) => void;
  onSelect: (item: ComposerMenuItem) => void;
  onDismiss: () => void;
}

const SCOPE_LABELS: Record<NormalizedSkillScope, string> = {
  project: "Project",
  personal: "Personal",
  company: "Company",
  builtin: "Built-in",
};

function ScopeIcon({ scope }: { scope: NormalizedSkillScope }) {
  switch (scope) {
    case "project":
      return <Folder size={11} aria-hidden="true" />;
    case "personal":
      return <User size={11} aria-hidden="true" />;
    case "company":
      return <Building2 size={11} aria-hidden="true" />;
    case "builtin":
      return <Sparkles size={11} aria-hidden="true" />;
  }
}

export function ComposerSlashMenu({
  items,
  triggerKind,
  activeIdx,
  containerRef,
  onHighlight,
  onSelect,
  onDismiss,
}: ComposerSlashMenuProps) {
  const menuRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  // Keep active row scrolled into view on arrow-key navigation
  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    const row = list.querySelector<HTMLElement>(`[data-slash-idx="${activeIdx}"]`);
    row?.scrollIntoView({ block: "nearest" });
  }, [activeIdx, items.length]);

  // Dismiss on outside click
  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (menuRef.current?.contains(target) || containerRef.current?.contains(target)) {
        return;
      }
      onDismiss();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [containerRef, onDismiss]);

  const title = triggerKind === "skill" ? "SKILLS ($)" : "COMMANDS & SKILLS (/)";

  return (
    <div
      ref={menuRef}
      className="composer-slash-menu"
      role="listbox"
      aria-label={triggerKind === "skill" ? "Skills" : "Commands and skills"}
    >
      <div className="composer-slash-head">
        <span className="composer-slash-title">
          {title}
          {items.length > 0 ? <span className="composer-slash-count">{items.length}</span> : null}
        </span>
        <span className="composer-slash-hint">↑↓ browse · Tab / Enter select · Esc close</span>
      </div>

      <div ref={listRef} className="composer-slash-list">
        {items.length === 0 ? (
          <div className="composer-slash-empty">
            {triggerKind === "skill"
              ? "No matching skills. Add SKILL.md under .agents/skills or ~/.agents/skills."
              : "No matching command or skill."}
          </div>
        ) : (
          items.map((item, idx) => {
            const isActive = idx === activeIdx;
            return (
              <div
                key={item.id}
                role="option"
                aria-selected={isActive}
                data-slash-idx={idx}
                className={`composer-slash-row ${isActive ? "is-active" : ""}`}
                onMouseMove={() => {
                  if (!isActive) onHighlight(idx);
                }}
                onMouseDown={(e) => {
                  e.preventDefault();
                }}
                onClick={() => onSelect(item)}
              >
                <span className="composer-slash-name">
                  {item.type === "skill" && item.namespacedSlash ? (
                    <>
                      <span className="composer-slash-prefix">/skill:</span>
                      <span>{item.skill.name}</span>
                    </>
                  ) : (
                    item.label
                  )}
                </span>

                <span className="composer-slash-desc" title={item.description}>
                  {item.description}
                </span>

                <span className="composer-slash-meta">
                  {item.type === "skill" ? (
                    <>
                      {item.skill.loaded ? (
                        <span className="composer-slash-loaded" title="Loaded in this thread" />
                      ) : null}
                      {item.skill.user_invocation_only ? (
                        <span className="composer-slash-manual" title="Manual invocation only (disable-model-invocation)">
                          manual
                        </span>
                      ) : null}
                      <span className={`composer-slash-badge is-${item.scope}`}>
                        <ScopeIcon scope={item.scope} />
                        <span>{SCOPE_LABELS[item.scope]}</span>
                      </span>
                    </>
                  ) : (
                    <span className="composer-slash-badge is-command">
                      <Terminal size={11} aria-hidden="true" />
                      <span>{item.shortcut || "Command"}</span>
                    </span>
                  )}
                </span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
