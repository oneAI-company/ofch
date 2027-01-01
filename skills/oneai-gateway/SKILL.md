---
name: oneai-gateway
description: >
  Set up, migrate, and verify One AI Company Gateway for coding CLIs (Claude Code, OpenAI Codex CLI,
  Antigravity CLI / agy, Cursor, Cline, Aider) or production AI applications and backend SDKs
  (Google GenAI / Vertex AI, Google ADK, Anthropic SDK, OpenAI SDK, LangChain, Vercel AI SDK,
  PydanticAI, LiteLLM). Use whenever the user wants to connect, configure, wire up, migrate, or
  troubleshoot One AI Company Gateway (https://ofch.oneai.company), configure a CLI or App Service
  gateway key (oneai_gw_*), set up keyless GCP Vertex AI WIF or AWS Bedrock IAM OIDC for the
  gateway, enable Auto routing (claude-auto / gemini-auto / openai-auto), add direct-provider
  fallback, or verify their gateway connection.
---

# One AI Company Gateway Setup

Wire a developer's coding CLI or a production application repository to **One AI Company Gateway** and verify the connection end to end.

One AI Company Gateway (`https://ofch.oneai.company`, or a customer's self-hosted Enterprise VPC URL) is a drop-in, wire-compatible BYOK LLM proxy with 0% token markup, zero prompt retention, automatic thinking-effort and prompt-cache optimization, and 4-way fail-closed spend caps. Customers keep their own provider billing (Anthropic, OpenAI, Google Gemini, Vertex AI, AWS Bedrock, or LiteLLM) and their existing CLI or SDK.

## Bundled Resources

Read only the reference files needed for the user's setup path:

- `references/cli-setup.md` — Exact config paths, safe merge rules, and gotchas for Claude Code, Codex CLI, Antigravity CLI (`agy`), Cursor, Cline, and Aider.
- `references/app-sdks.md` — Drop-in setup, migration rules, direct-provider fallback wrappers, and Auto model aliases for Google GenAI / Vertex AI, Google ADK, Anthropic SDK, OpenAI SDK, LangChain, Vercel AI SDK, and PydanticAI.
- `references/cloud-federation.md` — Optional provider onboarding for Billing & Vault: keyless GCP Vertex AI Workload Identity Federation (WIF), GCP Service Account fallback, keyless AWS Bedrock IAM OIDC, direct API keys, and LiteLLM upstream.
- `scripts/verify_gateway.py` — Zero-dependency Python 3 verifier for gateway reachability, `$0` auth/model checks, optional live smoke tests, and HTTP 401/402/403/404/405/429 diagnosis.

---

## Step 1: Detect Context Before Asking Questions

Inspect the environment first so you only ask the user for what is actually missing:

1. **Application repo scan** (in the current workspace):
   - Check for `pyproject.toml`, `requirements.txt`, `package.json`, `go.mod`, `Cargo.toml`, `.env*`, and `.gitignore`.
   - Search for existing LLM SDK usage (`google.genai`, `google.adk`, `vertexai`, `anthropic`, `@anthropic-ai/sdk`, `openai`, `langchain`, `@ai-sdk/`, `pydantic_ai`, `litellm`) and env vars (`ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `GOOGLE_GEMINI_BASE_URL`, `GOOGLE_GENAI_USE_VERTEXAI`, `GOOGLE_API_KEY`, `GEMINI_API_KEY`).
2. **Installed coding CLIs** (only if setting up developer tools or if the user hasn't specified CLI vs. App):
   - Check which of `claude`, `codex`, `agy` are installed (`command -v claude codex agy`) and whether `~/.claude/settings.json`, `~/.codex/config.toml`, or `~/.gemini/antigravity-cli/settings.json` already exist.
3. **Determine setup mode**:
   - **Coding CLI setup** (`key_type="cli"`): Claude Code, Codex CLI, Antigravity CLI, Cursor, Cline, or Aider on a developer machine.
   - **Production App / SDK setup** (`key_type="app"`): backend service, worker, API, or agent framework inside a codebase.
   - **Both**: handle them cleanly with separate keys (never reuse a Developer CLI key in a production backend).

If the user's request and repo clearly identify the mode (for example, "wire this FastAPI app to One AI Company Gateway" or "connect my Claude Code to One AI Company Gateway"), proceed directly. If ambiguous, ask one brief clarifying question.

---

## Step 2: Confirm Prerequisites & Key Hygiene

Before editing files, verify three things with the user (skip any already answered in their prompt):

1. **Gateway base URL**: default is `https://ofch.oneai.company`. Ask only if they mention Enterprise / self-hosted VPC deployment.
2. **Upstream provider in Billing & Vault**: confirm they have connected at least one provider (Vertex AI WIF, AWS Bedrock IAM OIDC, Anthropic, OpenAI, Gemini API, or LiteLLM) at `<base_url>/admin` → **Billing & Vault**.
   - If they haven't connected **GCP Vertex AI** or **AWS Bedrock** yet and want you to set up keyless federation via `gcloud` or `aws` CLI, read `references/cloud-federation.md`. Always display the exact IAM commands and get explicit confirmation before running cloud mutations.
3. **Scoped Gateway key (`oneai_gw_*`)** — make sure the key type matches the workload:
   - **Developer CLI Key (`key_type="cli"`)**: tied to one human seat, enforced at 5 max concurrent requests, 60 RPM, and 25,000 req/seat/mo. Minted in **CLI Gateway → Mint key**.
   - **App Service Key (`key_type="app"`)**: org-scoped, admin-minted, high concurrency, never tied to an employee seat. Required for backend apps and services so production traffic never hits CLI concurrency/RPM limits. Minted in **CLI Gateway → Mint key** with Key Type = **App / Service Key**.
   - If the user has not minted a key yet, guide them to `<base_url>/admin` → **CLI Gateway → Mint key**, explain that the key is shown once (SHA-256 hashed server-side), and either pause for the key or wire everything using a placeholder env var (`ONEAI_GATEWAY_API_KEY` / `ONEAI_API_KEY` / etc.) so they can drop the key into their local `.env` or shell profile afterward.

### Non-Negotiable Secret Hygiene

- **Never commit a `oneai_gw_*` key into Git.** Do not write real keys into tracked `.env`, source code, or a repo's shared `.claude/settings.json`. Use `~/.claude/settings.json` (or gitignored `.claude/settings.local.json`) for Claude Code, `~/.zshrc` / `~/.bashrc` for shell env vars, and gitignored `.env` / secret managers for apps (put only placeholders in `.env.example`).
- **Never echo or log the full raw key.** In summaries and terminal output, mask to prefix only (e.g., `oneai_gw_a1b2...`).
- **Pass keys via environment variables, never CLI flags**, so they do not leak into shell history or `ps` output.

---

## Step 3A: Configure Coding CLIs

Read `references/cli-setup.md` for exact file formats, non-destructive merge snippets, and tool-specific gotchas before editing any user config.

Quick reference of base URLs (trailing `/v1` matters):

| Tool | Config File | Base URL | Key Variable |
|---|---|---|---|
| **Claude Code** | `~/.claude/settings.json` (or gitignored `.claude/settings.local.json`) | `https://ofch.oneai.company` (**no `/v1`**) | `ANTHROPIC_AUTH_TOKEN` |
| **Codex CLI** | `~/.codex/config.toml` + shell profile | `https://ofch.oneai.company/v1` (**with `/v1`**) | `ONEAI_API_KEY` (referenced by `env_key`) |
| **Antigravity CLI (`agy`)** | `~/.gemini/antigravity-cli/settings.json` + shell profile | `https://ofch.oneai.company` (**no `/v1beta`**) | `GEMINI_API_KEY` (unset `GOOGLE_API_KEY`) |
| **Cursor / Cline / Aider** | Tool's OpenAI-compatible provider settings | `https://ofch.oneai.company/v1` (**with `/v1`**) | `OPENAI_API_KEY` / tool key field |

Key safety habits when editing CLI configs:
- Always read the existing file first and merge into it without overwriting unrelated keys, hooks, permissions, or MCP servers.
- In `~/.codex/config.toml`, `model_provider = "oneai"` **must** be a top-level key placed *above* any `[table]` header, and `env_key` holds the *variable name* (`"ONEAI_API_KEY"`), never the key itself.
- In `~/.gemini/antigravity-cli/settings.json`, `"modelProvider": "gemini"` is mandatory; without it, `agy` ignores `GOOGLE_GEMINI_BASE_URL`.
- Confirm before appending exports to `~/.zshrc` / `~/.bashrc` / `~/.config/fish/config.fish`, and update existing matching `export` lines in place rather than duplicating them.

---

## Step 3B: Configure Production Apps & Backend SDKs

Read `references/app-sdks.md` for language/framework idioms (Python, TypeScript, Google GenAI, Vertex AI, Google ADK, Anthropic, OpenAI, LangChain, Vercel AI SDK, PydanticAI) and resilient fallback patterns.

Quick reference of SDK base URLs:

| SDK / Framework | Base URL | Auth Env Var / Parameter | Critical Gotcha |
|---|---|---|---|
| **Google GenAI / Vertex AI** | `https://ofch.oneai.company` (**no `/v1beta`**) | `GEMINI_API_KEY` or `api_key=...` | Remove `vertexai=True`, set `GOOGLE_GENAI_USE_VERTEXAI=FALSE`, and unset `GOOGLE_API_KEY` (otherwise HTTP 405 or 401). |
| **Google ADK** | `https://ofch.oneai.company` (**no `/v1beta`**) | `GEMINI_API_KEY` in `.env` | Set `GOOGLE_GENAI_USE_VERTEXAI=FALSE` + `GOOGLE_GEMINI_BASE_URL`; zero agent code changes needed. |
| **Anthropic SDK (Py / TS)** | `https://ofch.oneai.company` (**no `/v1`**) | `ANTHROPIC_AUTH_TOKEN` (or `ANTHROPIC_API_KEY` / `api_key`) | Adding `/v1` causes HTTP 404. Keep message batches and file uploads on a direct client. |
| **OpenAI SDK (Py / TS)** | `https://ofch.oneai.company/v1` (**with `/v1`**) | `OPENAI_API_KEY` / `api_key` | Supports `/v1/responses`, `/v1/chat/completions`, `/v1/models`. Keep embeddings, images, and audio on a direct client. |

When migrating an existing codebase:
1. **Minimize diff surface**: if the repo already reads standard SDK env vars (`ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `GOOGLE_GEMINI_BASE_URL`), prefer env-driven configuration plus `X-OneAI-Client` attribution over rewriting every call site.
2. **Add service attribution**: pass `X-OneAI-Client: <service-name>` (e.g., `checkout-api`, `support-bot`) via `http_options.headers` / `default_headers` so spend and savings are segmented per service in Analytics.
3. **Preserve unsupported endpoints**: check the codebase for embeddings, image generation, audio/TTS, file uploads, or Anthropic message batches. Keep those calls pointed at the direct provider client so routing them through the gateway does not cause HTTP 404s.
4. **Add direct-provider fallback (recommended for production apps)**: offer a thin wrapper that falls back to the direct provider client on transport/timeout/5xx errors so the gateway is never a single point of failure. By default, **do not** silently swallow HTTP 401, 402, 403, or 429 budget-cap responses — those indicate broken auth, billing, or intentional spend-cap protection. (Only fall open on 429 if the user explicitly asks to bypass spend caps.)
5. **Offer Virtual Auto Models (optional)**: explain that the gateway supports provider-matched virtual aliases — `claude-auto` (Anthropic), `gemini-auto` (Gemini/Vertex), and `openai-auto` (OpenAI) — which route routine turns to a smaller same-provider model and return `X-OneAI-Resolved-Model`. Only switch model names if the user opts in, and never mix an alias with a different provider endpoint.
6. **Ensure `.env` is gitignored** and add placeholder keys to `.env.example` (or the project's config template) with clear comments.

---

## Step 4: Verify Live

Run the bundled verification script (`scripts/verify_gateway.py` located alongside this `SKILL.md`) using only stdlib Python 3. Always pass the key through an environment variable, never as a command-line argument.

### 1. Zero-Cost Verification (Always Run When Key Is Available)

Checks TLS reachability (`GET /health`), key authentication, active subscription entitlement, and allowed models (`GET /v1/models`) at **$0 token cost**:

```bash
ONEAI_GATEWAY_API_KEY="$ONEAI_GATEWAY_API_KEY" \
  python3 "<path-to-this-skill>/scripts/verify_gateway.py" \
  --base-url "https://ofch.oneai.company" \
  --check all
```

### 2. Optional Tiny Live Smoke Test (Ask Before Spending Provider Tokens)

If the user wants end-to-end verification against their upstream provider vault (Anthropic, OpenAI, Gemini/Vertex, or Bedrock), run a 1-word smoke test (~10–30 tokens billed directly by their provider):

```bash
ONEAI_GATEWAY_API_KEY="$ONEAI_GATEWAY_API_KEY" \
  python3 "<path-to-this-skill>/scripts/verify_gateway.py" \
  --base-url "https://ofch.oneai.company" \
  --smoke anthropic --model claude-haiku-5-5
# Or: --smoke openai --model gpt-5-mini
# Or: --smoke gemini --model gemini-3.8-flash
```

For **Claude Code**, also remind the user they can launch `claude` and run `/status` to confirm the API base URL displays `ofch.oneai.company`.
For **apps**, run the repository's existing unit tests or typecheck (e.g., `pytest`, `npm test`, `tsc --noEmit`) to confirm no regressions were introduced.

### Fast Error Diagnosis

| HTTP Status | Root Cause | Fix |
|---|---|---|
| `401` | Missing, mistyped, or revoked `oneai_gw_*` key — or `GOOGLE_API_KEY` overriding `GEMINI_API_KEY` in Google GenAI SDK | Check the key prefix, ensure `GOOGLE_API_KEY` is unset for Gemini/ADK, or mint a new key in `<base_url>/admin`. |
| `402` | Workspace has no active Developer Seat or App Gateway subscription | Activate a plan in `<base_url>/admin` → **Billing & Vault**. |
| `403` | Model not in org `allowed_models`, key client-scope mismatch, or Auto alias sent to wrong provider endpoint | Save provider settings in **Billing & Vault** (enables supported models), check the key's Client/Provider Scope, or match `claude-auto`/`gemini-auto`/`openai-auto` to its provider endpoint. |
| `404` | Trailing `/v1` on Anthropic base URL, trailing `/v1beta` on Gemini base URL, or calling an unsupported endpoint (embeddings, audio, images, batches, files) | Strip `/v1` for Anthropic and `/v1beta` for Gemini; route unsupported endpoints directly to the provider. |
| `405` | Google GenAI SDK still running in Vertex AI mode (`vertexai=True` or `GOOGLE_GENAI_USE_VERTEXAI=TRUE`) | Remove `vertexai=True` and set `GOOGLE_GENAI_USE_VERTEXAI=FALSE` — the Gateway handles Vertex AI auth server-side. |
| `429` | Either (a) daily/monthly USD spend cap reached, or (b) Developer CLI key hit 5 concurrent / 60 RPM / 25k monthly limit | Check response body: raise budget in **Billing & Vault**, or switch backend services from a CLI key to an **App Service Key** (`key_type="app"`). |
| `502` | Upstream provider credential in Billing & Vault failed or provider returned an error | Test the provider connection in `<base_url>/admin` → **Billing & Vault** (check WIF/OIDC role, region, or API key). |

---

## Step 5: Report & Rollback Instructions

Finish with a concise summary containing:
1. **What was configured**: exact file paths modified/created (with all keys masked to prefix only).
2. **Verification status**: result of `verify_gateway.py` (health, models count / Auto aliases visible, optional smoke test status and `X-OneAI-Resolved-Model` if returned) and any repo tests run.
3. **Where to monitor**: `<base_url>/admin` shows live spend, estimated gateway savings, and cache telemetry (Zero Prompt Retention — prompts and outputs are never logged).
4. **How to roll back**: the exact one-step revert (e.g., remove the two env entries from `~/.claude/settings.json`, unset `OPENAI_BASE_URL` / `GOOGLE_GEMINI_BASE_URL`, or revert the single client wrapper in Git).
