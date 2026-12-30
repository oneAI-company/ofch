import { useEffect, useRef, useState } from "react";
import { Check, Copy, ExternalLink, KeyRound, Laptop, RefreshCw, ShieldCheck } from "lucide-react";
import { api, openExternalUrl } from "../lib/api";
import { OFFICIAL_CLOUD_URL, type OnboardingState } from "../lib/onboarding";
import type { CloudStatus, DeskSettings } from "../lib/types";
import { FlatSelect } from "./FlatSelect";

type LocalProviderTab = "anthropic" | "openai" | "gemini" | "vertex" | "bedrock";
type ProviderSource = "org" | "local" | "manual";

function defaultProviderSource(ob: OnboardingState): ProviderSource {
  if (ob.hasOrgVaultKey) return "org";
  if (ob.hasLocalKey) return "local";
  return "manual";
}

const VERTEX_LOCATIONS = [
  { value: "global", label: "global (Recommended)", meta: "all Gemini models" },
  { value: "us-central1", label: "us-central1", meta: "Iowa" },
  { value: "europe-west4", label: "europe-west4", meta: "Netherlands" },
  { value: "europe-west1", label: "europe-west1", meta: "Belgium" },
  { value: "us-east5", label: "us-east5", meta: "Ohio" },
  { value: "asia-northeast1", label: "asia-northeast1", meta: "Tokyo" },
];

const BEDROCK_REGIONS = [
  { value: "us-east-1", label: "us-east-1", meta: "N. Virginia" },
  { value: "us-west-2", label: "us-west-2", meta: "Oregon" },
  { value: "eu-central-1", label: "eu-central-1", meta: "Frankfurt" },
  { value: "eu-west-1", label: "eu-west-1", meta: "Ireland" },
  { value: "ap-southeast-1", label: "ap-southeast-1", meta: "Singapore" },
  { value: "ap-northeast-1", label: "ap-northeast-1", meta: "Tokyo" },
];

interface OnboardingScreenProps {
  onboarding: OnboardingState;
  settings: DeskSettings;
  cloudStatus: CloudStatus | null;
  hasExistingThreads: boolean;
  onSignInStarted?: () => void;
  onAuthComplete: () => Promise<void>;
  onRefreshCloud: () => Promise<void>;
  onSaveSettings: (patch: Partial<DeskSettings>) => Promise<void>;
  onSignOut: () => Promise<void>;
  onSkip: () => void;
}

