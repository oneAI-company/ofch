# Production App & Backend SDK Reference

Use an org-scoped **App Service Key** (`key_type="app"`, admin-minted at `https://ofch.oneai.company/admin` → **CLI Gateway → Mint key → App / Service Key**) for backend services, workers, Cloud Run, Lambda, and Kubernetes workloads.

Why `key_type="app"` matters: Developer CLI keys (`key_type="cli"`) are tied to a single human seat and enforce human-scale limits (5 concurrent requests, 60 RPM, 25k req/seat/mo). App Service Keys remove CLI concurrency/RPM limits and stay active even when individual engineers change teams.

---

## 1. Wire-Protocol Endpoint Matrix

Base URL defaults to `https://ofch.oneai.company` (replace with the customer's Enterprise VPC URL if self-hosted).

| Provider Family | Supported Gateway Endpoints | SDK Base URL | Accepted Auth Headers |
|---|---|---|---|
| **Anthropic** (Direct or Bedrock IAM) | `POST /v1/messages` (sync + SSE), `POST /v1/messages/count_tokens` | `https://ofch.oneai.company` (**no `/v1`**) | `Authorization: Bearer oneai_gw_...` or `x-api-key: oneai_gw_...` |
| **OpenAI** | `POST /v1/responses` (sync + SSE), `POST /v1/chat/completions` (sync + SSE), `GET /v1/models` | `https://ofch.oneai.company/v1` (**with `/v1`**) | `Authorization: Bearer oneai_gw_...` |
| **Google Gemini / Vertex AI** | `POST /v1beta/models/{model}:generateContent`, `:streamGenerateContent` (plus `/v1/models/...`) | `https://ofch.oneai.company` (**no `/v1beta`**) | `x-goog-api-key: oneai_gw_...`, `Authorization: Bearer oneai_gw_...`, or `?key=...` |

### Helpful Optional Headers
- `X-OneAI-Client: <service-name>` — Tags requests in Org Analytics (e.g., `billing-extractor`, `support-chat`) so spend and savings are visible per service.
- `X-OneAI-Session-ID: <conversation-id>` — Optional explicit session grouping for multi-turn prompt-cache and effort tracking when the client does not send a native session/cache key.

### Endpoints NOT Proxied (Keep Direct)
Keep a direct provider client for endpoints outside LLM generation so they never fail with HTTP 404:
- **OpenAI:** embeddings (`/v1/embeddings`), images (`/v1/images/*`), audio/TTS/Whisper (`/v1/audio/*`), moderations, files, batches.
- **Anthropic:** message batches (`/v1/messages/batches`), files API (`/v1/files`).

### Zero Data Retention
- OpenAI calls routed through the gateway automatically enforce `store: false`.
- Prompts, attachments, and responses are never stored or logged — only operational metadata (model ID, token counts, cost, estimated savings, timestamp).

---

## 2. Google GenAI SDK & Vertex AI Migration

The Gateway authenticates to the customer's GCP Vertex AI project (via keyless WIF or SA JSON in Billing & Vault) or Gemini AI Studio key **server-side**. Your application containers need **zero** static GCP service-account keys.

### Critical Migration Gotchas
1. **Disable client-side Vertex mode:** Remove `vertexai=True` from `genai.Client(...)` and set `GOOGLE_GENAI_USE_VERTEXAI=FALSE`. Leaving Vertex mode enabled makes the SDK send Vertex project URLs to the Gateway, causing **HTTP 405**.
2. **Avoid `GOOGLE_API_KEY` collision:** If both `GOOGLE_API_KEY` and `GEMINI_API_KEY` are set in the environment, `google-genai` sends `GOOGLE_API_KEY` first → **HTTP 401**. Unset `GOOGLE_API_KEY` or pass `api_key=os.environ["ONEAI_GATEWAY_API_KEY"]` explicitly.

### Env-Only Setup (Python / TypeScript)

```bash
GOOGLE_GENAI_USE_VERTEXAI=FALSE
GOOGLE_GEMINI_BASE_URL=https://ofch.oneai.company
GEMINI_API_KEY=oneai_gw_...
```

### Python (`google-genai`) with `X-OneAI-Client` & Direct Fallback

```python
import logging
import os
from google import genai
from google.genai import errors as genai_errors
from google.genai import types

logger = logging.getLogger(__name__)

gw_client = genai.Client(
    vertexai=False,  # Defense-in-depth even if GOOGLE_GENAI_USE_VERTEXAI is set elsewhere
    api_key=os.environ["ONEAI_GATEWAY_API_KEY"],
    http_options=types.HttpOptions(
        base_url=os.environ.get("ONEAI_GATEWAY_BASE_URL", "https://ofch.oneai.company"),
        headers={"X-OneAI-Client": "my-service"},
    ),
)

# Optional direct Vertex AI fallback (uses ADC / Cloud Run service account)
direct_client = genai.Client(
    vertexai=True,
    project=os.environ["GOOGLE_CLOUD_PROJECT"],
    location=os.environ.get("GOOGLE_CLOUD_LOCATION", "global"),
)


def generate_with_fallback(
    model: str, contents, config=None, *, fallback_model: str = "gemini-3.8-flash"
):
    try:
        return gw_client.models.generate_content(
            model=model, contents=contents, config=config
        )
    except genai_errors.APIError as err:
        # Preserve fail-closed auth/billing/spend-cap decisions (401/402/403/429).
        # Fall back directly only on gateway 5xx / transient failures.
        if getattr(err, "code", 0) in (401, 402, 403, 429):
            raise
        logger.warning("One AI Company Gateway 5xx (%s); falling back to direct Vertex AI", err)
    except Exception as err:
        logger.warning("One AI Company Gateway unreachable (%s); falling back to direct Vertex AI", err)
    # Map Gateway virtual Auto aliases (e.g., gemini-auto) back to a concrete model for direct Vertex AI
    direct_model = fallback_model if model.endswith("-auto") else model
    return direct_client.models.generate_content(
        model=direct_model, contents=contents, config=config
    )
```

### TypeScript (`@google/genai`)

```ts
import { GoogleGenAI } from "@google/genai";

const ai = new GoogleGenAI({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  httpOptions: {
    baseUrl: process.env.ONEAI_GATEWAY_BASE_URL || "https://ofch.oneai.company",
    headers: { "X-OneAI-Client": "my-ts-service" },
  },
});

const resp = await ai.models.generateContent({
  model: "gemini-3.8-flash",
  contents: "Summarize the invoice fields as JSON.",
});
```

---

## 3. Google ADK (`google-adk`)

Google ADK uses `google-genai` under the hood, so **zero agent code changes** are required. Put this in the service's `.env` (gitignored) or Cloud Run environment:

```bash
GOOGLE_GENAI_USE_VERTEXAI=FALSE
GOOGLE_GEMINI_BASE_URL=https://ofch.oneai.company
GEMINI_API_KEY=oneai_gw_...
```

Make sure `GOOGLE_API_KEY` is unset. Your existing `LlmAgent(model="gemini-3.8-flash", ...)` (or `gemini-4-neon`, `gemini-auto`) routes through the Gateway and into your Vertex AI WIF project automatically.

---

## 4. Anthropic SDK (Python & TypeScript)

Works with both direct Anthropic API keys and **AWS Bedrock IAM OIDC** configured in Billing & Vault.

- **Base URL:** `https://ofch.oneai.company` (**never** append `/v1` — the SDK adds `/v1/messages`).

### Env-Only Setup

```bash
ANTHROPIC_BASE_URL=https://ofch.oneai.company
ANTHROPIC_AUTH_TOKEN=oneai_gw_...
```

### Python (`anthropic`) with Attribution & Fallback

```python
import logging
import os
import anthropic

logger = logging.getLogger(__name__)

gw_client = anthropic.Anthropic(
    api_key=os.environ["ONEAI_GATEWAY_API_KEY"],
    base_url=os.environ.get("ONEAI_GATEWAY_BASE_URL", "https://ofch.oneai.company"),
    default_headers={"X-OneAI-Client": "my-backend-service"},
)

# Optional direct fallback (only if ANTHROPIC_DIRECT_API_KEY is available)
direct_client = (
    anthropic.Anthropic(api_key=os.environ["ANTHROPIC_DIRECT_API_KEY"])
    if os.environ.get("ANTHROPIC_DIRECT_API_KEY")
    else None
)


def create_message(**kwargs):
    try:
        return gw_client.messages.create(**kwargs)
    except (anthropic.APIConnectionError, anthropic.APITimeoutError, anthropic.InternalServerError) as err:
        if direct_client is None:
            raise
        logger.warning("One AI Company Gateway unavailable (%s); falling back to direct Anthropic", err)
        return direct_client.messages.create(**kwargs)
```

### TypeScript (`@anthropic-ai/sdk`)

```ts
import Anthropic from "@anthropic-ai/sdk";

const client = new Anthropic({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  baseURL: process.env.ONEAI_GATEWAY_BASE_URL || "https://ofch.oneai.company",
  defaultHeaders: { "X-OneAI-Client": "my-ts-service" },
});
```

---

## 5. OpenAI SDK (Python & TypeScript)

- **Base URL:** `https://ofch.oneai.company/v1` (**must** end in `/v1`).
- Supports both **Responses API** (`client.responses.create`) and **Chat Completions** (`client.chat.completions.create`), plus streaming (`stream=True`).

### Env-Only Setup

```bash
OPENAI_BASE_URL=https://ofch.oneai.company/v1
OPENAI_API_KEY=oneai_gw_...
```

### Python (`openai`) with Attribution & Fallback

```python
import logging
import os
import openai
from openai import OpenAI

logger = logging.getLogger(__name__)

gw_client = OpenAI(
    api_key=os.environ["ONEAI_GATEWAY_API_KEY"],
    base_url=os.environ.get("ONEAI_GATEWAY_OPENAI_BASE_URL", "https://ofch.oneai.company/v1"),
    default_headers={"X-OneAI-Client": "my-backend-service"},
)

direct_client = (
    OpenAI(api_key=os.environ["OPENAI_DIRECT_API_KEY"])
    if os.environ.get("OPENAI_DIRECT_API_KEY")
    else None
)


def respond(**kwargs):
    try:
        return gw_client.responses.create(**kwargs)
    except (openai.APIConnectionError, openai.APITimeoutError, openai.InternalServerError) as err:
        if direct_client is None:
            raise
        logger.warning("One AI Company Gateway unavailable (%s); falling back to direct OpenAI", err)
        return direct_client.responses.create(**kwargs)
```

### TypeScript (`openai`)

```ts
import OpenAI from "openai";

const client = new OpenAI({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  baseURL: process.env.ONEAI_GATEWAY_OPENAI_BASE_URL || "https://ofch.oneai.company/v1",
  defaultHeaders: { "X-OneAI-Client": "my-ts-service" },
});
```

---

## 6. Agent & App Frameworks

### LangChain (Python)
- **OpenAI:** `ChatOpenAI(model="gpt-5.4", api_key=os.environ["ONEAI_GATEWAY_API_KEY"], base_url="https://ofch.oneai.company/v1", default_headers={"X-OneAI-Client": "my-app"})`
- **Anthropic:** `ChatAnthropic(model="claude-sonnet-5-6", api_key=os.environ["ONEAI_GATEWAY_API_KEY"], base_url="https://ofch.oneai.company", default_headers={"X-OneAI-Client": "my-app"})`
- **Google GenAI:** set `GOOGLE_GENAI_USE_VERTEXAI=FALSE`, `GOOGLE_GEMINI_BASE_URL=https://ofch.oneai.company`, `GEMINI_API_KEY=oneai_gw_...` and instantiate `ChatGoogleGenerativeAI(model="gemini-3.8-flash")` normally.

### Vercel AI SDK (TypeScript)
```ts
import { createOpenAI } from "@ai-sdk/openai";
import { createAnthropic } from "@ai-sdk/anthropic";
import { createGoogleGenerativeAI } from "@ai-sdk/google";

const openai = createOpenAI({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  baseURL: "https://ofch.oneai.company/v1",
  headers: { "X-OneAI-Client": "my-next-app" },
});

const anthropic = createAnthropic({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  baseURL: "https://ofch.oneai.company/v1", // Note: @ai-sdk/anthropic appends /messages directly to baseURL!
  headers: { "X-OneAI-Client": "my-next-app" },
});

const google = createGoogleGenerativeAI({
  apiKey: process.env.ONEAI_GATEWAY_API_KEY!,
  baseURL: "https://ofch.oneai.company/v1beta", // Note: @ai-sdk/google appends /models/... directly to baseURL!
  headers: { "X-OneAI-Client": "my-next-app" },
});
```

> **Vercel AI SDK baseURL gotcha:** Unlike the official Anthropic and Google GenAI SDKs (which automatically prepend `/v1` and `/v1beta`), `@ai-sdk/anthropic` appends `/messages` directly and `@ai-sdk/google` appends `/models/{model}:generateContent` directly — so in Vercel AI SDK specifically, include `/v1` for `@ai-sdk/anthropic` and `/v1beta` for `@ai-sdk/google`. Verify with a live smoke call after wiring!

### PydanticAI (Python)
- **OpenAI:** `OpenAIProvider(base_url="https://ofch.oneai.company/v1", api_key=os.environ["ONEAI_GATEWAY_API_KEY"])`
- **Anthropic:** `AnthropicProvider(anthropic_client=anthropic.AsyncAnthropic(api_key=os.environ["ONEAI_GATEWAY_API_KEY"], base_url="https://ofch.oneai.company", default_headers={"X-OneAI-Client": "my-app"}))`
- **Google GenAI:** set `GOOGLE_GENAI_USE_VERTEXAI=FALSE`, `GOOGLE_GEMINI_BASE_URL=https://ofch.oneai.company`, `GEMINI_API_KEY=oneai_gw_...` and use `GoogleModel("gemini-3.8-flash")`.

---

## 7. Optional Virtual Auto Models

When customers opt into automatic frontier-vs-routine model routing, One AI Company Gateway supports three same-provider virtual aliases:

| Virtual Alias | Must Be Called On Endpoint | Behavior |
|---|---|---|
| `claude-auto` | Anthropic (`/v1/messages`) | Routes routine turns to smaller Claude models and complex turns to frontier Claude. |
| `gemini-auto` | Gemini / Vertex (`/v1beta/models/...`) | Routes routine turns to smaller Gemini models and complex turns to frontier Gemini. |
| `openai-auto` | OpenAI (`/v1/responses`, `/v1/chat/completions`) | Routes routine turns to smaller OpenAI models and complex turns to frontier OpenAI. |

- Sending an Auto alias to a mismatched endpoint (e.g., `claude-auto` on `/v1/responses`) fails closed with **HTTP 403**.
- Every response served via an Auto alias includes the response header `X-OneAI-Resolved-Model: <concrete-model-id>` so apps and logs can record the exact backing model used.
- Org `allowed_models` policy is respected (fail-closed if every backing candidate is blocked).
- **Direct fallback caveat:** Direct providers (Anthropic, OpenAI, Vertex AI) do not recognize virtual `*-auto` aliases. Whenever combining an Auto alias with a direct-provider fallback, map the alias back to a concrete model (e.g. `claude-sonnet-5-6`, `gemini-3.8-flash`, `gpt-5.4`) on the direct fallback call.
