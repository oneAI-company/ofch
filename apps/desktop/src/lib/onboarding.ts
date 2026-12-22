import type { CloudStatus, DeskSettings } from "./types";

export const OFFICIAL_CLOUD_URL = "https://ofch.oneai.company";

export interface OnboardingState {
  signedIn: boolean;
  hasOrgVaultKey: boolean;
  hasLocalKey: boolean;
  localProviderSummary: string;
  usingOrgVault: boolean;
  needsOnboarding: boolean;
  step: "signin" | "provider" | "ready";
}

export function computeOnboardingState(
  settings: DeskSettings | null,
  cloudStatus: CloudStatus | null,
): OnboardingState {
  const signedIn = Boolean(cloudStatus?.signed_in);
  const prov = cloudStatus?.org?.providers;
  const hasOrgVaultKey = Boolean(
    (prov?.gemini?.enabled && prov?.gemini?.key_configured) ||
      (prov?.vertex?.enabled && prov?.vertex?.sa_configured) ||
      (prov?.anthropic?.enabled && prov?.anthropic?.key_configured) ||
      (prov?.openai?.enabled && prov?.openai?.key_configured) ||
      (prov?.bedrock?.enabled && prov?.bedrock?.key_configured),
  );

  const localLabels: string[] = [];
  if (settings?.anthropic_api_key_set) localLabels.push("Anthropic API key");
  if (settings?.openai_api_key_set) localLabels.push("OpenAI API key");
  if (settings?.gemini_api_key_set) localLabels.push("Gemini AI Studio key");
  if (settings?.bedrock_api_key_set) {
    localLabels.push(`AWS Bedrock (${settings.bedrock_region || "us-east-1"})`);
  }
  const vertexProj = (settings?.vertex_project || "").trim();
  if (vertexProj) localLabels.push(`Vertex AI (${vertexProj})`);

  const hasLocalKey = localLabels.length > 0;
  const usingOrgVault = settings?.cloud_use_managed_llm !== false;

  if (!signedIn) {
    return {
      signedIn,
      hasOrgVaultKey,
      hasLocalKey,
      localProviderSummary: localLabels.join(", "),
      usingOrgVault,
      needsOnboarding: true,
      step: "signin",
    };
  }

  // Without an answer from the cloud nobody knows if the vault has a key, so do not ask for one
  const ready = usingOrgVault ? hasOrgVaultKey || Boolean(cloudStatus?.org_lookup_failed) : hasLocalKey;
  return {
    signedIn,
    hasOrgVaultKey,
    hasLocalKey,
    localProviderSummary: localLabels.join(", "),
    usingOrgVault,
    needsOnboarding: !ready,
    step: ready ? "ready" : "provider",
  };
}