export function OnboardingScreen({
  onboarding,
  settings,
  cloudStatus,
  hasExistingThreads,
  onSignInStarted,
  onAuthComplete,
  onRefreshCloud,
  onSaveSettings,
  onSignOut,
  onSkip,
}: OnboardingScreenProps) {
  // Step 1: Device Flow state
  const [authPhase, setAuthPhase] = useState<"idle" | "waiting">("idle");
  const [startingAuth, setStartingAuth] = useState(false);
  const [deviceCode, setDeviceCode] = useState("");
  const [userCode, setUserCode] = useState("");
  const [verifyUrl, setVerifyUrl] = useState("");
  const [codeCopied, setCodeCopied] = useState(false);
  const [authError, setAuthError] = useState("");

  // Step 2: Provider setup state
  const [selectedSource, setSelectedSource] = useState<ProviderSource>(() =>
    defaultProviderSource(onboarding),
  );
  const userPickedSourceRef = useRef(false);
  const [providerTab, setProviderTab] = useState<LocalProviderTab>("anthropic");
  const [apiKey, setApiKey] = useState("");
  const [vertexProject, setVertexProject] = useState(settings.vertex_project || "");
  const [vertexLocation, setVertexLocation] = useState(settings.vertex_location || "global");
  const [bedrockRegion, setBedrockRegion] = useState(settings.bedrock_region || "us-east-1");
  const [saving, setSaving] = useState(false);
  const [checkingVault, setCheckingVault] = useState(false);
  const [providerError, setProviderError] = useState("");

  async function startBrowserSignIn() {
    if (startingAuth) return;
    setAuthError("");
    setCodeCopied(false);
    setStartingAuth(true);
    try {
      const res = await api.cloudDeviceStart();
      onSignInStarted?.();
      setDeviceCode(res.device_code);
      setUserCode(res.user_code);
      setVerifyUrl(res.verification_uri);
      setAuthPhase("waiting");
      try {
        await openExternalUrl(res.verification_uri);
      } catch (openErr) {
        setAuthError(openErr instanceof Error ? openErr.message : "Could not open browser automatically: click Re-open browser.");
      }
    } catch (err) {
      setAuthError(err instanceof Error ? err.message : "Could not reach One AI Company");
    } finally {
      setStartingAuth(false);
    }
  }

  useEffect(() => {
    if (authPhase !== "waiting" || !deviceCode) return;
    let cancelled = false;
    const id = window.setInterval(async () => {
      try {
        const res = await api.cloudDevicePoll(deviceCode);
        if (cancelled) return;
        if (res.status === "approved") {
          window.clearInterval(id);
          setAuthPhase("idle");
          setDeviceCode("");
          await onAuthComplete();
        } else if (res.status === "expired" || res.status === "denied") {
          setAuthError(`Sign-in ${res.status}. Please try again.`);
          setAuthPhase("idle");
          setDeviceCode("");
          window.clearInterval(id);
        }
      } catch (err) {
        if (!cancelled) setAuthError(err instanceof Error ? err.message : "Polling error");
      }
    }, 2000);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [authPhase, deviceCode, onAuthComplete]);

  // Auto re-check Org Vault when returning from Admin Console in the browser
  useEffect(() => {
    if (onboarding.step !== "provider") return;
    const handleFocus = () => {
      void onRefreshCloud();
    };
    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [onboarding.step, onRefreshCloud]);

  // Keep the default choice synced with newly detected org/local providers until the user picks manually
  useEffect(() => {
    if (onboarding.step !== "provider") {
      userPickedSourceRef.current = false;
      return;
    }
    if (!userPickedSourceRef.current) {
      setSelectedSource(defaultProviderSource(onboarding));
      return;
    }
    if (selectedSource === "local" && !onboarding.hasLocalKey) {
      setSelectedSource(defaultProviderSource(onboarding));
    }
  }, [onboarding.step, onboarding.hasOrgVaultKey, onboarding.hasLocalKey, selectedSource]);

  function selectSource(src: ProviderSource) {
    userPickedSourceRef.current = true;
    setSelectedSource(src);
    setProviderError("");
  }

  function handleChoiceKeyDown(e: React.KeyboardEvent<HTMLDivElement>, src: ProviderSource) {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      selectSource(src);
    }
  }

  async function handleRecheckVault() {
    setCheckingVault(true);
    setProviderError("");
    try {
      await onRefreshCloud();
    } finally {
      setCheckingVault(false);
    }
  }

  async function handleUseOrgVault() {
    setSaving(true);
    setProviderError("");
    try {
      await onSaveSettings({ cloud_use_managed_llm: true });
    } catch (err) {
      setProviderError(err instanceof Error ? err.message : "Failed updating settings");
    } finally {
      setSaving(false);
    }
  }

  async function handleUseExistingLocalKey() {
    setSaving(true);
    setProviderError("");
    try {
      await onSaveSettings({ cloud_use_managed_llm: false });
    } catch (err) {
      setProviderError(err instanceof Error ? err.message : "Failed updating settings");
    } finally {
      setSaving(false);
    }
  }

  async function handleSaveLocalProvider() {
    setProviderError("");
    const patch: Partial<DeskSettings> = {
      cloud_use_managed_llm: false,
      default_effort: "auto",
    };
    if (providerTab === "anthropic") {
      if (!apiKey.trim()) {
        setProviderError("Enter your Anthropic API key (sk-ant-…).");
        return;
      }
      patch.anthropic_api_key = apiKey.trim();
      patch.default_model = "claude-auto";
    } else if (providerTab === "openai") {
      if (!apiKey.trim()) {
        setProviderError("Enter your OpenAI API key (sk-…).");
        return;
      }
      patch.openai_api_key = apiKey.trim();
      patch.default_model = "openai-auto";
    } else if (providerTab === "gemini") {
      if (!apiKey.trim()) {
        setProviderError("Enter your Gemini AI Studio API key (AIza…).");
        return;
      }
      patch.gemini_api_key = apiKey.trim();
      patch.default_model = "gemini-auto";
    } else if (providerTab === "bedrock") {
      if (!apiKey.trim()) {
        setProviderError("Enter your Amazon Bedrock API key.");
        return;
      }
      patch.bedrock_api_key = apiKey.trim();
      patch.bedrock_region = bedrockRegion.trim() || "us-east-1";
      patch.default_model = "anthropic.claude-sonnet-4-6-v1:0";
    } else {
      if (!vertexProject.trim()) {
        setProviderError("Enter your GCP Vertex AI project ID.");
        return;
      }
      patch.vertex_project = vertexProject.trim();
      patch.vertex_location = vertexLocation.trim() || "global";
      patch.default_model = "gemini-auto";
    }

    setSaving(true);
    try {
      await onSaveSettings(patch);
    } catch (err) {
      setProviderError(err instanceof Error ? err.message : "Failed saving provider key");
    } finally {
      setSaving(false);
    }
  }

  const configuredCloudBase =
    (settings.cloud_url || cloudStatus?.cloud_url || "").trim().replace(/\/$/, "") || OFFICIAL_CLOUD_URL;
  const adminUrl = cloudStatus?.admin_url || `${configuredCloudBase}/admin`;
  const orgName = cloudStatus?.org?.name || "your workspace";
  const orgError = (cloudStatus?.org_error || "").trim();
  const userRole = cloudStatus?.user?.role || "member";
  const isOrgAdmin = userRole === "owner" || userRole === "admin";
  const isProviderStep = onboarding.step === "provider";

  return (
    <div
      className="onboarding-overlay"
      onMouseMove={(e) => {
        const rect = e.currentTarget.getBoundingClientRect();
        if (!rect.width || !rect.height) return;
        const nx = ((e.clientX - rect.left) / rect.width - 0.5) * 2;
        const ny = ((e.clientY - rect.top) / rect.height - 0.5) * 2;
        e.currentTarget.style.setProperty("--px", nx.toFixed(3));
        e.currentTarget.style.setProperty("--py", ny.toFixed(3));
      }}
      onMouseLeave={(e) => {
        e.currentTarget.style.setProperty("--px", "0");
        e.currentTarget.style.setProperty("--py", "0");
      }}
    >
      <div className="onboarding-dragbar" data-tauri-drag-region />
      <div className="onboarding-split">
        <div className={`onboarding-scroll ${isProviderStep ? "is-provider" : ""}`}>
          <div className={`onboarding-col ${isProviderStep ? "is-provider" : ""}`}>
          {/* Brand + 3-step indicator */}
          <div className="onboarding-top">
            <div className="onboarding-brand">
              <span className="brand-mark">1</span>
              <span className="brand-name">OFCH</span>
            </div>
            <div className="onboarding-steps" aria-label="Setup progress">
              <span className={`onboarding-step ${onboarding.step === "signin" ? "is-active" : "is-done"}`}>
                {onboarding.signedIn ? <Check size={12} /> : "01"} Sign in
              </span>
              <span className="onboarding-step-sep">/</span>
              <span className={`onboarding-step ${onboarding.step === "billing" ? "is-active" : (onboarding.signedIn && onboarding.subscriptionActive ? "is-done" : "")}`}>
                {onboarding.signedIn && onboarding.subscriptionActive ? <Check size={12} /> : "02"} Plan
              </span>
              <span className="onboarding-step-sep">/</span>
              <span className={`onboarding-step ${onboarding.step === "provider" ? "is-active" : ""}`}>
                03 Choose provider
              </span>
            </div>
          </div>

          {onboarding.step === "signin" ? (
            <>
              <div className="onboarding-header">
                <div className="onboarding-kicker">STEP 01 OF 03 · FROM $49.99/SEAT/MO · BRING YOUR OWN KEY (BYOK)</div>
                <h1 className="onboarding-title">Sign in to One AI Company.</h1>
                <p className="onboarding-sub">
                  Sign in with <strong>GitHub</strong>, <strong>Google</strong>, or{" "}
                  <strong>Corporate SSO</strong> (for companies on Enterprise).{" "}
                  <strong>$69.99/seat/mo</strong> for 1–4 seats (down to{" "}
                  <strong>$49.99/seat/mo</strong> with team volume pricing), all-in for Desktop,
                  CLI, Mobile, and Gateway using your own AI provider keys with zero token markup.
                </p>
              </div>

              <div className="onboarding-stats" aria-label="Verified Terminal-Bench 2.1 savings">
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">-79%</span>
                  <span className="onboarding-stat-label">Lower cost on Gemini 4</span>
                  <span className="onboarding-stat-sub">4.72x cheaper vs Antigravity</span>
                </div>
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">-56%</span>
                  <span className="onboarding-stat-label">Lower cost on Claude Opus&nbsp;5.5</span>
                  <span className="onboarding-stat-sub">2.28x cheaper vs Claude Code</span>
                </div>
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">80-85%</span>
                  <span className="onboarding-stat-label">Fewer tokens per task</span>
                  <span className="onboarding-stat-sub">Verified 89-task TB 2.1</span>
                </div>
              </div>

              {authPhase === "idle" ? (
                <div className="onboarding-action-bar">
                  {(authError || cloudStatus?.session_expired) && (
                    <div className="onboarding-error">
                      {authError || "Your sign-in has expired. Sign in again to go on. Your threads and settings are still here."}
                    </div>
                  )}
                  <div className="onboarding-action-row">
                    <button type="button" className="send-btn onboarding-primary-btn" disabled={startingAuth} onClick={startBrowserSignIn}>
                      {startingAuth ? "Opening browser…" : "Continue in browser →"}
                    </button>
                    {hasExistingThreads ? (
                      <button type="button" className="onboarding-link-btn" onClick={onSkip}>
                        Preview app first
                      </button>
                    ) : (
                      <span className="onboarding-security-note">
                        <ShieldCheck size={16} style={{ color: "var(--accent-pine)" }} />
                        Zero raw provider keys stored on this Mac
                      </span>
                    )}
                  </div>
                </div>
              ) : (
                <div className="onboarding-device-wait">
                  <div className="onboarding-device-label">CONFIRM THIS CODE IN YOUR BROWSER</div>
                  <div className="onboarding-device-code">{userCode}</div>
                  {authError && <div className="onboarding-error">{authError}</div>}
                  <div className="onboarding-action-row">
                    <span className="onboarding-wait-status">Waiting for browser approval…</span>
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="ghost-btn"
                        onClick={() => {
                          if (!userCode) return;
                          void navigator.clipboard
                            ?.writeText(userCode)
                            .then(() => {
                              setCodeCopied(true);
                              window.setTimeout(() => setCodeCopied(false), 1800);
                            })
                            .catch(() => {});
                        }}
                      >
                        {codeCopied ? <Check size={13} /> : <Copy size={13} />}
                        <span>{codeCopied ? "Copied" : "Copy code"}</span>
                      </button>
                      <button type="button" className="ghost-btn" onClick={() => setAuthPhase("idle")}>
                        Cancel
                      </button>
                      <button type="button" className="ghost-btn" onClick={() => openExternalUrl(verifyUrl)}>
                        <ExternalLink size={13} />
                        <span>Re-open browser</span>
                      </button>
                    </div>
                  </div>
                </div>
              )}

              <div className="onboarding-pillars">
                <div className="onboarding-pillar">
                  <KeyRound size={19} className="onboarding-pillar-ico" />
                  <div>
                    <strong>Why Bring Your Own Key (BYOK) instead of consumer subscriptions?</strong>
                    <p>
                      Consumer subscriptions like Claude Pro/Max or ChatGPT Plus are locked to their
                      own apps and prohibit third-party harness logins. With BYOK, you plug in your
                      own Anthropic, OpenAI, Google Gemini API, Vertex AI, or AWS Bedrock billing
                      directly with zero token markup, no artificial session limits, and full privacy.
                    </p>
                  </div>
                </div>
                <div className="onboarding-pillar">
                  <ShieldCheck size={19} className="onboarding-pillar-ico" />
                  <div>
                    <strong>Zero raw provider keys exposed to agents</strong>
                    <p>
                      Use your Organization Vault so laptops hold zero API keys, or keep personal
                      keys encrypted in macOS Keychain, never exposed to agent shells. Includes
                      isolated Git worktrees, 11-language auto-checks, and live per-turn savings.
                    </p>
                  </div>
                </div>
              </div>
            </>
          ) : onboarding.step === "billing" ? (
            <>
              <div className="onboarding-header">
                <div className="onboarding-account-strip">
                  <span>
                    Signed in as <strong>{cloudStatus?.user?.email}</strong> ·{" "}
                    {cloudStatus?.org?.name || "Workspace"}
                  </span>
                  <button type="button" className="onboarding-link-btn" onClick={onSignOut}>
                    Sign out
                  </button>
                </div>
                <div className="onboarding-kicker">STEP 02 OF 03 · FROM $49.99/SEAT/MO · PURE BYOK</div>
                <h1 className="onboarding-title">Activate your seat to start.</h1>
                <p className="onboarding-sub">
                  <strong>{cloudStatus?.org?.name || "This workspace"}</strong> does not have an
                  active subscription yet. OFCH runs our server-side
                  tokenomics optimization kernel (56–79% lower bills) starting at{" "}
                  <strong>$69.99/seat/mo</strong> and dropping to{" "}
                  <strong>$49.99/seat/mo</strong> as your team grows, with zero token markup.
                </p>
              </div>

              <div className="onboarding-tiers" aria-label="Volume pricing per seat">
                <div className="onboarding-tier">
                  <span className="onboarding-tier-seats">1–4 seats</span>
                  <span className="onboarding-tier-price">$69.99</span>
                  <span className="onboarding-tier-disc">Base rate</span>
                </div>
                <div className="onboarding-tier">
                  <span className="onboarding-tier-seats">5–24 seats</span>
                  <span className="onboarding-tier-price">$61.99</span>
                  <span className="onboarding-tier-disc">Save 11%</span>
                </div>
                <div className="onboarding-tier">
                  <span className="onboarding-tier-seats">25–99 seats</span>
                  <span className="onboarding-tier-price">$56.99</span>
                  <span className="onboarding-tier-disc">Save 19%</span>
                </div>
                <div className="onboarding-tier">
                  <span className="onboarding-tier-seats">100+ seats</span>
                  <span className="onboarding-tier-price">$49.99</span>
                  <span className="onboarding-tier-disc">Save 29%</span>
                </div>
              </div>

              <div className="onboarding-stats" aria-label="Verified Terminal-Bench 2.1 savings">
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">-79%</span>
                  <span className="onboarding-stat-label">Lower cost on Gemini 4</span>
                  <span className="onboarding-stat-sub">Breaks even at $63–$89/mo spend</span>
                </div>
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">-56%</span>
                  <span className="onboarding-stat-label">Lower cost on Claude Opus&nbsp;5.5</span>
                  <span className="onboarding-stat-sub">Breaks even at $89–$125/mo spend</span>
                </div>
                <div className="onboarding-stat">
                  <span className="onboarding-stat-num">$0</span>
                  <span className="onboarding-stat-label">Token markup</span>
                  <span className="onboarding-stat-sub">Pure BYOK · Zero retention</span>
                </div>
              </div>

              <div className="onboarding-action-bar">
                <div className="onboarding-action-row">
                  <button
                    type="button"
                    className="send-btn onboarding-primary-btn"
                    onClick={() => openExternalUrl(adminUrl)}
                  >
                    <ExternalLink size={15} />
                    <span>Activate Subscription (from $49.99/seat/mo) →</span>
                  </button>
                  <button
                    type="button"
                    className="onboarding-link-btn"
                    disabled={checkingVault}
                    onClick={handleRecheckVault}
                  >
                    <RefreshCw size={14} className={checkingVault ? "spin" : ""} />
                    <span>{checkingVault ? "Checking…" : "I subscribed: Check again"}</span>
                  </button>
                </div>
              </div>

              <div className="onboarding-pillars">
                <div className="onboarding-pillar">
                  <ShieldCheck size={19} className="onboarding-pillar-ico" />
                  <div>
                    <strong>Already part of a paid company workspace?</strong>
                    <p>
                      Click Sign out above and approve this device under your company workspace
                      (or ask your workspace admin to invite your email).
                    </p>
                  </div>
                </div>
              </div>
            </>
          ) : (
            <>
              <div className="onboarding-header">
                <div className="onboarding-account-strip">
                  <span>
                    Signed in as <strong>{cloudStatus?.user?.email}</strong> ·{" "}
                    {cloudStatus?.org?.name || "Workspace"}
                  </span>
                  <button type="button" className="onboarding-link-btn" onClick={onSignOut}>
                    Sign out
                  </button>
                </div>
                <div className="onboarding-kicker">STEP 03 OF 03 · CHOOSE PROVIDER</div>
                <h1 className="onboarding-title">
                  {onboarding.hasOrgVaultKey || onboarding.hasLocalKey
                    ? "Choose how to connect."
                    : "Connect a provider."}
                </h1>
                <p className="onboarding-sub">
                  {onboarding.hasOrgVaultKey && onboarding.hasLocalKey ? (
                    <>
                      We see an active organization setup for <strong>{orgName}</strong> and a local
                      setup on this Mac. Choose which one to use, or enter a personal API key.
                    </>
                  ) : onboarding.hasOrgVaultKey ? (
                    <>
                      We see an active organization setup for <strong>{orgName}</strong>. Continue
                      with your workspace setup, or enter a personal API key instead.
                    </>
                  ) : orgError ? (
                    <>
                      We couldn&apos;t load organization settings for <strong>{orgName}</strong>.
                      Sign out and sign back in to refresh your session
                      {onboarding.hasLocalKey
                        ? ", or use your detected local setup below."
                        : ", or enter a personal API key below."}
                    </>
                  ) : onboarding.hasLocalKey ? (
                    <>
                      No organization provider is configured yet for <strong>{orgName}</strong>, but
                      we detected a local setup on this Mac. Use it now, set up your organization in
                      Admin Console, or enter another API key.
                    </>
                  ) : (
                    <>
                      No organization or local provider is configured yet. Set up your{" "}
                      <strong>Organization Console</strong> (recommended: zero raw keys on this Mac)
                      or enter a personal API key below.
                    </>
                  )}
                </p>
              </div>

              {providerError && <div className="onboarding-error">{providerError}</div>}

              <div
                className="onboarding-choices"
                role="radiogroup"
                aria-label="Provider connection source"
              >
                {/* Choice 1: Organization Setup (WIF / IAM OIDC / Secret Vault) */}
                <div
                  role="radio"
                  aria-checked={selectedSource === "org"}
                  tabIndex={0}
                  className={`onboarding-choice ${selectedSource === "org" ? "is-selected" : ""}`}
                  onClick={() => selectSource("org")}
                  onKeyDown={(e) => handleChoiceKeyDown(e, "org")}
                >
                  <div className="onboarding-choice-top">
                    <span
                      className={`onboarding-radio ${selectedSource === "org" ? "is-selected" : ""}`}
                      aria-hidden="true"
                    />
                    <div className="onboarding-choice-body">
                      <div className="onboarding-choice-head">
                        <div>
                          <div className="onboarding-option-kicker">
                            <ShieldCheck size={13} />
                            <span>RECOMMENDED · ZERO RAW KEYS ON THIS MAC</span>
                          </div>
                          <h2 className="onboarding-choice-title">
                            {onboarding.hasOrgVaultKey
                              ? "Use organization setup"
                              : "Organization Vault & Federation"}
                          </h2>
                        </div>
                        {onboarding.hasOrgVaultKey ? (
                          <span className="onboarding-pill-ok">Ready</span>
                        ) : orgError ? (
                          <span className="onboarding-pill-muted">Could not verify</span>
                        ) : (
                          <span className="onboarding-pill-muted">Not configured</span>
                        )}
                      </div>

                      {onboarding.hasOrgVaultKey && (
                        <div className="onboarding-choice-detected">
                          <span>Active in {orgName}:</span>{" "}
                          <strong>{onboarding.orgProviderSummary}</strong>
                        </div>
                      )}

                      {!onboarding.hasOrgVaultKey && orgError && (
                        <div className="onboarding-error" style={{ marginTop: 2 }}>
                          Could not load organization providers ({orgError}). Click Check again or
                          Sign out and sign back in.
                        </div>
                      )}

                      <p className="onboarding-option-desc">
                        {onboarding.hasOrgVaultKey
                          ? onboarding.hasKeylessOrgProvider
                            ? "Uses your workspace's keyless federation (GCP WIF / AWS IAM OIDC) or Secret Vault. Zero raw keys stored on this Mac."
                            : "Uses your workspace's configured provider vault in Admin Console. Zero raw keys stored on this Mac."
                          : isOrgAdmin
                            ? "Configure keyless GCP WIF, AWS IAM OIDC, or provider API keys once in Admin Console so every device runs with zero raw keys on disk."
                            : "Ask your workspace admin to configure a provider in Admin Console, then click Check again."}
                      </p>

                      <div
                        className="onboarding-choice-inline-actions"
                        onClick={(e) => e.stopPropagation()}
                      >
                        {onboarding.hasOrgVaultKey ? (
                          <>
                            <button
                              type="button"
                              className="onboarding-link-btn"
                              onClick={() => openExternalUrl(adminUrl)}
                            >
                              {isOrgAdmin ? "Manage in Admin Console ↗" : "Open Portal ↗"}
                            </button>
                            <button
                              type="button"
                              className="onboarding-link-btn"
                              disabled={checkingVault}
                              onClick={handleRecheckVault}
                            >
                              {checkingVault ? "Checking…" : "Refresh"}
                            </button>
                          </>
                        ) : selectedSource !== "org" ? (
                          <>
                            <button
                              type="button"
                              className="onboarding-link-btn"
                              onClick={() => openExternalUrl(adminUrl)}
                            >
                              {isOrgAdmin ? "Open Admin Console ↗" : "Open Portal ↗"}
                            </button>
                            <button
                              type="button"
                              className="onboarding-link-btn"
                              disabled={checkingVault}
                              onClick={handleRecheckVault}
                            >
                              {checkingVault ? "Checking…" : "Check again"}
                            </button>
                          </>
                        ) : null}
                      </div>
                    </div>
                  </div>
                </div>

                {/* Choice 2: Detected local setup on this Mac */}
                {onboarding.hasLocalKey && (
                  <div
                    role="radio"
                    aria-checked={selectedSource === "local"}
                    tabIndex={0}
                    className={`onboarding-choice ${selectedSource === "local" ? "is-selected" : ""}`}
                    onClick={() => selectSource("local")}
                    onKeyDown={(e) => handleChoiceKeyDown(e, "local")}
                  >
                    <div className="onboarding-choice-top">
                      <span
                        className={`onboarding-radio ${selectedSource === "local" ? "is-selected" : ""}`}
                        aria-hidden="true"
                      />
                      <div className="onboarding-choice-body">
                        <div className="onboarding-choice-head">
                          <div>
                            <div className="onboarding-option-kicker">
                              <Laptop size={13} />
                              <span>DETECTED ON THIS MAC</span>
                            </div>
                            <h2 className="onboarding-choice-title">Use detected local setup</h2>
                          </div>
                          <span className="onboarding-pill-ok">Detected</span>
                        </div>
                        <div className="onboarding-choice-detected">
                          <span>Detected locally:</span>{" "}
                          <strong>{onboarding.localProviderSummary}</strong>
                        </div>
                        <p className="onboarding-option-desc">
                          Run directly with the local credentials already configured on this Mac
                          instead of your organization setup.
                        </p>
                      </div>
                    </div>
                  </div>
                )}

                {/* Choice 3: Enter a personal API key or GCP project */}
                <div
                  role="radio"
                  aria-checked={selectedSource === "manual"}
                  tabIndex={0}
                  className={`onboarding-choice ${selectedSource === "manual" ? "is-selected" : ""}`}
                  onClick={() => selectSource("manual")}
                  onKeyDown={(e) => handleChoiceKeyDown(e, "manual")}
                >
                  <div className="onboarding-choice-top">
                    <span
                      className={`onboarding-radio ${selectedSource === "manual" ? "is-selected" : ""}`}
                      aria-hidden="true"
                    />
                    <div className="onboarding-choice-body">
                      <div className="onboarding-choice-head">
                        <div>
                          <div className="onboarding-option-kicker">
                            <KeyRound size={13} />
                            <span>PERSONAL BYOK · MACOS KEYCHAIN</span>
                          </div>
                          <h2 className="onboarding-choice-title">
                            Enter a personal API key or GCP project
                          </h2>
                        </div>
                      </div>
                      <p className="onboarding-option-desc">
                        Connect your own Anthropic, OpenAI, Gemini API, GCP Vertex AI, or AWS
                        Bedrock credentials on this Mac.
                      </p>

                      {selectedSource === "manual" && (
                        <div
                          className="onboarding-manual-form"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <div className="onboarding-tabs" role="tablist">
                            {(
                              [
                                ["anthropic", "Anthropic"],
                                ["openai", "OpenAI"],
                                ["gemini", "Gemini API Key"],
                                ["vertex", "GCP Vertex AI"],
                                ["bedrock", "AWS Bedrock"],
                              ] as const
                            ).map(([id, label]) => (
                              <button
                                key={id}
                                type="button"
                                role="tab"
                                aria-selected={providerTab === id}
                                className={`onboarding-tab ${providerTab === id ? "is-active" : ""}`}
                                onClick={() => {
                                  setProviderTab(id);
                                  setApiKey("");
                                  setProviderError("");
                                }}
                              >
                                {label}
                              </button>
                            ))}
                          </div>

                          {providerTab === "vertex" ? (
                            <div className="onboarding-vertex-grid">
                              <label className="field-label">
                                <span>GCP Project ID (uses local gcloud ADC)</span>
                                <input
                                  className="field-input"
                                  value={vertexProject}
                                  onChange={(e) => setVertexProject(e.target.value)}
                                  placeholder="my-gcp-project"
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter") void handleSaveLocalProvider();
                                  }}
                                />
                              </label>
                              <div className="field-label">
                                <span>Location</span>
                                <FlatSelect
                                  variant="field"
                                  direction="up"
                                  align="right"
                                  minMenuWidth={240}
                                  value={vertexLocation}
                                  options={VERTEX_LOCATIONS}
                                  onChange={setVertexLocation}
                                />
                              </div>
                            </div>
                          ) : providerTab === "bedrock" ? (
                            <div className="onboarding-vertex-grid">
                              <label className="field-label">
                                <span>Amazon Bedrock API Key</span>
                                <input
                                  type="password"
                                  className="field-input"
                                  value={apiKey}
                                  onChange={(e) => setApiKey(e.target.value)}
                                  placeholder="ABSK…"
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter") void handleSaveLocalProvider();
                                  }}
                                />
                              </label>
                              <div className="field-label">
                                <span>AWS Region</span>
                                <FlatSelect
                                  variant="field"
                                  direction="up"
                                  align="right"
                                  minMenuWidth={220}
                                  value={bedrockRegion}
                                  options={BEDROCK_REGIONS}
                                  onChange={setBedrockRegion}
                                />
                              </div>
                            </div>
                          ) : (
                            <label className="field-label">
                              <span>
                                {providerTab === "anthropic"
                                  ? "Anthropic API Key"
                                  : providerTab === "openai"
                                    ? "OpenAI API Key"
                                    : "Google AI Studio Gemini API Key"}
                              </span>
                              <input
                                type="password"
                                className="field-input"
                                value={apiKey}
                                onChange={(e) => setApiKey(e.target.value)}
                                placeholder={
                                  providerTab === "anthropic"
                                    ? "sk-ant-…"
                                    : providerTab === "openai"
                                      ? "sk-…"
                                      : "AIza…"
                                }
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") void handleSaveLocalProvider();
                                }}
                              />
                            </label>
                          )}
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              </div>

              {/* Single clear step-level action bar */}
              <div className="onboarding-submit-bar">
                <span className="onboarding-submit-note">
                  {selectedSource === "org"
                    ? "Zero raw keys stored on this Mac · you can switch anytime in Settings."
                    : selectedSource === "local"
                      ? "Uses your existing local setup · switch to organization setup anytime in Settings."
                      : "Stored encrypted in macOS Keychain · never exposed to sandboxed shell commands."}
                </span>
                <div className="onboarding-submit-actions">
                  {selectedSource === "org" ? (
                    onboarding.hasOrgVaultKey ? (
                      <button
                        type="button"
                        className="send-btn"
                        disabled={saving}
                        onClick={handleUseOrgVault}
                      >
                        {saving ? "Activating…" : "Use organization setup →"}
                      </button>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="ghost-btn"
                          disabled={checkingVault}
                          onClick={handleRecheckVault}
                        >
                          <RefreshCw size={13} />
                          <span>{checkingVault ? "Checking…" : "Check again"}</span>
                        </button>
                        <button
                          type="button"
                          className="send-btn"
                          onClick={() => openExternalUrl(adminUrl)}
                        >
                          <ExternalLink size={14} />
                          <span>{isOrgAdmin ? "Open Admin Console" : "Open Portal"}</span>
                        </button>
                      </>
                    )
                  ) : selectedSource === "local" ? (
                    <button
                      type="button"
                      className="send-btn"
                      disabled={saving}
                      onClick={handleUseExistingLocalKey}
                    >
                      {saving ? "Activating…" : "Use local setup →"}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="send-btn"
                      disabled={saving}
                      onClick={handleSaveLocalProvider}
                    >
                      {saving ? "Saving…" : "Save key & start →"}
                    </button>
                  )}
                </div>
              </div>
            </>
          )}

          {onboarding.step === "provider" && hasExistingThreads && (
            <div className="onboarding-footer">
              <button type="button" className="onboarding-link-btn" onClick={onSkip}>
                Skip for now and view existing threads
              </button>
            </div>
          )}
          </div>
        </div>

        {/* Right editorial art panel: Plate 10 Draft PR to shipped */}
        <aside className="onboarding-art-panel" aria-hidden="true">
          <div className="onboarding-art-layer onboarding-art-fold-cool">
            <div className="onboarding-fold-left">
              <img src="/art/10_fold_cool.webp" alt="" decoding="async" />
            </div>
          </div>
          <div className="onboarding-art-layer onboarding-art-fold-warm">
            <div className="onboarding-fold-right">
              <img src="/art/10_fold_warm.webp" alt="" decoding="async" />
            </div>
          </div>
          <div className="onboarding-art-layer onboarding-art-svg">
            <svg viewBox="0 0 1200 600" preserveAspectRatio="xMidYMid slice" fill="none">
              <g stroke="currentColor" strokeWidth="1.2" strokeOpacity="0.82">
                <line x1="470" y1="0" x2="730" y2="600" strokeWidth="1.55" strokeOpacity="0.92" />
                <line x1="470" y1="0" x2="140" y2="600" strokeDasharray="6 5" strokeOpacity="0.62" />
                <line x1="730" y1="600" x2="1060" y2="0" strokeDasharray="6 5" strokeOpacity="0.62" />
                <line x1="556" y1="200" x2="0" y2="260" strokeDasharray="6 5" strokeOpacity="0.62" />
                <line x1="644" y1="400" x2="1200" y2="340" strokeDasharray="6 5" strokeOpacity="0.62" />
                <line x1="470" y1="0" x2="1200" y2="190" strokeDasharray="6 5" strokeOpacity="0.62" />
                <line x1="730" y1="600" x2="0" y2="410" strokeDasharray="6 5" strokeOpacity="0.62" />
                <path d="M 320 0 L 556 200 L 644 400 L 880 600" strokeWidth="1.2" strokeOpacity="0.72" />
                <path d="M 526 130 A 76 76 0 0 1 605 168" stroke="var(--accent-pine)" strokeWidth="1.35" />
                <path d="M 674 470 A 76 76 0 0 1 595 432" stroke="var(--accent-pine)" strokeWidth="1.35" />
                <circle cx="556" cy="200" r="4.5" fill="var(--accent-pine)" stroke="none" />
                <circle cx="644" cy="400" r="4.5" fill="var(--accent-pine)" stroke="none" />
              </g>
            </svg>
          </div>
          <div className="onboarding-art-caption">
            <button
              type="button"
              className="onboarding-art-link"
              onClick={() => openExternalUrl("https://oneai.company")}
              title="Open https://oneai.company"
            >
              ONE AI COMPANY ↗
            </button>
          </div>
        </aside>
      </div>
    </div>
  );
}
