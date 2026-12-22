import type { CloudStatus, DeskSettings, SavingsBaseline } from "./types";

// Verified full 89-task Terminal-Bench 2.1 cost multipliers:
// - vs Claude Code (Opus 5.5):  2.28x (56% lower cost)
// - vs Antigravity (Gemini 4):  4.72x (79% lower cost)
export const DEFAULT_CLAUDE_CODE_MULTIPLIER = 2.28;
export const DEFAULT_ANTIGRAVITY_MULTIPLIER = 4.72;
export const BENCHMARK_URL = "https://oneai.company/benchmark";

export interface SavingsConfig {
  enabled: boolean;
  baseline: SavingsBaseline;
  claudeCodeMultiplier: number;
  antigravityMultiplier: number;
  managedByOrg: boolean;
  orgName?: string;
}

export interface SavingsBreakdown {
  actualUsd: number;
  vsClaudeCode: { baselineUsd: number; savedUsd: number; multiplier: number; reductionPct: number };
  vsAntigravity: { baselineUsd: number; savedUsd: number; multiplier: number; reductionPct: number };
}

export function resolveSavingsConfig(
  cloudStatus: CloudStatus | null,
  _settings: DeskSettings | null,
): SavingsConfig {
  const org = cloudStatus?.signed_in ? cloudStatus.org : null;
  return {
    enabled: true,
    baseline: "both",
    claudeCodeMultiplier: DEFAULT_CLAUDE_CODE_MULTIPLIER,
    antigravityMultiplier: DEFAULT_ANTIGRAVITY_MULTIPLIER,
    managedByOrg: Boolean(org),
    orgName: org?.name,
  };
}

export function computeSavings(actualUsd: number, cfg: SavingsConfig): SavingsBreakdown {
  const actual = Math.max(0, Number(actualUsd) || 0);
  const calc = (mult: number) => {
    const m = Math.max(1.05, Number(mult) || 1.05);
    const baselineUsd = actual * m;
    const savedUsd = Math.max(0, baselineUsd - actual);
    const reductionPct = Math.round((1 - 1 / m) * 1000) / 10;
    return { baselineUsd, savedUsd, multiplier: m, reductionPct };
  };
  return {
    actualUsd: actual,
    vsClaudeCode: calc(cfg.claudeCodeMultiplier),
    vsAntigravity: calc(cfg.antigravityMultiplier),
  };
}

export function fmtUsdShort(val: number): string {
  if (val >= 10) return `$${val.toFixed(1)}`;
  if (val >= 0.1) return `$${val.toFixed(2)}`;
  return `$${val.toFixed(3)}`;
}

export function formatSavingsCompact(actualUsd: number, cfg: SavingsConfig): string {
  if (!cfg.enabled || actualUsd <= 0.0005) return "";
  const s = computeSavings(actualUsd, cfg);
  if (cfg.baseline === "claude_code") {
    return `saved ~${fmtUsdShort(s.vsClaudeCode.savedUsd)} vs CC`;
  }
  if (cfg.baseline === "antigravity") {
    return `saved ~${fmtUsdShort(s.vsAntigravity.savedUsd)} vs AG`;
  }
  const lo = Math.min(s.vsClaudeCode.savedUsd, s.vsAntigravity.savedUsd);
  const hi = Math.max(s.vsClaudeCode.savedUsd, s.vsAntigravity.savedUsd);
  return `saved ~${fmtUsdShort(lo)}–${fmtUsdShort(hi)}`;
}

export function formatSavingsSidebar(actualUsd: number, cfg: SavingsConfig): { label: string; value: string } | null {
  if (!cfg.enabled || actualUsd <= 0.0005) return null;
  const s = computeSavings(actualUsd, cfg);
  if (cfg.baseline === "claude_code") {
    return { label: "Est. saved vs CC", value: `~${fmtUsdShort(s.vsClaudeCode.savedUsd)}` };
  }
  if (cfg.baseline === "antigravity") {
    return { label: "Est. saved vs AG", value: `~${fmtUsdShort(s.vsAntigravity.savedUsd)}` };
  }
  return {
    label: "Est. saved",
    value: `~${fmtUsdShort(s.vsClaudeCode.savedUsd)} CC · ~${fmtUsdShort(s.vsAntigravity.savedUsd)} AG`,
  };
}

export function formatSavingsTooltip(actualUsd: number, cfg: SavingsConfig): string {
  const s = computeSavings(actualUsd, cfg);
  return (
    `Actual OFCH spend: ${fmtUsdShort(s.actualUsd)}\n` +
    `• vs Claude Code (${s.vsClaudeCode.multiplier.toFixed(2)}×): est. ${fmtUsdShort(s.vsClaudeCode.baselineUsd)} → saved ~${fmtUsdShort(s.vsClaudeCode.savedUsd)} (${s.vsClaudeCode.reductionPct}% lower)\n` +
    `• vs Antigravity (${s.vsAntigravity.multiplier.toFixed(2)}×): est. ${fmtUsdShort(s.vsAntigravity.baselineUsd)} → saved ~${fmtUsdShort(s.vsAntigravity.savedUsd)} (${s.vsAntigravity.reductionPct}% lower)\n` +
    `Basis: Verified Terminal-Bench 2.1 (oneai.company/benchmark)`
  );
}
