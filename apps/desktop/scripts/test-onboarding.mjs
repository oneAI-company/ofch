import test from "node:test";
import assert from "node:assert/strict";
import { computeOnboardingState, summarizeOrgProviders } from "../src/lib/onboarding.ts";

function baseSettings(overrides = {}) {
  return {
    vertex_project: "",
    vertex_location: "global",
    anthropic_api_key_set: false,
    openai_api_key_set: false,
    gemini_api_key_set: false,
    bedrock_api_key_set: false,
    bedrock_region: "us-east-1",
    default_model: "gemini-2.5-pro",
    default_effort: "auto",
    trust_mode: false,
    daily_budget_usd: 25,
    monthly_budget_usd: 500,
    cloud_use_managed_llm: true,
    ...overrides,
  };
}

function baseCloudStatus(providers = {}, overrides = {}) {
  return {
    signed_in: true,
    cloud_url: "https://ofch.oneai.company",
    admin_url: "https://ofch.oneai.company/admin",
    use_managed_llm: true,
    user: { email: "mail@saschaheyer.de", name: "Sascha Heyer", role: "owner" },
    org: {
      id: "org-c507d183",
      name: "Sascha Heyer's Workspace",
      providers,
    },
    ...overrides,
  };
}

test("detects GCP Vertex AI keyless WIF org setup when sa_configured is false", () => {
  const status = baseCloudStatus({
    vertex: {
      enabled: true,
      auth_mode: "wif",
      project: "two-bed-one-gpu",
      location: "global",
      wif_configured: true,
      wif_provider:
        "projects/273156826024/locations/global/workloadIdentityPools/oneai-pool/providers/oneai-provider",
      sa_configured: false,
    },
  });

  const { labels, hasKeyless } = summarizeOrgProviders(status.org.providers);
  assert.deepEqual(labels, ["Vertex AI (WIF Keyless · two-bed-one-gpu)"]);
  assert.equal(hasKeyless, true);

  const returningState = computeOnboardingState(
    baseSettings({ vertex_project: "Sascha-playground-doit" }),
    status,
  );
  assert.equal(returningState.hasOrgVaultKey, true);
  assert.equal(returningState.hasKeylessOrgProvider, true);
  assert.equal(returningState.orgProviderSummary, "Vertex AI (WIF Keyless · two-bed-one-gpu)");
  assert.equal(returningState.hasLocalKey, true);
  assert.equal(returningState.localProviderSummary, "Vertex AI (Sascha-playground-doit)");
  assert.equal(returningState.step, "ready");
  assert.equal(returningState.needsOnboarding, false);
});

test("keeps Step 02 open after fresh sign-in so user can choose org WIF vs local setup vs API key", () => {
  const status = baseCloudStatus({
    vertex: {
      enabled: true,
      auth_mode: "wif",
      project: "two-bed-one-gpu",
      wif_configured: true,
      sa_configured: false,
    },
  });

  const state = computeOnboardingState(
    baseSettings({ vertex_project: "Sascha-playground-doit" }),
    status,
    { requireProviderConfirmation: true },
  );
  assert.equal(state.hasOrgVaultKey, true);
  assert.equal(state.hasLocalKey, true);
  assert.equal(state.step, "provider");
  assert.equal(state.needsOnboarding, true);
});

test("detects Vertex WIF from wif_configured boolean even when project is omitted for member role", () => {
  const { labels, hasKeyless } = summarizeOrgProviders({
    vertex: {
      enabled: true,
      auth_mode: "wif",
      wif_configured: true,
      sa_configured: false,
    },
  });
  assert.deepEqual(labels, ["Vertex AI (WIF Keyless)"]);
  assert.equal(hasKeyless, true);
});

test("requires GCP project ID when only wif_provider is set without wif_configured", () => {
  const { labels } = summarizeOrgProviders({
    vertex: {
      enabled: true,
      auth_mode: "wif",
      wif_provider: "projects/123/locations/global/workloadIdentityPools/p/providers/q",
      project: "",
      wif_configured: false,
      sa_configured: false,
    },
  });
  assert.deepEqual(labels, []);
});

test("detects AWS Bedrock IAM OIDC keyless federation and legacy API keys", () => {
  const oidc = summarizeOrgProviders({
    bedrock: {
      enabled: true,
      auth_mode: "oidc",
      region: "eu-central-1",
      oidc_configured: true,
      key_configured: false,
    },
  });
  assert.deepEqual(oidc.labels, ["AWS Bedrock (IAM OIDC · eu-central-1)"]);
  assert.equal(oidc.hasKeyless, true);

  const apiKey = summarizeOrgProviders({
    bedrock: {
      enabled: true,
      auth_mode: "api_key",
      region: "us-east-1",
      oidc_configured: false,
      key_configured: true,
    },
    anthropic: { enabled: true, key_configured: true },
  });
  assert.deepEqual(apiKey.labels, ["AWS Bedrock (us-east-1)", "Anthropic"]);
  assert.equal(apiKey.hasKeyless, false);
});

test("shows Step 02 when signed in with no org provider configured and managed mode on", () => {
  const state = computeOnboardingState(
    baseSettings({ vertex_project: "Sascha-playground-doit", cloud_use_managed_llm: true }),
    baseCloudStatus({}),
  );
  assert.equal(state.hasOrgVaultKey, false);
  assert.equal(state.hasLocalKey, true);
  assert.equal(state.step, "provider");
  assert.equal(state.needsOnboarding, true);
});

test("prefers shared ofch-core org_providers summary from /api/cloud/status", () => {
  const status = baseCloudStatus(
    {},
    {
      org_providers: {
        ids: ["vertex"],
        labels: ["Vertex AI (WIF Keyless · two-bed-one-gpu)"],
        has_keyless: true,
        vertex_wif_project: "two-bed-one-gpu",
        bedrock_oidc_region: null,
      },
    },
  );
  const state = computeOnboardingState(baseSettings(), status);
  assert.equal(state.hasOrgVaultKey, true);
  assert.equal(state.hasKeylessOrgProvider, true);
  assert.equal(state.orgProviderSummary, "Vertex AI (WIF Keyless · two-bed-one-gpu)");
  assert.equal(state.step, "ready");
});

test("asks a returning user for nothing when the cloud gives no answer", () => {
  const status = baseCloudStatus({}, { org_error: "The cloud did not answer", org_lookup_failed: true });
  assert.equal(computeOnboardingState(baseSettings(), status).step, "ready");
  const afterSignIn = { requireProviderConfirmation: true };
  assert.equal(computeOnboardingState(baseSettings(), status, afterSignIn).step, "provider");
});
