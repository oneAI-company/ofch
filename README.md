<div align="center">

# One Fucking Cheap Harness (`ofch`)

**Cut your AI coding bill by 56% on Claude Opus 5.5 and 79% on Gemini 4.**<br/>
Open-source MIT clients (macOS Desktop, 2.8 MB Rust CLI & Mobile) powered by One AI Company's hosted optimization engine (**from $49.99/seat/mo · Pure BYOK · Zero Token Markup · Zero Prompt Retention**).

<p>
  <a href="https://github.com/oneAI-company/ofch/releases/latest">
    <img src="https://img.shields.io/github/v/release/oneAI-company/ofch?style=flat-square&color=154236&label=release" alt="Latest Release" />
  </a>
  <a href="https://oneai.company/harness.html#pricing">
    <img src="https://img.shields.io/badge/Plan-From%20%2449.99%2Fseat%2Fmo%20(Pure%20BYOK)-154236?style=flat-square" alt="Plan from $49.99/seat/mo Pure BYOK" />
  </a>
  <a href="https://oneai.company/benchmark.html">
    <img src="https://img.shields.io/badge/Terminal--Bench%202.1-%E2%88%9256%25%20Claude%20%7C%20%E2%88%9279%25%20Gemini-154236?style=flat-square" alt="Terminal-Bench 2.1" />
  </a>
  <a href="#install">
    <img src="https://img.shields.io/badge/macOS-Notarized%20DMG-141917?style=flat-square&logo=apple&logoColor=white" alt="macOS Notarized DMG" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/clients-MIT-4f5b56?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <a href="https://github.com/oneAI-company/ofch/releases/latest/download/One-Fucking-Cheap-Harness-aarch64.dmg"><strong>Download macOS App (.dmg)</strong></a>
  &nbsp;·&nbsp;
  <a href="#install"><strong>Install Rust CLI</strong></a>
  &nbsp;·&nbsp;
  <a href="https://ofch.oneai.company"><strong>Open Cloud Console</strong></a>
  &nbsp;·&nbsp;
  <a href="https://oneai.company/benchmark.html"><strong>89-Task Benchmark</strong></a>
</p>

<br/>

<img src="docs/screenshots/desktop-workbench.webp" alt="One Fucking Cheap Harness macOS Desktop Workbench with isolated Git worktrees, live per-turn cost savings, and rendered Mermaid architecture diagram" width="100%" />

</div>

---

## Why OFCH Exists

**85–95% of an engineering team's AI coding bill is input tokens** — bloated system prompts, oversized tool schemas, and redundant file re-reads sent on every single turn.

OFCH pairs **One AI Company's server-side optimization kernel** with lightweight open-source Rust clients:
- **Server-side optimization kernel (`ofch.oneai.company`):** Drives the core 56–79% cost reduction with automatic server-side cost optimization and strict Zero Prompt Retention.
- **11-language zero-token local checks** (`Rust`, `TypeScript`, `Python`, `Go`, `Java`, `Swift`, `Kotlin`, `C/C++`, `Ruby`, `PHP`, `Shell`) catch syntax & type errors on your machine before wasting an LLM turn.
- **Isolated Git worktrees + macOS Seatbelt** let you run multiple parallel coding threads safely without colliding branches or leaking raw API keys into agent shells.
- **Live per-turn cost & savings HUD** shows your real token spend and verified savings vs Claude Code and Antigravity on every single turn.
- **Pure BYOK (zero token markup):** Plug in your own Anthropic, OpenAI, Gemini, Vertex AI, or AWS Bedrock keys.

---

## Verified Terminal-Bench 2.1 Results (Full 89-Task Suite)

