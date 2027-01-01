# Coding CLI Setup Reference

Use a **Developer CLI Key** (`key_type="cli"`, minted at `https://ofch.oneai.company/admin` → **CLI Gateway → Mint key**) for developer machines.

Replace `https://ofch.oneai.company` with the customer's custom VPC URL if they run Enterprise self-hosted One AI Company Gateway.

> **Important scope note:** Consumer subscriptions (Claude Pro/Max, ChatGPT Plus/Pro) and the Antigravity Desktop IDE use vendor-managed OAuth backends and do not support custom API base URLs. One AI Company Gateway is for API-billed usage (Anthropic, OpenAI, Gemini API, Vertex AI, AWS Bedrock, or LiteLLM).

---

## 1. Claude Code

- **Target file:** `~/.claude/settings.json` (recommended, personal) or `.claude/settings.local.json` (single repo — verify `.gitignore` ignores it!). **Never** put keys into a repo's tracked `.claude/settings.json`.
- **Base URL:** `https://ofch.oneai.company` (**no `/v1` suffix** — Claude Code appends `/v1/messages` and `/v1/messages/count_tokens`; adding `/v1` causes HTTP 404).
- **Auth env var:** `ANTHROPIC_AUTH_TOKEN` (the gateway also accepts `ANTHROPIC_API_KEY`, but `ANTHROPIC_AUTH_TOKEN` avoids colliding with tools expecting a raw `sk-ant-*` key).
- **Precedence:** If set in both `~/.claude/settings.json` and the shell environment, `settings.json` wins.

### Safe Non-Destructive JSON Merge

Never overwrite `~/.claude/settings.json` blindly — preserve existing `permissions`, `hooks`, `plugins`, and `env` keys:

```bash
ONEAI_BASE_URL="https://ofch.oneai.company" \
ONEAI_GATEWAY_API_KEY="$ONEAI_GATEWAY_API_KEY" \
python3 - <<'PY'
import json, os, pathlib

p = pathlib.Path.home() / ".claude" / "settings.json"
p.parent.mkdir(parents=True, exist_ok=True)
data = json.loads(p.read_text(encoding="utf-8")) if p.exists() else {}
if not isinstance(data, dict):
    raise SystemExit(f"Unexpected JSON root in {p}")
env = data.setdefault("env", {})
if not isinstance(env, dict):
    raise SystemExit(f"Unexpected 'env' field in {p}")
env["ANTHROPIC_BASE_URL"] = os.environ["ONEAI_BASE_URL"].rstrip("/")
env["ANTHROPIC_AUTH_TOKEN"] = os.environ["ONEAI_GATEWAY_API_KEY"]
p.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
os.chmod(p, 0o600)
print(f"Updated {p} (ANTHROPIC_BASE_URL={env['ANTHROPIC_BASE_URL']})")
PY
```

### Verification & Gotchas
- Run `claude`, then type `/status` — confirm the API address displays `ofch.oneai.company`.
- Does **not** apply to the Claude Desktop app (Claude Desktop ignores `~/.claude/settings.json`).
- Optional Auto routing: users who want automatic Opus/Sonnet/Haiku selection can pass `--model claude-auto` (or set `"model": "claude-auto"` if they explicitly request it).

---

## 2. OpenAI Codex CLI

- **Target files:** `~/.codex/config.toml` (provider definition) + user's shell profile (`~/.zshrc`, `~/.bashrc`, or `~/.config/fish/config.fish`) for `ONEAI_API_KEY`.
- **Base URL:** `https://ofch.oneai.company/v1` (**must end in `/v1`**).
- **Wire protocol:** `wire_api = "responses"`, `supports_websockets = false` (skips WebSocket fallback latency).

### Critical Codex Gotchas
1. `model_provider = "oneai"` **must appear at the top level of `~/.codex/config.toml`**, above every `[table]` header. Placing it after `[profiles...]` or `[mcp_servers...]` attaches it to that table and Codex silently ignores it.
2. `model_provider` must live in `~/.codex/config.toml` (home folder). Codex rejects `model_provider` inside a project-local `.codex/config.toml`.
3. `env_key` takes the **environment variable name** (`"ONEAI_API_KEY"`), **not** the raw `oneai_gw_*` key!

### Required TOML Entries

```toml
model_provider = "oneai"

[model_providers.oneai]
name = "One AI Company Gateway"
base_url = "https://ofch.oneai.company/v1"
wire_api = "responses"
supports_websockets = false
env_key = "ONEAI_API_KEY"
```

### Safe Non-Destructive TOML Update

