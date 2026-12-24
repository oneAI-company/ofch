import type { CloudStatus, DeskSettings } from "./types";

export const OFFICIAL_CLOUD_URL = "https://ofch.oneai.company";

export interface OnboardingState {
  signedIn: boolean;
  subscriptionActive: boolean;
  hasOrgVaultKey: boolean;
  orgProviderLabels: string[];
  orgProviderSummary: string;
  hasKeylessOrgProvider: boolean;
  hasLocalKey: boolean;
  localProviderLabels: string[];
  localProviderSummary: string;
  usingOrgVault: boolean;
  needsOnboarding: boolean;
  step: "signin" | "billing" | "provider" | "ready";
}

export interface OnboardingOptions {
  /** Keep Step 02 visible after a fresh sign-in so the user can choose Org vs Local vs API key. */
  requireProviderConfirmation?: boolean;
}

export function summarizeOrgProviders(
  prov: NonNullable<CloudStatus["org"]>["providers"] | undefined,
): { labels: string[]; hasKeyless: boolean } {
  const labels: string[] = [];
  let hasKeyless = false;

  const vtx = prov?.vertex;
  if (vtx?.enabled) {
    const project = (vtx.project || "").trim();
    const wifConfigured = Boolean(vtx.wif_configured);
    const hasWif = wifConfigured || Boolean((vtx.wif_provider || "").trim());
    const hasSa = Boolean(vtx.sa_configured);
    const mode = (vtx.auth_mode || "").trim().toLowerCase();
    const usesWif =
      (mode === "wif" && hasWif) ||
      (mode !== "sa_json" && hasWif && !hasSa) ||
      (!hasSa && hasWif);

    if (usesWif && (wifConfigured || project)) {
      hasKeyless = true;
      labels.push(project ? `Vertex AI (WIF Keyless · ${project})` : "Vertex AI (WIF Keyless)");
    } else if (hasSa) {
      labels.push(project ? `Vertex AI (${project})` : "Vertex AI (Service Account)");
    }
  }

  const bdr = prov?.bedrock;
  if (bdr?.enabled) {
    const region = (bdr.region || "").trim();
    const hasOidc = Boolean(bdr.oidc_configured || (bdr.role_arn || "").trim());
    const hasKey = Boolean(bdr.key_configured);
    const mode = (bdr.auth_mode || "").trim().toLowerCase();
    const usesOidc =
      (mode === "oidc" && hasOidc) ||
      (mode !== "api_key" && hasOidc && !hasKey) ||
      (!hasKey && hasOidc);

    if (usesOidc) {
      hasKeyless = true;
      labels.push(region ? `AWS Bedrock (IAM OIDC · ${region})` : "AWS Bedrock (IAM OIDC)");
    } else if (hasKey) {
      labels.push(region ? `AWS Bedrock (${region})` : "AWS Bedrock");
    }
  }

  if (prov?.anthropic?.enabled && prov?.anthropic?.key_configured) {
    labels.push("Anthropic");
  }
  if (prov?.openai?.enabled && prov?.openai?.key_configured) {
    labels.push("OpenAI");
  }
  if (prov?.gemini?.enabled && prov?.gemini?.key_configured) {
    labels.push("Gemini API");
  }

  return { labels, hasKeyless };
}

/**
 * Prefer the pre-parsed `org_providers` summary computed by `ofch-core` in the desktop daemon so
 * the Mac app and CLI share one parser; fall back to raw `org.providers` only for older payloads.
 */
export function resolveOrgProviderSummary(
  cloudStatus: CloudStatus | null,
): { labels: string[]; hasKeyless: boolean } {
  const shared = cloudStatus?.org_providers;
  if (shared && Array.isArray(shared.labels)) {
    return {
      labels: shared.labels,
      hasKeyless: Boolean(shared.has_keyless),
    };
  }
  return summarizeOrgProviders(cloudStatus?.org?.providers);
}

export function computeOnboardingState(
  settings: DeskSettings | null,
  cloudStatus: CloudStatus | null,
  options?: OnboardingOptions,
): OnboardingState {
  const signedIn = Boolean(cloudStatus?.signed_in);
  const billing = cloudStatus?.org?.billing;
  const subStatus = String(billing?.subscription_status || "").toLowerCase();
  const subscriptionActive = !billing
    ? true
    : Boolean(billing.comped) || subStatus === "active" || subStatus === "trialing";
  const { labels: orgProviderLabels, hasKeyless: hasKeylessOrgProvider } =
    resolveOrgProviderSummary(cloudStatus);
  const hasOrgVaultKey = orgProviderLabels.length > 0;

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
  const orgProviderSummary = orgProviderLabels.join(", ");
  const localProviderSummary = localLabels.join(", ");

  if (!signedIn) {
    return {
      signedIn,
      subscriptionActive,
      hasOrgVaultKey,
      orgProviderLabels,
      orgProviderSummary,
      hasKeylessOrgProvider,
      hasLocalKey,
      localProviderLabels: localLabels,
      localProviderSummary,
      usingOrgVault,
      needsOnboarding: true,
      step: "signin",
    };
  }

  if (!subscriptionActive) {
    return {
      signedIn,
      subscriptionActive: false,
      hasOrgVaultKey,
      orgProviderLabels,
      orgProviderSummary,
      hasKeylessOrgProvider,
      hasLocalKey,
      localProviderLabels: localLabels,
      localProviderSummary,
      usingOrgVault,
      needsOnboarding: true,
      step: "billing",
    };
  }

  // Without an answer from the cloud nobody knows if the vault has a key, so do not ask for one
  const ready =
    !options?.requireProviderConfirmation &&
    (usingOrgVault ? hasOrgVaultKey || Boolean(cloudStatus?.org_lookup_failed) : hasLocalKey);
  return {
    signedIn,
    subscriptionActive: true,
    hasOrgVaultKey,
    orgProviderLabels,
    orgProviderSummary,
    hasKeylessOrgProvider,
    hasLocalKey,
    localProviderLabels: localLabels,
    localProviderSummary,
    usingOrgVault,
    needsOnboarding: !ready,
    step: ready ? "ready" : "provider",
  };
}