Measured on identical frontier models across all 89 official Terminal-Bench 2.1 tasks ([full interactive report →](https://oneai.company/benchmark.html)):

| Comparison | Cost Reduction | Token Reduction | Median Speed |
| :--- | :--- | :--- | :--- |
| **OFCH vs Claude Code** *(Claude Opus 5.5)* | **−56%** *(2.28× cheaper)* | **−80%** *(5.0× leaner)* | Faster Turn-1 *(15.1× smaller prompt)* |
| **OFCH vs Antigravity CLI** *(Gemini 4)* | **−79%** *(4.72× cheaper)* | **−85%** *(6.6× leaner)* | **2.7× faster median** *(17.0× smaller prompt)* |

---

## Pricing & How It Works

**Cut coding-agent token bills by 56–79% — volume seat pricing pays for itself on Day 1** (breaking even at `$89–$125/mo` of Claude spend or `$63–$89/mo` of Gemini spend per engineer, with **zero token markup**).

| Seats | Price / seat / mo | Volume discount |
| :--- | :--- | :--- |
| **1–4** | **$69.99** | Base rate |
| **5–24** | **$61.99** | 11% off |
| **25–99** | **$56.99** | 19% off |
| **100+** | **$49.99** | 29% off |

- **Open-Source Clients (MIT):** Everything running on your machine — macOS Desktop, Native Rust CLI, Mobile companion, and 11-language local auto-checks — is open source in this repo.
- **Hosted Optimization Engine (`$49.99–$69.99/seat/mo`):** Automatic server-side cost optimization, the zero-secret BYOK vault, and the drop-in Gateway proxy run on [ofch.oneai.company](https://ofch.oneai.company) with **strict Zero Prompt Retention**.
- **Pure BYOK:** Connect your own Anthropic, OpenAI, Gemini, Vertex AI, or AWS Bedrock keys and pay providers directly. [Calculate your net savings →](https://oneai.company/harness.html#pricing)

---

## Install

### 1. macOS Desktop App (Apple Silicon, Signed & Notarized)

Download the Apple-notarized installer directly from [GitHub Releases](https://github.com/oneAI-company/ofch/releases/latest):

- **[Download `One-Fucking-Cheap-Harness-aarch64.dmg`](https://github.com/oneAI-company/ofch/releases/latest/download/One-Fucking-Cheap-Harness-aarch64.dmg)**
- Drag **One Fucking Cheap Harness.app** to **Applications**, open it, and sign in with GitHub, Google, or Corporate SSO.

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
      <strong>Native Rust CLI</strong> — 2.8 MB single binary, 17ms cold start, 11-language zero-token local checks, Markdown tables, and live per-turn savings HUD.
    </td>
    <td width="50%">
      <img src="docs/screenshots/desktop-onboarding.webp" alt="OFCH Desktop split-screen onboarding with GitHub, Google, Enterprise SSO, and Pure BYOK setup" width="100%" />
      <br/>
      <strong>Zero-Secret BYOK Onboarding</strong> — Sign in via GitHub, Google, or Corporate OIDC SSO. Provider keys live in your org vault, never inside agent shells.
    </td>
  </tr>
</table>

---

## Customize

Make the harness feel like your own editor again — **12 built-in themes** (including our two signature One AI Company palettes and the top developer classics), a live **Custom Theme Studio**, **Typography & Density** controls (*Plus Jakarta Sans / Inter / SF Pro / Newsreader*, *IBM Plex Mono / JetBrains Mono / Fira Code / Geist Mono / Berkeley Mono*, *Compact / Default / Comfortable*), drop-in dotfiles JSON themes in `~/.one-ai-company-ofch/themes/*.json`, and **two-way Desktop ↔ Rust CLI theme sync** (`ofch --theme <id>` or `/theme`).

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-light.webp" alt="OFCH Light theme — signature Alabaster Linen and Botanical Pine" width="100%" />
      <br/>
      <strong>OFCH Light</strong> <em>(Signature)</em> — Warm Alabaster Linen &amp; Botanical Pine
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-dark.webp" alt="OFCH Dark theme — signature Deep Pine Slate and Sage Mint" width="100%" />
      <br/>
      <strong>OFCH Dark</strong> <em>(Signature)</em> — Deep Pine Slate &amp; Sage Mint
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-dracula.webp" alt="Dracula theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Dracula</strong> — Iconic midnight charcoal &amp; vibrant violet
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-catppuccin-mocha.webp" alt="Catppuccin Mocha theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Catppuccin Mocha</strong> — Soothing pastel mocha &amp; lavender mauve
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-one-dark-pro.webp" alt="One Dark Pro theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>One Dark Pro</strong> — Atom &amp; VS Code charcoal &amp; electric blue
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-tokyo-night.webp" alt="Tokyo Night theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Tokyo Night</strong> — Deep Tokyo indigo &amp; crisp periwinkle
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-gruvbox-dark.webp" alt="Gruvbox Dark theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Gruvbox Dark</strong> — Retro roasted umber &amp; warm ochre gold
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-nord-frost.webp" alt="Nord theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Nord</strong> — Arctic polar slate &amp; glacier frost blue
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-rose-pine.webp" alt="Rosé Pine theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Rosé Pine</strong> — Velvet plum charcoal &amp; dusty rose
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-solarized-linen.webp" alt="Solarized Light theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Solarized Light</strong> — Classic warm cream &amp; ocean cyan
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-paper-sepia.webp" alt="Archival Sepia theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Archival Sepia</strong> — Warm book parchment &amp; burnt sienna
    </td>
    <td width="50%">
      <img src="docs/screenshots/themes/theme-swiss-editorial.webp" alt="Swiss Editorial theme in OFCH Desktop" width="100%" />
      <br/>
      <strong>Swiss Editorial</strong> — Crisp gallery white &amp; cobalt ink
    </td>
  </tr>
</table>

<details>
  <summary><strong>Custom Theme Studio, Typography &amp; Dotfiles Sync</strong> (click to preview)</summary>
  <br/>
  <img src="docs/screenshots/themes/theme-studio.webp" alt="OFCH Appearance and Custom Themes Studio with Typography and Density controls" width="100%" />
  <br/>
  <ul>
    <li><strong>Live Theme Builder:</strong> Open <strong>Settings (<code>⌘,</code>) → Appearance &amp; Themes</strong> or the top-right <strong>Palette</strong> switcher to edit any palette live with WCAG contrast grades and 1-click <em>Harmonize</em>.</li>
    <li><strong>Dotfiles Drop-In Folder:</strong> Drop any <code>*.json</code> theme into <code>~/.one-ai-company-ofch/themes/</code> — both the Desktop app and the Rust CLI load it automatically.</li>
    <li><strong>CLI Sync:</strong> Switching themes in Desktop (or via <code>/theme</code> in the CLI) automatically syncs your truecolor halftone emblem and accents across both clients.</li>
  </ul>
</details>

---

## Two Ways to Cut Token Spend (Both Included in One Seat)

| | **One AI Company Gateway** *(2-min drop-in)* | **One Fucking Cheap Harness** *(Native App & CLI)* |
| :--- | :--- | :--- |
| **Best for** | Keeping **Claude Code, Codex CLI, Antigravity CLI, Cursor, Cline, or Aider** | Eliminating client system-prompt bloat completely |
| **Setup** | Point `base_url` to Gateway + scoped `oneai_gw_*` key | Install macOS `.dmg`, Rust CLI, or Mobile companion |
| **What it saves** | Automatic cost optimization, live **Harness Tax Receipt** | Full **−56% (Claude Opus 5.5)** / **−79% (Gemini 4)** reduction + 11-language local auto-checks |
| **Privacy** | Strict Zero Prompt Retention · Pure BYOK | Strict Zero Prompt Retention · Pure BYOK |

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
│   ├── desktop/            # macOS Tauri v2 + React Desktop App (`One Fucking Cheap Harness.app`)
│   └── mobile/             # Flutter iOS & Android Companion App + Hands-Free Voice Director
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
