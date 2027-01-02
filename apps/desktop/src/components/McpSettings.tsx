import { useEffect, useState, type FormEvent } from "react";
import { api } from "../lib/api";
import type { McpServer } from "../lib/types";

const muted = { fontSize: 13, color: "var(--ink-muted)", lineHeight: 1.5 } as const;
const errorText = (err: unknown) => (err instanceof Error ? err.message : "This did not work. Please try again.");

/** The list and the logins are the CLI's own files, so both always show the same servers. */
export function McpSettings({ onNotify }: { onNotify: (msg: string) => void }) {
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [form, setForm] = useState({ name: "", target: "", values: "" });
  const [connecting, setConnecting] = useState<string | null>(null);
  const [notes, setNotes] = useState<Record<string, { text: string; bad: boolean }>>({});
  const [problem, setProblem] = useState("");
  const [removing, setRemoving] = useState<string | null>(null);

  const reload = () =>
    api
      .listMcpServers()
      .then((r) => setServers(r.servers))
      .catch((err) => setProblem(errorText(err)));

  useEffect(() => {
    void reload();
    return () => void api.cancelMcpLogin().catch(() => {});
  }, []);

  async function connect(name: string) {
    setConnecting(name);
    setNotes(({ [name]: _, ...rest }) => rest);
    let note: { text: string; bad: boolean };
    try {
      const { tools, changing, ui_apps } = await api.connectMcpServer(name);
      const appNote = ui_apps && ui_apps > 0 ? `, ${ui_apps} UI ${ui_apps === 1 ? "app" : "apps"}` : "";
      note = { text: `Works. ${tools} tools${appNote}, ${changing} of them can change something.`, bad: false };
    } catch (err) {
      note = { text: errorText(err), bad: true };
    }
    setNotes((prev) => ({ ...prev, [name]: note }));
    setConnecting((prev) => (prev === name ? null : prev));
    await reload();
  }

  async function add(e: FormEvent) {
    e.preventDefault();
    setProblem("");
    const server = { ...form, name: form.name.trim() };
    try {
      setServers((await api.addMcpServer(server)).servers);
    } catch (err) {
      setProblem(errorText(err));
      return;
    }
    setForm({ name: "", target: "", values: "" });
    await connect(server.name);
  }

  async function change(action: Promise<{ servers: McpServer[] }>, done: string) {
    try {
      setServers((await action).servers);
      onNotify(done);
    } catch (err) {
      onNotify(errorText(err));
    }
  }

  const remote = /^https?:\/\//.test(form.target.trim());

  return (
    <>
      <p style={{ ...muted, fontSize: 14.5, color: "var(--ink-secondary)", margin: "4px 0 0" }}>
        MCP servers give the agent tools from other services, such as Linear. The CLI uses the same list and the same logins.
        Before a tool changes something, the app asks you, unless Trust mode is on.
      </p>

      <div>
        {servers?.length === 0 && <p style={muted}>No servers yet.</p>}
        {servers?.map((s) => (
          <div
            key={s.name}
            style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 14, padding: "12px 0", borderBottom: "1px solid var(--border-secondary)" }}
          >
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 14, fontWeight: 500 }}>{s.name}</div>
              <div style={{ ...muted, fontFamily: "var(--font-mono)", fontSize: 12, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={s.target}>
                {s.target}
              </div>
              <div role="status" style={{ ...muted, fontSize: 12.5, color: notes[s.name]?.bad ? "var(--accent-error)" : "var(--ink-muted)" }}>
                {connecting === s.name
                  ? s.remote
                    ? "Connecting. If a login is needed, finish it in your browser."
                    : "Starting…"
                  : notes[s.name]?.text || (s.logged_in ? "Logged in" : "")}
              </div>
            </div>
            <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
              {connecting === s.name ? (
                <button type="button" className="ghost-btn" onClick={() => void api.cancelMcpLogin().catch(() => {})}>
                  Cancel
                </button>
              ) : (
                <button type="button" className="ghost-btn" disabled={connecting !== null} onClick={() => void connect(s.name)}>
                  {s.remote && !s.logged_in ? "Connect" : "Test"}
                </button>
              )}
              {s.logged_in && (
                <button
                  type="button"
                  className="ghost-btn"
                  disabled={connecting !== null}
                  onClick={() => {
                    setNotes(({ [s.name]: _, ...rest }) => rest);
                    void change(api.logoutMcpServer(s.name), `Logged out of ${s.name}`);
                  }}
                >
                  Log out
                </button>
              )}
              <button
                type="button"
                className="ghost-btn"
                disabled={connecting !== null}
                title="Also removes it from the CLI"
                onBlur={() => setRemoving(null)}
                onClick={() => {
                  if (removing !== s.name) return setRemoving(s.name);
                  setRemoving(null);
                  void change(api.removeMcpServer(s.name), `Removed ${s.name}`);
                }}
              >
                {removing === s.name ? "Click again to remove" : "Remove"}
              </button>
            </div>
          </div>
        ))}
      </div>

      <form onSubmit={(e) => void add(e)} style={{ display: "flex", flexDirection: "column", gap: 12, paddingTop: 6 }}>
        <div style={{ fontSize: 14, fontWeight: 500 }}>Add a server</div>
        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 0.5fr) minmax(0, 1.5fr)", gap: 12 }}>
          <label className="field-label">
            <span>Name</span>
            <input className="field-input" required value={form.name} placeholder="linear" onChange={(e) => setForm({ ...form, name: e.target.value })} />
          </label>
          <label className="field-label">
            <span>Web address or command</span>
            <input
              className="field-input"
              required
              value={form.target}
              placeholder="https://mcp.linear.app/mcp"
              onChange={(e) => setForm({ ...form, target: e.target.value })}
            />
          </label>
        </div>
        <label className="field-label">
          <span>{remote ? "Headers" : "Environment variables"} (only if the server needs a key), one NAME=value per line</span>
          <textarea
            className="field-input"
            rows={2}
            style={{ resize: "vertical", height: "auto", padding: "8px 12px", fontFamily: "var(--font-mono)" }}
            value={form.values}
            placeholder={remote ? "X-Api-Key=…" : "API_KEY=…"}
            onChange={(e) => setForm({ ...form, values: e.target.value })}
          />
        </label>
        {problem && (
          <div role="alert" style={{ fontSize: 13, color: "var(--accent-error)" }}>
            {problem}
          </div>
        )}
        <button type="submit" className="send-btn" style={{ alignSelf: "flex-start" }} disabled={connecting !== null}>
          Add and connect
        </button>
      </form>
    </>
  );
}
