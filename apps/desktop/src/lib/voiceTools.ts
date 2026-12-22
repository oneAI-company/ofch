import type { Thread } from "./types";

export type VoiceAuthMode = "cloud";
export type VoicePersonality = "default" | "gloves_off";

/**
 * Lightweight client initialization frame sent to `oneai-relay /ws/remote/voice`.
 * All Voice Director system instructions and tool declarations live strictly server-side
 * on One AI Cloud; this open-source thin client only passes preferences and a workspace snapshot.
 */
export function buildHarnessVoiceClientInit(opts: {
  model: string;
  voice: string;
  personality?: VoicePersonality;
  resumptionHandle?: string | null;
  workspaceContextSummary?: string;
  memorySummary?: string;
}) {
  return {
    clientInit: {
      client: "macos",
      model: opts.model,
      voice: opts.voice,
      ...(opts.personality && opts.personality !== "default" ? { personality: opts.personality } : {}),
      ...(opts.resumptionHandle ? { resumptionHandle: opts.resumptionHandle } : {}),
      ...(opts.workspaceContextSummary ? { workspaceSnapshot: opts.workspaceContextSummary } : {}),
      ...(opts.memorySummary ? { memorySummary: opts.memorySummary } : {}),
    },
  };
}

export function formatAgentCompletionReport(
  thread: Thread,
  eventType: "final" | "error" | "aborted",
  errorMessage?: string,
  artifactNames?: string[],
  trustMode = false,
): string {
  const history = thread.history || [];
  const lastTurn = [...history].reverse().find((h) => h.kind === "turn");
  const lastText = (lastTurn?.text || "").replace(/\s+/g, " ").trim().slice(0, 300);

  const statusLine =
    eventType === "error"
      ? `FAILED with error: ${errorMessage || "Unknown error"}`
      : eventType === "aborted"
        ? "ABORTED by user"
        : `FINISHED cleanly (${thread.turns} turns, $${(thread.cost_usd || 0).toFixed(3)})`;

  const approvalLine = thread.pending_approval
    ? `Pending Host Approval (${thread.pending_approval.blocked_path}): "${thread.pending_approval.command.slice(0, 120)}" — ${
        trustMode
          ? "ask the user if they want to approve running it once on host."
          : "it can only be approved by clicking the card in the app, so tell the user to review it there."
      }`
    : "";

  return [
    `[AGENT REPORT]`,
    `Thread: "${thread.title}" (id: ${thread.id}) in project "${thread.project_name}" on branch "${thread.branch || "local"}"`,
    `Outcome: ${statusLine}`,
    thread.pr_url ? `PR: ${thread.pr_url}` : "",
    artifactNames && artifactNames.length > 0 ? `Artifacts updated: ${artifactNames.slice(0, 4).join(", ")}` : "",
    approvalLine,
    lastText ? `Final output: ${lastText}` : "",
  ]
    .filter(Boolean)
    .join("\n");
}