Read `~/.codex/config.toml` first. If `model_provider = ...` already exists at the top level, update it in place; otherwise prepend `model_provider = "oneai"` above the first `[section]`. If `[model_providers.oneai]` already exists, update its keys in place rather than creating a duplicate TOML table (duplicate tables cause a TOML parse error).

### Shell Profile Export

Ask the user before modifying their shell profile, then add or update:

```bash
# ~/.zshrc or ~/.bashrc
export ONEAI_API_KEY="oneai_gw_..."
```

For Fish (`~/.config/fish/config.fish`):

```fish
set -gx ONEAI_API_KEY "oneai_gw_..."
```

Remind the user to open a new terminal or `source ~/.zshrc` (or `~/.bashrc`) before running `codex`.

---

## 3. Antigravity CLI (`agy`)

- **Target files:** `~/.gemini/antigravity-cli/settings.json` + shell profile (`~/.zshrc` / `~/.bashrc`).
- **Base URL:** `https://ofch.oneai.company` (**no `/v1beta` suffix**).
- **Auth env var:** `GEMINI_API_KEY`.

### Critical Antigravity Gotchas
1. `~/.gemini/antigravity-cli/settings.json` **must** set `"modelProvider": "gemini"` — without this, `agy` ignores `GOOGLE_GEMINI_BASE_URL`. (For a one-off session without editing the file, users can run `agy --settings '{"modelProvider":"gemini"}'`).
2. **Check `GOOGLE_API_KEY`**: Google's GenAI SDK prioritizes `GOOGLE_API_KEY` over `GEMINI_API_KEY`. If `GOOGLE_API_KEY` is exported in the user's shell, unset it (`unset GOOGLE_API_KEY`) or requests will fail with HTTP 401.

### Safe Non-Destructive Settings Merge

```bash
python3 - <<'PY'
import json, pathlib

p = pathlib.Path.home() / ".gemini" / "antigravity-cli" / "settings.json"
p.parent.mkdir(parents=True, exist_ok=True)
data = json.loads(p.read_text(encoding="utf-8")) if p.exists() else {}
if not isinstance(data, dict):
    raise SystemExit(f"Unexpected JSON root in {p}")
data["modelProvider"] = "gemini"
p.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
print(f"Updated {p} (modelProvider=gemini)")
PY
```

### Shell Profile Exports

```bash
# ~/.zshrc or ~/.bashrc
export GOOGLE_GEMINI_BASE_URL="https://ofch.oneai.company"
export GEMINI_API_KEY="oneai_gw_..."
```

---

## 4. OpenAI-Compatible Editors & CLIs (Cursor, Cline, Roo Code, Aider)

The gateway exposes standard OpenAI-compatible endpoints (`POST /v1/chat/completions`, `POST /v1/responses`, `GET /v1/models`).

- **Base URL:** `https://ofch.oneai.company/v1`
- **API Key:** Developer CLI Key (`oneai_gw_...`)

### Tool-Specific Details
- **Cursor:** Settings → Models → Override OpenAI Base URL → `https://ofch.oneai.company/v1`, paste the `oneai_gw_*` key into the OpenAI API Key field, and enable the override.
- **Cline / Roo Code:** API Provider → `OpenAI Compatible` (or `Anthropic` with base URL `https://ofch.oneai.company` — no `/v1`), Base URL `https://ofch.oneai.company/v1`, API Key `oneai_gw_...`.
- **Aider:**
  ```bash
  export OPENAI_BASE_URL="https://ofch.oneai.company/v1"
  export OPENAI_API_KEY="oneai_gw_..."
  # Or for Claude models in Aider:
  export ANTHROPIC_BASE_URL="https://ofch.oneai.company"
  export ANTHROPIC_API_KEY="oneai_gw_..."
  ```

---

## 5. Rollback Cheat Sheet

- **Claude Code:** Remove `ANTHROPIC_BASE_URL` and `ANTHROPIC_AUTH_TOKEN` from `env` in `~/.claude/settings.json`.
- **Codex CLI:** Remove `model_provider = "oneai"` and `[model_providers.oneai]` from `~/.codex/config.toml`, and remove `export ONEAI_API_KEY=...` from the shell profile.
- **Antigravity CLI:** Remove `GOOGLE_GEMINI_BASE_URL` and `GEMINI_API_KEY` from the shell profile (and revert `"modelProvider"` in `~/.gemini/antigravity-cli/settings.json` if previously unset).
- **Revoking a key:** Delete/revoke it immediately in `https://ofch.oneai.company/admin` → **CLI Gateway → Issued Gateway Keys**.
