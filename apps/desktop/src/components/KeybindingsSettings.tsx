import { useEffect, useMemo, useState } from "react";
import { Code2, ExternalLink, Keyboard, RotateCcw, Search, Trash2 } from "lucide-react";
import { nativeOpenKeybindingsFile } from "../lib/api";
import {
  COMMAND_CATALOG,
  buildEffectiveKeybindings,
  eventToKeyCombo,
  formatKeyCombo,
} from "../lib/keybindings";
import type { KeybindingRule, SendShortcut } from "../lib/types";

interface KeybindingsSettingsProps {
  rules: KeybindingRule[];
  filePath?: string;
  sendShortcut: SendShortcut;
  onSaveRules: (next: KeybindingRule[]) => Promise<void>;
  onChangeSendShortcut: (next: SendShortcut) => Promise<void>;
  onNotify: (msg: string) => void;
}

export function KeybindingsSettings({
  rules,
  filePath,
  sendShortcut,
  onSaveRules,
  onChangeSendShortcut,
  onNotify,
}: KeybindingsSettingsProps) {
  const [query, setQuery] = useState("");
  const [recordingCmd, setRecordingCmd] = useState<string | null>(null);
  const [rawOpen, setRawOpen] = useState(false);
  const [rawDraft, setRawDraft] = useState("");
  const [rawErr, setRawErr] = useState("");

  const effective = useMemo(() => buildEffectiveKeybindings(rules), [rules]);
  const effectiveMap = useMemo(() => {
    const m = new Map<string, (typeof effective)[number]>();
    for (const b of effective) {
      if (!m.has(b.command) || b.isCustom) m.set(b.command, b);
    }
    return m;
  }, [effective]);

  useEffect(() => {
    if (!recordingCmd) return;
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setRecordingCmd(null);
        return;
      }
      const combo = eventToKeyCombo(e);
      if (!combo) return;
      const cmdId = recordingCmd;
      setRecordingCmd(null);
      const next = [
        ...rules.filter((r) => r.command !== cmdId),
        { command: cmdId, key: combo },
      ];
      void onSaveRules(next).then(() => {
        onNotify(`Bound ${cmdId} to ${formatKeyCombo(combo)}`);
      });
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingCmd, rules, onSaveRules, onNotify]);

  const q = query.trim().toLowerCase();
  const filteredCommands = COMMAND_CATALOG.filter((cmd) => {
    if (!q) return true;
    return (
      cmd.label.toLowerCase().includes(q) ||
      cmd.id.toLowerCase().includes(q) ||
      cmd.description.toLowerCase().includes(q) ||
      cmd.category.toLowerCase().includes(q)
    );
  });

  const extraScriptRules = rules.filter(
    (r) => !COMMAND_CATALOG.some((c) => c.id === r.command),
  );

  async function unassignCommand(commandId: string) {
    const next = [
      ...rules.filter((r) => r.command !== commandId),
      { command: commandId, key: "", disabled: true },
    ];
    await onSaveRules(next);
    onNotify(`Unassigned shortcut for ${commandId}`);
  }

  async function resetCommand(commandId: string) {
    const next = rules.filter((r) => r.command !== commandId);
    await onSaveRules(next);
    onNotify(`Reset ${commandId} to default`);
  }

  async function resetAll() {
    await onSaveRules([]);
    onNotify("Restored all default keybindings");
  }

  return (
    <div className="kb-settings">
      <div className="theme-studio-bar">
        <div>
          <div className="theme-studio-kicker">KEYBOARD SHORTCUTS &amp; KEYBINDINGS.JSON</div>
          <div style={{ fontSize: 13.5, color: "var(--ink-secondary)", marginTop: 3 }}>
            Click any shortcut to record a new key combo, or edit{" "}
            <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>
              {filePath || "~/.one-ai-company-ofch/keybindings.json"}
            </code>{" "}
            directly with <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>when</code> clauses and{" "}
            <code style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>script.&lt;id&gt;.run</code> actions.
          </div>
        </div>
        <div className="theme-studio-actions">
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 5 }}
            onClick={() => {
              if (!rawOpen) {
                setRawDraft(JSON.stringify(rules, null, 2));
                setRawErr("");
              }
              setRawOpen((v) => !v);
            }}
          >
            <Code2 size={13} />
            {rawOpen ? "Hide JSON" : "Edit JSON"}
          </button>
          <button
            type="button"
            className="ghost-btn"
            style={{ display: "inline-flex", alignItems: "center", gap: 5 }}
            onClick={async () => {
              try {
                const opened = await nativeOpenKeybindingsFile();
                onNotify(opened ? `Opened ${opened}` : "Saved in ~/.one-ai-company-ofch/keybindings.json");
              } catch (err) {
                onNotify(err instanceof Error ? err.message : "Could not open keybindings.json");
              }
            }}
          >
            <ExternalLink size={13} />
            Open File
          </button>
          {rules.length > 0 && (
            <button
              type="button"
              className="ghost-btn"
              style={{ display: "inline-flex", alignItems: "center", gap: 5 }}
              onClick={() => void resetAll()}
            >
              <RotateCcw size={12} />
              Reset All
            </button>
          )}
        </div>
      </div>

      {/* Composer Send Shortcut Preference */}
      <div className="typo-panel">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 16, flexWrap: "wrap" }}>
          <div>
            <div className="theme-studio-kicker">COMPOSER SEND SHORTCUT</div>
            <div style={{ fontSize: 13, color: "var(--ink-muted)", marginTop: 3 }}>
              Choose whether Enter sends immediately or inserts a newline (requiring ⌘/Ctrl+Enter to send).
            </div>
          </div>
          <div className="density-seg" role="radiogroup" aria-label="Send shortcut">
            <button
              type="button"
              role="radio"
              aria-checked={sendShortcut === "enter"}
              className={`density-seg-btn ${sendShortcut === "enter" ? "is-active" : ""}`}
              onClick={() => void onChangeSendShortcut("enter")}
            >
              Enter sends
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={sendShortcut === "mod_enter"}
              className={`density-seg-btn ${sendShortcut === "mod_enter" ? "is-active" : ""}`}
              onClick={() => void onChangeSendShortcut("mod_enter")}
            >
              ⌘/Ctrl+Enter sends
            </button>
          </div>
        </div>
      </div>

      {rawOpen && (
        <div className="theme-import-box">
          <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
            KEYBINDINGS.JSON — supports `key`, `command` (including `script.&lt;id&gt;.run`), `when` (`composerFocus`, `composerEmpty`, `terminalOpen`, `inspectorOpen`, `sidebarOpen`, `turnRunning`, `modalOpen`, `isMac`)
          </div>
          <textarea
            className="theme-import-textarea"
            style={{ minHeight: 160 }}
            value={rawDraft}
            onChange={(e) => {
              setRawDraft(e.target.value);
              setRawErr("");
            }}
            spellCheck={false}
          />
          {rawErr && <div style={{ fontSize: 12, color: "var(--accent-error)" }}>{rawErr}</div>}
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
            <button type="button" className="ghost-btn" onClick={() => setRawOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="send-btn"
              style={{ height: 32, padding: "0 14px", fontSize: 13 }}
              onClick={async () => {
                try {
                  const parsed = JSON.parse(rawDraft);
                  if (!Array.isArray(parsed)) {
                    setRawErr("keybindings.json must be a JSON array of { key, command, when? } rules.");
                    return;
                  }
                  await onSaveRules(parsed as KeybindingRule[]);
                  setRawOpen(false);
                  onNotify("Saved keybindings.json");
                } catch {
                  setRawErr("Invalid JSON syntax.");
                }
              }}
            >
              Save JSON
            </button>
          </div>
        </div>
      )}

      <div className="search-box" style={{ maxWidth: 360 }}>
        <Search size={14} style={{ color: "var(--ink-soft)" }} />
        <input
          type="text"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Filter commands…"
        />
      </div>

      <div className="kb-table">
        {filteredCommands.map((cmd) => {
          const eff = effectiveMap.get(cmd.id);
          const isRec = recordingCmd === cmd.id;
          return (
            <div key={cmd.id} className={`kb-row ${isRec ? "is-recording" : ""}`}>
              <div className="kb-row-info">
                <div className="kb-row-title">
                  <span>{cmd.label}</span>
                  <code className="kb-cmd-id">{cmd.id}</code>
                  {eff?.isCustom && <span className="kb-custom-badge">Custom</span>}
                </div>
                <div className="kb-row-desc">{cmd.description}</div>
                {eff?.when && <code className="kb-when-pill">when: {eff.when}</code>}
              </div>
              <div className="kb-row-actions">
                <button
                  type="button"
                  className={`kb-key-btn ${isRec ? "is-recording" : ""}`}
                  onClick={() => setRecordingCmd(isRec ? null : cmd.id)}
                  title="Click to record a new shortcut (Esc to cancel)"
                >
                  <Keyboard size={12} />
                  <span>{isRec ? "Press keys… (Esc)" : eff?.disabled ? "Unbound" : formatKeyCombo(eff?.key || cmd.defaultKey)}</span>
                </button>
                {!eff?.disabled && (
                  <button
                    type="button"
                    className="theme-icon-btn"
                    onClick={() => void unassignCommand(cmd.id)}
                    title="Unassign shortcut"
                  >
                    <Trash2 size={12} />
                  </button>
                )}
                {eff?.isCustom && (
                  <button
                    type="button"
                    className="theme-icon-btn"
                    onClick={() => void resetCommand(cmd.id)}
                    title="Reset to default"
                  >
                    <RotateCcw size={12} />
                  </button>
                )}
              </div>
            </div>
          );
        })}

        {extraScriptRules.length > 0 && (
          <div style={{ marginTop: 12 }}>
            <div className="theme-studio-kicker" style={{ marginBottom: 6 }}>
              CUSTOM / PROJECT SCRIPT BINDINGS
            </div>
            {extraScriptRules.map((r, idx) => (
              <div key={`${r.command}-${idx}`} className="kb-row">
                <div className="kb-row-info">
                  <div className="kb-row-title">
                    <code className="kb-cmd-id">{r.command}</code>
                  </div>
                  {r.when && <code className="kb-when-pill">when: {r.when}</code>}
                </div>
                <div className="kb-row-actions">
                  <span className="kb-key-btn">{formatKeyCombo(r.key)}</span>
                  <button
                    type="button"
                    className="theme-icon-btn is-danger"
                    onClick={() =>
                      void onSaveRules(rules.filter((x) => !(x.command === r.command && x.key === r.key)))
                    }
                    title="Remove rule"
                  >
                    <Trash2 size={12} />
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
