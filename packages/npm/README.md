# OFCH (`@oneai-company/ofch`)

Native CLI for [One AI Company](https://oneai.company)'s **One Fucking Cheap Harness (OFCH)** ([oneai.company/harness](https://oneai.company/harness)) and [One AI Company Gateway](https://oneai.company/gateway).

Cut AI coding API bills by **48–64% on Claude** and **79% on Gemini**, and cut production AI app API bills by **27–58%** (`12–52%` faster median responses) with **Pure BYOK**, **0% token markup**, and **Zero Prompt Retention**.

## Quickstart

```bash
npx @oneai-company/ofch --help
npm i -g @oneai-company/ofch
ofch login
ofch "fix the failing unit tests"
```

## Supported Providers & Tools

- **BYOK Providers (0% token markup):** Anthropic API, OpenAI API, Google Vertex AI (keyless WIF), Gemini API, AWS Bedrock (keyless IAM OIDC), and upstream LiteLLM.
- **Native OFCH Clients (MIT):** macOS Desktop app (`.dmg`), 2.8 MB native Rust CLI (`ofch`), and Mobile companion.
- **Drop-In Gateway for Coding CLIs:** Claude Code, OpenAI Codex CLI, Antigravity CLI, Cursor, Cline, and Aider.
- **Drop-In Gateway for Production AI Apps:** Google ADK, Vertex AI / GenAI, Anthropic SDK, OpenAI SDK, AWS Bedrock, LangChain, Vercel AI SDK, PydanticAI, and LiteLLM.
- **API-Billed Accounts Only:** Built for usage-based API billing; does not work with flat-rate consumer OAuth plans (Claude Pro/Max or ChatGPT Plus/Pro).

## Transparent Pricing (0% Token Markup)

Full breakdown and FAQ at [oneai.company/pricing](https://oneai.company/pricing):

- **One AI Company Gateway (Production App Plans, no seats required):** Starter **$49/mo** (25,000 reqs/mo), Pro **$149/mo** (100,000 reqs/mo), Scale **$499/mo** (500,000 reqs/mo).
- **OFCH Harness (Developer Seat Plans, includes 25,000 App Gateway reqs/mo):** **$69.99/seat/mo** (1–4 seats), **$61.99/seat/mo** (5–24 seats), **$56.99/seat/mo** (25–99 seats), **$49.99/seat/mo** (100+ seats), plus Custom Enterprise (SSO, private VPC).

## Links

- **Gateway:** [oneai.company/gateway](https://oneai.company/gateway)
- **Pricing & FAQ:** [oneai.company/pricing](https://oneai.company/pricing)
- **Harness Overview:** [oneai.company/harness](https://oneai.company/harness)
- **Public Benchmarks:** [oneai.company/benchmark](https://oneai.company/benchmark)
- **Integration Guides:** [oneai.company/guides](https://oneai.company/guides) (including [Claude Code](https://oneai.company/guides/claude-code))
- **Source & Releases:** [github.com/oneAI-company/ofch](https://github.com/oneAI-company/ofch)

## Platform & Update Notes

This package starts the native CLI. Windows, Alpine, and Linux systems older than about 2022 get a simple version without the sandbox, skills, MCP and undo. In a terminal, it asks before every command.

At most once an hour, it asks `oneai.company` whether a newer version exists and prints the update command. It sends nothing but its own version, and stays quiet in scripts, CI and `--json` mode. Turn it off with `OFCH_NO_UPDATE_CHECK=1`.

On Linux, the native CLI contains [Bubblewrap](https://github.com/containers/bubblewrap) (LGPL). See the [third-party notices](https://github.com/oneAI-company/ofch/blob/main/THIRD_PARTY_NOTICES.md).
