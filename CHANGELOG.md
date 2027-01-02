# Changelog

One section per release. The desktop update card and the GitHub release page show these lines, so each release has at most four, and each line has at most 60 characters.

## 0.11.1

- Render interactive MCP Apps in Desktop's Apps tab and chat
- Launch MCP UI apps directly or expand them fullscreen
- Release session turn locks cleanly between rapid runs
- Fix concurrent login shell PATH startup wait in Desktop

## 0.11.0

- Render interactive MCP Apps in Desktop's Apps tab and chat
- Launch MCP UI apps directly or expand them fullscreen
- Sandbox MCP Apps with strict CSP and persistent sessions
- Add oneai-gateway setup skill for CLIs and backend apps

## 0.10.4

- Add Claude Auto, Gemini Auto, and OpenAI Auto models
- Default new provider setups to Auto models in Desktop
- Show resolved model names in CLI and Desktop turn headers
- Cap bash command timeouts at 235s with 150s default

## 0.10.3

- Raise default command timeout from 60s to 150s
- Keep spend and savings in your HUD, not tool output

## 0.10.2

- Make clicking between Desktop threads feel instant
- Prefetch threads on hover and load side tabs on demand

## 0.10.1

- Include MCP tool schemas right away on invalid arguments
- Skip extra schema-lookup retries in CLI and Desktop

## 0.10.0

- Shift-click or Cmd-click to select multiple threads
- Pin, archive, restore, or delete selected threads at once
- Select ranges with Shift+Arrow keys and Esc to clear

## 0.9.0

- Invoke skills with /skill and $skill in CLI and Desktop
- Live slash and dollar picker for project & personal skills
- Load invoked skills on turn one and browse with /skills

## 0.8.1

- Cleaner chat view without the large duplicate title bar
- Move Folder picker into the prompt box next to Trust
- Move branch, turns, Copy, Fork, and Worktree to Context
- Always start new threads in a fresh worktree from main

## 0.8.0

- Sync sessions live between CLI, Desktop, and Phone
- Resume Desktop worktree threads directly from the CLI
- Prevent concurrent CLI and Desktop edits on one thread

## 0.7.2

- Fix misaligned CLI banner and menus on broken terminals
- Always restore normal terminal mode when OFCH exits

## 0.7.1

- Rename macOS app bundle and installer to OFCH
- Default Desktop and CLI branding to clean OFCH copy
- Add optional Settings toggle for the full original name

## 0.7.0

- Open VSX themes, VS Code import, custom CSS & live picker
- Resizable panels, Split/Colorblind diff & Zen Mode
- Any Mac font, custom sidebar rows, keybindings & hooks
- One-click Reset to Default & live CLI theme sync

## 0.6.18

- Harden local skill discovery against symlink escapes
- Guard browser popups, workers, and DNS lookups in Desktop

## 0.6.17

- Preview named workspace files on turn one in CLI & Desktop
- Keep secrets, env files, and outside links safely excluded

## 0.6.16

- New desktop threads start on the latest default branch
- Worktrees fetch origin/main without touching local edits
- Clean local threads fast-forward to main automatically

## 0.6.15

- Harden macOS and Linux sandboxes against .git and env leaks
- Isolate Desktop sessions, browser auth, git ops, and TLS
- Verify CLI updates and release builds with SHA-256 and pins
- Fail closed without a sandbox and harden npm/Python CLIs

## 0.6.14

- New desktop threads now default to Auto effort
- Migrate saved settings from older versions back to Auto

## 0.6.13

- Harden CLI, Desktop, MCP and OAuth sandboxes and storage
- Route Vertex models directly with CLI Model Garden probing
- Fix CLI terminal CPU spin, login handling and flag checks
- Improve Desktop onboarding, theme contrast and modal focus

## 0.6.12

- Only enabled Vertex Claude models appear in the picker
- Zero-cost probe hides un-enabled Model Garden models

## 0.6.11

- Revoke sessions on server during ofch logout and /logout
- Fix member Org Vault and Vertex WIF provider detection
- Harden Desktop sandbox, upload guards and loopback health
- Polish CLI diagnostics, atomic config writes and UI labels

## 0.6.10

- Anthropic Claude models on Vertex AI now appear live
- Route vertex/claude-* models via Vertex AI rawPredict

## 0.6.9

- Mac app now reopens in front after an in-app update
- Sessions stay usable after blocked calls or sign-out
- Incomplete answers now show as unfinished with Continue
- /undo asks first and -c stays in the current folder

## 0.6.8

- CLI now asks to update now or later when a release is out
- Run /update or ofch update anytime to upgrade in place

## 0.6.7

- Vertex AI works without gcloud via ADC or service account
- Faster local GCP auth with a 40-minute token cache

## 0.6.6

- Spend caps are now optional and off by default
- Long command output is saved to a file instead of cut off

## 0.6.5

- Local keys and Vertex ADC now fetch models live
- New Gemini, Claude, OpenAI and Bedrock models appear live

## 0.6.4

- Smoothly animate the update banner wave in the Mac app

## 0.6.3

- Volume seat pricing in onboarding ($69.99 down to $49.99)
- Clear tier breakdown for 1-4, 5-24, 25-99 and 100+ seats

## 0.6.2

- Model list now shows only models your keys can reach
- Onboarding checks for an active plan before key setup
- Model list refreshes right after saving a provider key

## 0.6.1

- Linux on ARM has the full CLI, with sandbox, skills and MCP
- Works on older Linux, such as Debian 12 and Ubuntu 22.04

## 0.6.0

- On Linux, ofch exec may now stop until you add --trust
- A Linux sandbox now protects your key files and MCP logins
- Linux: no more question before every single command
- ofch doctor says how to allow the sandbox if it is blocked

## 0.5.1

- Keyless GCP WIF and AWS OIDC work in the Mac app and CLI
- Clearer sign-in choice between org, local and API keys
- Shows an error when org settings cannot be verified

## 0.5.0

- MCP servers now work in the Mac app, with the CLI's logins
- You are asked before an MCP tool changes something
- The agent sees all tools of large servers like Linear
- Long MCP answers cost less, because they go to a file

## 0.4.1

- Looks for updates every hour instead of once a day
- The Mac app also checks soon after your Mac wakes up

## 0.4.0

- Follows the rules in your CLAUDE.md and AGENTS.md
- On a Mac, a CLI sandbox now protects your key files
- MCP servers with a browser login now work in the CLI
- npm and pipx now install the full native CLI

## 0.3.0

- Twelve themes, plus a studio to build your own
- Pick your fonts and a compact or roomy layout
- The desktop app now updates itself
- The CLI tells you when a new version is out

## 0.2.2

- Package pages link to oneai.company/harness

## 0.2.0

- New macOS desktop app with voice and live artifacts
- Native Rust CLI
- Automatic code checks in 11 languages
- Sign in with GitHub, Google or company SSO
