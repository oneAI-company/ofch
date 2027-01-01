<div align="center">

# OFCH (`ofch`)

**Cut AI coding API bills by 48–64% on Claude and 79% on Gemini, and cut production AI app API bills by 27–58%.**<br/>
Open-source MIT clients (macOS Desktop, 2.8 MB Rust CLI, and Mobile) plus [One AI Company Gateway](https://oneai.company/gateway) (**Pure BYOK · 0% Token Markup · Zero Prompt Retention**).

<p>
  <a href="https://github.com/oneAI-company/ofch/releases/latest">
    <img src="https://img.shields.io/github/v/release/oneAI-company/ofch?style=flat-square&color=154236&label=release" alt="Latest Release" />
  </a>
  <a href="https://oneai.company/pricing">
    <img src="https://img.shields.io/badge/Pricing-0%25%20Token%20Markup%20(Pure%20BYOK)-154236?style=flat-square" alt="Pricing 0% Token Markup Pure BYOK" />
  </a>
  <a href="https://oneai.company/gateway">
    <img src="https://img.shields.io/badge/Gateway-27--58%25%20Lower%20App%20Bills-154236?style=flat-square" alt="One AI Company Gateway 27-58% Lower App Bills" />
  </a>
  <a href="https://oneai.company/benchmark">
    <img src="https://img.shields.io/badge/Benchmarks-48--64%25%20Claude%20%7C%2079%25%20Gemini-154236?style=flat-square" alt="Coding Benchmarks 48-64% Claude and 79% Gemini" />
  </a>
  <a href="#install">
    <img src="https://img.shields.io/badge/macOS-Notarized%20DMG-141917?style=flat-square&logo=apple&logoColor=white" alt="macOS Notarized DMG" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/clients-MIT-4f5b56?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <a href="https://github.com/oneAI-company/ofch/releases/latest/download/OFCH-aarch64.dmg"><strong>Download macOS App (.dmg)</strong></a>
  &nbsp;·&nbsp;
  <a href="#install"><strong>Install Rust CLI</strong></a>
  &nbsp;·&nbsp;
  <a href="https://oneai.company/gateway"><strong>One AI Company Gateway</strong></a>
  &nbsp;·&nbsp;
  <a href="https://oneai.company/pricing"><strong>Pricing</strong></a>
  &nbsp;·&nbsp;
  <a href="https://oneai.company/benchmark"><strong>Benchmarks</strong></a>
  &nbsp;·&nbsp;
  <a href="https://ofch.oneai.company"><strong>Cloud Console</strong></a>
</p>

<br/>

<img src="docs/screenshots/desktop-workbench.webp" alt="OFCH macOS Desktop Workbench with isolated Git worktrees, live per-turn cost savings, and rendered Mermaid architecture diagram" width="100%" />

</div>

---

## Why OFCH Exists

**85–95% of an engineering team's AI coding bill is input tokens:** bloated system prompts, oversized tool schemas, and redundant file re-reads sent on every single turn.

OFCH pairs **One AI Company's hosted optimization engine** with lightweight open-source Rust clients and [One AI Company Gateway](https://oneai.company/gateway):
- **Hosted optimization engine (`ofch.oneai.company`):** Drives **48–64%** lower coding bills on Claude, **79%** lower coding bills on Gemini, and **27–58%** lower production app API bills (`12–52%` faster median responses) with strict Zero Prompt Retention.
- **11-language zero-token local checks** (`Rust`, `TypeScript`, `Python`, `Go`, `Java`, `Swift`, `Kotlin`, `C/C++`, `Ruby`, `PHP`, `Shell`) catch syntax & type errors on your machine before wasting an LLM turn.
- **Isolated Git worktrees + macOS Seatbelt / Linux Bubblewrap** let you run multiple parallel coding threads safely without colliding branches or leaking raw API keys into agent shells.
- **Live per-turn cost & savings HUD** shows your real token spend and verified savings vs Claude Code and Antigravity on every single turn.
- **Pure BYOK (0% token markup):** Connect your own Anthropic API, OpenAI API, Google Vertex AI (keyless WIF), Gemini API, AWS Bedrock (keyless IAM OIDC), or upstream LiteLLM account.

---

## Verified Benchmarks (Coding & Production Apps)

### Coding Agents (Terminal-Bench 2.1 & SWE-bench Pro V2)

Measured on identical frontier models across public coding suites ([full interactive report →](https://oneai.company/benchmark)):

| Comparison | Cost Reduction | Solve Rate / Tokens | Speed |
| :--- | :--- | :--- | :--- |
| **OFCH vs Claude Code** *(Claude Auto, SWE-bench Pro V2)* | **−48%** | **94.1% solved** *(96.0% exec)* | Max Solve ties **96.1%** for **−31%** less |
| **OFCH vs Claude Code** *(Claude Eco, SWE-bench Pro V2)* | **−64%** | Leanest Claude profile | Same model, 0% markup |
| **OFCH vs Claude Code** *(89-task Terminal-Bench 2.1)* | **−56%** *(2.28× cheaper)* | **−80% tokens** *(5.0× leaner)* | Faster Turn-1 *(15.1× smaller prompt)* |
| **OFCH vs Antigravity CLI** *(Gemini, 89-task Terminal-Bench 2.1)* | **−79%** *(4.72× cheaper)* | **−85% tokens** *(6.6× leaner)* | **2.7× faster median** *(17.0× smaller prompt)* |

### Production AI Apps (App-Bench v1)

Measured on **50 open, zero-PII production tasks** across 5 workloads (RAG & grounded Q&A, 5-turn support chat, structured JSON extraction, document drafting, and function calling / SQL; 492 live alternating A/B calls) with **zero prompt edits** and **0% token markup** ([App-Bench v1 breakdown →](https://oneai.company/gateway#proof)):

- **27–58% lower net LLM API bills** across production workloads
- **12–52% faster median response times** on identical models

---

## Pricing & How It Works

**Pure BYOK with 0% token markup and Zero Prompt Retention.** You pay Anthropic, OpenAI, Google Vertex AI, Gemini API, or AWS Bedrock directly at your own negotiated rates and keep your cloud credits ([full pricing & FAQ →](https://oneai.company/pricing)).

### 1. One AI Company Gateway: Production App Plans

For backend services and agent SDKs (`Google ADK`, `Vertex AI`, `Anthropic SDK`, `OpenAI SDK`, `AWS Bedrock`, `LangChain`, `Vercel AI SDK`, `PydanticAI`, `LiteLLM`). Priced by monthly request volume with no per-user seats required ([explore Gateway →](https://oneai.company/gateway)):

| Plan | Monthly Price | Included Requests | Extra Requests |
| :--- | :--- | :--- | :--- |
| **Starter** | **$49 / mo** | 25,000 reqs/mo | $1.50 / 1k extra |
| **Pro** *(Popular)* | **$149 / mo** | 100,000 reqs/mo | $1.25 / 1k extra |
| **Scale** | **$499 / mo** | 500,000 reqs/mo | $0.90 / 1k extra |

Pays for itself from ~$125/mo (Starter), ~$375/mo (Pro), or ~$1,250/mo (Scale) in LLM spend.

### 2. OFCH Harness: Developer Seat Plans

For API-billed engineering teams using the MIT-licensed macOS Desktop app, native Rust CLI, Mobile companion, or Developer CLI Gateway keys (`Claude Code`, `OpenAI Codex CLI`, `Antigravity CLI`, `Cursor`, `Cline`, `Aider`). Every seat workspace also includes **25,000 App Gateway requests/mo** ([explore Harness →](https://oneai.company/harness)):

| Team Size | Price / seat / mo | Volume Discount |
| :--- | :--- | :--- |
| **1–4 seats** | **$69.99** | Base rate |
| **5–24 seats** | **$61.99** | 11% off |
| **25–99 seats** | **$56.99** | 19% off |
| **100+ seats** | **$49.99** | 29% off |
| **Enterprise (Suits & SSO)** | **Custom** | SAML/OIDC SSO, private GCP/AWS VPC, annual invoicing |

Pays for itself from ~$80–$125/mo in coding API spend per engineer. Self-serve plans are month-to-month via Stripe with automatic seat proration and 1-click cancellation.

- **Open-Source Clients (MIT):** Everything running on your machine (macOS Desktop, Native Rust CLI, Mobile companion, and 11-language local auto-checks) is open source in this repo.
- **API-Billed Accounts Only:** One AI Company works with usage-based API accounts (Anthropic, OpenAI, Vertex AI, Gemini API, AWS Bedrock). Flat-rate consumer OAuth plans (Claude Pro/Max, ChatGPT Plus/Pro) do not support custom API base URLs.
- **Compare & Guides:** [Pricing & FAQ](https://oneai.company/pricing) · [One AI Company Gateway](https://oneai.company/gateway) · [Claude Code Cost Guide](https://oneai.company/guides/claude-code) · [vs LiteLLM](https://oneai.company/vs/litellm) · [vs OpenRouter](https://oneai.company/vs/openrouter) · [vs Extra Headroom & Condense](https://oneai.company/alternatives/extra-headroom-and-condense)

---

## Install

### 1. macOS Desktop App (Apple Silicon, Signed & Notarized)

Download the Apple-notarized installer directly from [GitHub Releases](https://github.com/oneAI-company/ofch/releases/latest):

- **[Download `OFCH-aarch64.dmg`](https://github.com/oneAI-company/ofch/releases/latest/download/OFCH-aarch64.dmg)**
- Drag **OFCH.app** to **Applications**, open it, and sign in with GitHub, Google, or Corporate SSO.

### 2. Native Rust CLI (`2.8 MB` · `17ms` startup)

**One-line install (macOS and Linux, Intel or ARM):**
```bash
curl -fsSL https://raw.githubusercontent.com/oneAI-company/ofch/main/scripts/install.sh | sh
```

**With npm or pipx.** Both start the same native CLI:
```bash
npm i -g @oneai-company/ofch
pipx install ofch
```

Windows, Alpine, and Linux systems older than about 2022 get a simple version without the sandbox, skills, MCP and undo. In a terminal, it asks before every command.

**Or build from source with Cargo:**
```bash
cargo install --git https://github.com/oneAI-company/ofch ofch
```

**Sign in & start coding:**
```bash
ofch login
ofch "fix the race condition in src/worker.rs and add a regression test"
```

**What it reads from your project:**
- `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md` and `CLAUDE.local.md`, from the top of the repository down to the current folder
- `.claude/rules/*.md`. Rules with `paths:` are read when the agent works on those files
- `.agents/skills/` and `.claude/skills/`

**MCP servers:** `ofch mcp add <name> <url or command>` adds one. The agent only sees the names until it needs a server, so tool lists don't add to the cost of every turn. If the server needs a login, your browser opens. `ofch mcp login <name>` and `ofch mcp logout <name>` do it by hand. Logins are saved in `~/.config/ofch/mcp-auth.json` and renewed for you. The Mac app uses the same servers and logins, under **Settings > MCP servers**.

Before a tool creates, changes or deletes something, you are asked. Tools that the server marks as read-only run without a question. `ofch exec` can't ask, so it refuses changes. To allow one there, add `"allow": ["CreateIssue"]` to the server in `~/.config/ofch/mcp.json`. Trust mode turns the questions off.

---

## Product Tour

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/cli-workbench.webp" alt="Native Rust OFCH CLI with halftone emblem, 11-language auto-check diagnostics, and live savings HUD" width="100%" />
      <br/>
      <strong>Native Rust CLI:</strong> 2.8 MB single binary, 17ms cold start, 11-language zero-token local checks, Markdown tables, and live per-turn savings HUD.
    </td>
    <td width="50%">
      <img src="docs/screenshots/desktop-onboarding.webp" alt="OFCH Desktop split-screen onboarding with GitHub, Google, Enterprise SSO, and Pure BYOK setup" width="100%" />
      <br/>
      <strong>Zero-Secret BYOK Onboarding:</strong> Sign in via GitHub, Google, or Corporate OIDC SSO. Provider keys live in your org vault, never inside agent shells.
    </td>
  </tr>
</table>

---

## Customize

Developers live in their tools, so OFCH lets you tune everything from quick color palettes to Open VSX VS Code themes, installed local fonts, custom CSS, sidebar rows, keyboard shortcuts, and per-repo worktree hooks, while staying one click away from **Reset to Default** ([full customization guide →](https://oneai.company/guides/customize-ofch)).

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-light.webp" alt="OFCH Light theme: signature Alabaster Linen and Botanical Pine" width="100%" />
      <br/>
      <strong>OFCH Light</strong> <em>(Signature)</em>: Warm Alabaster Linen &amp; Botanical Pine
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-dark.webp" alt="OFCH Dark theme: signature Deep Pine Slate and Sage Mint" width="100%" />
      <br/>
      <strong>OFCH Dark</strong> <em>(Signature)</em>: Deep Pine Slate &amp; Sage Mint
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-dracula.webp" alt="Dracula theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Dracula</strong>: Iconic midnight charcoal &amp; vibrant violet
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-catppuccin-mocha.webp" alt="Catppuccin Mocha theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Catppuccin Mocha</strong>: Soothing pastel mocha &amp; lavender mauve
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-one-dark-pro.webp" alt="One Dark Pro theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>One Dark Pro</strong>: Atom &amp; VS Code charcoal &amp; electric blue
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-tokyo-night.webp" alt="Tokyo Night theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Tokyo Night</strong>: Deep Tokyo indigo &amp; crisp periwinkle
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-gruvbox-dark.webp" alt="Gruvbox Dark theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Gruvbox Dark</strong>: Retro roasted umber &amp; warm ochre gold
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-nord-frost.webp" alt="Nord theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Nord</strong>: Arctic polar slate &amp; glacier frost blue
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-rose-pine.webp" alt="Rosé Pine theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Rosé Pine</strong>: Velvet plum charcoal &amp; dusty rose
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-solarized-linen.webp" alt="Solarized Light theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Solarized Light</strong>: Classic warm cream &amp; ocean cyan
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-paper-sepia.webp" alt="Archival Sepia theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Archival Sepia</strong>: Warm book parchment &amp; burnt sienna
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-swiss-editorial.webp" alt="Swiss Editorial theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Swiss Editorial</strong>: Crisp gallery white &amp; cobalt ink
    </td>
  </tr>
</table>

### Ways to Customize OFCH

| Layer | What You Can Tune | Where / How |
| :--- | :--- | :--- |
| **Themes & System Auto-Follow** | 12 built-in themes, paired Light/Dark halves that track macOS appearance automatically, plus live arrow-key preview picker. | `⌘⌥A` (picker), `⌘⌥⇧A` (cycle System/Light/Dark), or **Settings (`⌘,`) → Appearance & Themes** |
| **Open VSX & VS Code Import** | Search and 1-click install `.vsix` themes from Open VSX (SHA-256 & license verified) or import any VS Code JSON/JSONC theme, extracting both UI palette **and code syntax highlighting colors**. | **Appearance & Themes → Open VSX Themes** or **Import JSON / VS Code** |
| **Any Installed Font & Layout** | Pick any font installed on your machine (Berkeley Mono, MonoLisa, JetBrains Mono, etc.) with independent sizes for **Interface (`12–20px`)**, **Code (`11–20px`)**, and **Prompt Composer (`12–22px`)**, plus **UI Density** and **Conversation Width** (*Comfortable / Wide / Full*). | **Appearance & Themes → Typography, Installed Fonts & Layout** |
| **Sandboxed Custom CSS & Backgrounds** | Attach up to 100 KB of Custom CSS targeting guaranteed `data-*` selectors (`[data-slot="sidebar"]`, `[data-slot="composer"]`, `[data-workspace-area="conversation"]`, etc.) plus optional `<theme-id>.webp/.png/.jpg` background images via `var(--theme-background-image)`. Remote `@import`/`url()` fetches are stripped automatically. | Inside the **Theme Editor** or in `~/.one-ai-company-ofch/themes/<id>.json` |
| **Customizable Sidebar Rows** | Arrange each thread row across **Top**, **Middle**, **Bottom**, and **Hidden** lines (`title:truncate\|wrap`, `branch:wide\|compact`, `worktree`, `model`, `cost`, `turns`, `time`, `folders`, `pin`, `timer`, `spacer`) with 1-click presets (*Minimal OFCH*, *Git Developer*, *Power Telemetry*). | **Appearance & Themes → Sidebar Thread Rows** |
| **Resizable Panels, Diffs & Zen Mode** | Drag-to-resize **Sidebar**, **Inspector**, and **Terminal** (double-click divider to reset), dock Terminal **Bottom** or **Right Split**, toggle **Zen Mode (`⌘⇧Z`)**, and inspect Git changes in **Unified** or **Side-by-Side Split** diff with **Colorblind** palette, **Ignore Whitespace**, `⌘F` search across collapsed files, and optional **Auto-open Diff on edits**. | Drag any border, `⌘⇧Z` (Zen), `⌘⇧D` (Diff), or **Appearance & Themes → Panels, Docking & Diff Inspector** |
| **Keybindings (`keybindings.json`)** | Record custom shortcuts in Settings or edit `~/.one-ai-company-ofch/keybindings.json` with VS Code-style `when` clauses (`composerFocus`, `turnRunning`, `modalOpen`, etc.), choose **Enter** vs **⌘Enter** to send, and bind repo scripts (`script.<id>.run`). | **Settings (`⌘,`) → Keybindings** |
| **Repo Worktree Hooks (`ofch.json`)** | Commit `ofch.json` to share `setup`, `dev`, `test`, and `clean` scripts with `run_on_worktree_create`, `run_on_settle`, and `preview_url`. SHA-256 hash-gated so any file edit requires explicit re-approval. | `ofch.json` in repo root → thread header bar & Command Palette |
| **Ask OFCH to Restyle Itself** | Prompt an agent directly (*"give OFCH a Kanagawa palette and put branch + model on a second sidebar line"*). Backed by a scoped per-thread `ofch theme` CLI and live file watcher syncing Desktop and Rust CLI automatically. | Prompt any thread, or run `ofch theme list\|set\|clear-css\|reset\|guide` |

<details>
  <summary><strong>Screenshots &amp; Examples: Panels, Split Diffs, Fonts, Sidebar Rows, Open VSX, Keybindings &amp; Reset</strong></summary>
  <br/>
  <table>
    <tr>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-panels-diff.webp" alt="OFCH Light workspace with Split Diff Inspector, Bottom Terminal, and ofch.json scripts" width="100%" />
        <br/>
        <strong>Resizable Panels, Split Diff &amp; <code>ofch.json</code> Scripts</strong>
      </td>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-diff-colorblind-dock.webp" alt="OFCH Tokyo Night with Right-Docked Terminal Split and Colorblind Split Diff" width="100%" />
        <br/>
        <strong>Right-Docked Terminal &amp; Colorblind Split Diff</strong>
      </td>
    </tr>
    <tr>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-openvsx-studio.webp" alt="OFCH Open VSX Theme Marketplace and System Light/Dark pairing" width="100%" />
        <br/>
        <strong>Open VSX Marketplace &amp; System Light/Dark Pairing</strong>
      </td>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-fonts-panels-settings.webp" alt="OFCH Typography, Installed Fonts, Conversation Width, and Panels/Diff preferences" width="100%" />
        <br/>
        <strong>Installed Fonts, Independent Sizes, Width &amp; Panel Settings</strong>
      </td>
    </tr>
    <tr>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-sidebar-rows.webp" alt="OFCH Sidebar Thread Rows editor with presets and live preview" width="100%" />
        <br/>
        <strong>Sidebar Thread Rows Editor &amp; Live Preview</strong>
      </td>
      <td width="50%">
        <img src="docs/screenshots/customization/custom-keybindings.webp" alt="OFCH Keybindings settings with Enter vs Cmd+Enter and keybindings.json" width="100%" />
        <br/>
        <strong>Programmable Keybindings (<code>keybindings.json</code>)</strong>
      </td>
    </tr>
  </table>
  <p>
    <img src="docs/screenshots/customization/custom-quick-picker.webp" alt="OFCH Quick Theme Picker floating overlay with Reset to Default" width="100%" />
    <br/>
    <strong>Quick Theme Picker (<code>⌘⌥A</code>) with Live Preview &amp; 1-Click Reset to Default</strong>
  </p>

  **Minimal dotfile theme** (`~/.one-ai-company-ofch/themes/kanagawa-wave.json`; remaining 7 tokens auto-harmonize):
  ```json
  {
    "name": "Kanagawa Wave",
    "mode": "dark",
    "canvas": "#1f1f28",
    "accent": "#7e9cd8",
    "css": "[data-slot=\"sidebar\"] { border-right-width: 1px; }"
  }
  ```

  **Custom keybindings** (`~/.one-ai-company-ofch/keybindings.json`):
  ```json
  [
    { "key": "mod+g", "command": "toggle_terminal", "when": "!modalOpen" },
    { "key": "mod+shift+t", "command": "script.test.run", "when": "!modalOpen" }
  ]
  ```

  **Repo worktree hooks** (`ofch.json` in repo root, SHA-256 approved once):
  ```json
  {
    "default_workspace_mode": "worktree",
    "scripts": [
      { "name": "Setup", "command": "pnpm install", "icon": "configure", "run_on_worktree_create": true, "async": false },
      { "name": "Dev", "command": "pnpm dev", "icon": "play", "preview_url": "http://localhost:3000" },
      { "name": "Test", "command": "pnpm test", "icon": "test" },
      { "name": "Clean", "command": "rm -rf .next", "icon": "clean", "run_on_settle": true }
    ]
  }
  ```

  **Reset to Default / CSS Recovery:** Click **Reset to Default** in **Appearance & Themes**, the top-bar Palette popover, or `⌘⌥A` Quick Picker, or run `ofch theme reset` / `ofch theme clear-css` from any terminal. Your saved custom theme files in `~/.one-ai-company-ofch/themes/` are preserved.
</details>

---

## Two Ways to Cut Token Spend

| | **[One AI Company Gateway](https://oneai.company/gateway)** *(1-line drop-in)* | **[OFCH Harness](https://oneai.company/harness)** *(Native App & CLI)* |
| :--- | :--- | :--- |
| **Best for** | **Production AI apps & SDKs** (`Google ADK`, `Vertex AI`, `Anthropic`, `OpenAI`, `Bedrock`, `LangChain`, `Vercel AI SDK`, `PydanticAI`, `LiteLLM`) or keeping **Claude Code, Codex CLI, Antigravity CLI, Cursor, Cline, or Aider** | Engineering teams wanting maximum coding savings with zero client prompt bloat |
| **Setup** | Point `base_url` to Gateway + scoped `oneai_gw_*` key (optional keyless GCP WIF / AWS Bedrock OIDC) | Install macOS `.dmg`, Rust CLI, or Mobile companion |
| **What it saves** | **27–58%** lower app API bills (`12–52%` faster median) + 4-way USD spend circuit breakers | **48–64%** lower coding bills on Claude, **79%** lower on Gemini + 11-language local auto-checks |
| **Pricing** | App Plans from **$49/mo** (or included with Harness seats) · [see pricing →](https://oneai.company/pricing) | **$49.99–$69.99/seat/mo** (includes 25,000 App Gateway reqs/mo) · [see pricing →](https://oneai.company/pricing) |
| **Privacy** | Strict Zero Prompt Retention · Pure BYOK · 0% token markup | Strict Zero Prompt Retention · Pure BYOK · 0% token markup |

See [all integration guides (`oneai.company/guides`)](https://oneai.company/guides) for copy-paste setup with Claude Code, Codex CLI, Cursor, Google ADK, Vertex AI, AWS Bedrock, LangChain, Vercel AI SDK, and LiteLLM.

**Automated Gateway Setup Skill (CLIs & Backend Apps):**

```bash
npx skills add oneAI-company/ofch --skill oneai-gateway
```

Works with Claude Code, Codex CLI, Antigravity CLI, Cursor, and OFCH — detects installed CLIs or app SDKs (Google GenAI / Vertex AI, Google ADK, Anthropic, OpenAI, LangChain, Vercel AI SDK, PydanticAI), wires base URLs, direct fallback, and optional keyless Vertex WIF / AWS Bedrock OIDC, then runs a `$0` verification check. Also hosted at [`oneai.company/skills/oneai-gateway/SKILL.md`](https://oneai.company/skills/oneai-gateway/SKILL.md).

---

## Monorepo Architecture

```text
ofch/
├── crates/
│   └── ofch-core/          # Shared Rust core: 11-language auto-check diagnostics & savings engine
├── packages/
│   ├── rust/               # Native `ofch` CLI (2.8 MB binary, 17ms startup)
│   ├── npm/                # `@oneai-company/ofch`: starts the native CLI
│   └── python/             # `ofch` on PyPI: starts the native CLI
├── apps/
│   ├── desktop/            # macOS Tauri v2 + React Desktop App (`OFCH.app`)
│   └── mobile/             # Flutter iOS & Android Companion App + Hands-Free Voice Director
├── skills/
│   └── oneai-gateway/      # Public Agent Skill (`npx skills add oneAI-company/ofch --skill oneai-gateway`)
└── scripts/
    ├── install.sh          # One-line POSIX CLI installer
    └── demo/               # Isolated reproducible demo workspace & Retina screenshot kit
```

### Build Locally from Source

```bash
# Run shared Rust core & CLI tests
cargo test --workspace

# Build native Rust CLI
cargo build --release -p ofch

# Run Desktop app in dev mode
cd apps/desktop && pnpm install && pnpm tauri dev
```

---

## Security & Privacy

- **Zero Prompt Retention:** Prompts, code diffs, and task titles are never logged or stored in cloud telemetry.
- **Zero-Secret Agent Shells:** Provider API keys stay in your encrypted BYOK vault (`ofch.oneai.company`) and are never injected into local agent subprocess environments.
- **Isolated Worktrees & Sandboxing:** Every desktop thread runs in its own Git worktree with macOS Seatbelt path guardrails.
- **CLI sandbox on macOS and Linux:** Commands cannot read files with keys and passwords, such as `~/.ssh`, `~/.aws`, `~/.npmrc`, your browser's data, your MCP logins or the settings of other AI tools. They also cannot change what runs outside the sandbox later, such as `~/.zshrc`, `~/.gitconfig` or the programs in `~/.local/bin`. On macOS, they cannot open other apps either. If a command needs one of these, the CLI asks you first. `--trust` or `/trust` turns the sandbox off.
- **Linux uses [Bubblewrap](https://github.com/containers/bubblewrap):** `ofch` takes the one from your system, or its own copy if there is none. Docker, your SSH agent and `sudo` don't work inside the sandbox, so the CLI asks you before it runs such a command without it. While `ofch` runs, you may see a few empty files in your home folder, such as `.bash_profile`. They keep commands from creating these files and go away when `ofch` ends.
- **If Linux blocks the sandbox,** as Ubuntu 24.04 and many containers do, `ofch doctor` tells you how to allow it. Until then, the CLI asks before every command in a terminal. `ofch exec` and piped runs can't ask, so they stop. In a container that is your protection anyway, use `ofch exec --trust`.
- **The simple version has no sandbox.** In a terminal, it asks before every command until you turn that off with `--trust` or `/confirm`. `ofch exec` and piped runs don't ask.

---

## License

MIT © [One AI Company](https://oneai.company)
