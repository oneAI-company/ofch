# Security Architecture — One AI Harness & One AI Company Cloud

One AI Harness is designed from day one for token-billed enterprise engineering teams and autonomous founder workflows that require strict credential isolation, verifiable spend controls, and zero-trust execution boundaries.

---

## 1. Thin Local Executor & Zero-Secret Client Architecture
- **No raw corporate LLM keys on developer laptops:** Organization Vertex AI service accounts, Anthropic, OpenAI, and AWS Bedrock keys live strictly in Google Cloud Secret Manager on One AI Company Cloud and are never transmitted to desktop clients.
- **Native macOS Keychain storage:** Desktop session JWTs, per-device HMAC signing keys, and optional BYOK keys are stored exclusively in Apple's encrypted macOS Keychain (`company.oneai.harness` via `Security.framework`). Plaintext secrets are never written to `~/.one-ai-company-ofch/settings.json`; legacy entries are automatically migrated and scrubbed on launch.
- **Strict filesystem permissions:** Local data directories (`~/.one-ai-company-ofch/`, `sessions/`) enforce `0700` permissions; local state and transcript files enforce `0600`.
- **Signed updates:** The app asks `oneai.company` for a newer version at launch and every hour (can be turned off in Settings). It installs a package only after you click, and only if the package carries a valid signature from our update key. The public half of that key is built into the app.
- **Server-side orchestration:** Prompt assembly, cost optimization, and tool safety gates execute strictly on One AI Company Cloud (`POST /api/v1/agent/step`) — zero orchestration IP or Python scripts are shipped inside the macOS bundle.

---

## 2. Kernel-Enforced Local Tool Sandboxing & Secret Redaction
- **macOS Seatbelt (`sandbox-exec`) kernel isolation:** Every agent `bash` command runs inside an XNU kernel-enforced Seatbelt profile that denies read/write access (`Operation not permitted`) to `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.config/gcloud`, `~/.config/gh`, `~/Library/Keychains`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.docker/config.json`, and `~/.one-ai-company-ofch/settings.json` / `state.json`. Renaming or removing any parent folder of these paths is denied too, so they cannot be moved out from under the rule. The app's own git calls that only read, such as status and diff, use the same profile. Commit, push and creating a worktree run outside of it, because they run your hooks and need your credentials.
- **Protected host execution paths:** Outside Trust Mode, agent `bash` cannot write shell startup files (`~/.zshrc`, `~/.bash_profile`, …) or `~/Library/LaunchAgents`, which run outside the sandbox. In every mode, pending host approvals and the harness tool directory are off limits, so an approved command cannot be changed after you have read it.
- **Voice waits for a click outside Trust Mode:** the voice assistant can prepare a Terminal command, host approval, commit, pull request or cloud agent run, but only a click or key press in the app runs it. In Trust Mode these run right away, including Terminal commands, which have no sandbox. Logins such as `gh auth login` are always only pre-filled.
- **Known limits:** the profile allows everything that is not listed. In particular, agent `bash` can still write to user-owned tool directories such as `/opt/homebrew/bin`. Programs from there also run outside the sandbox: in a host command that you approved, and when the app itself calls `git` or `gh` to commit, push, create a worktree or open a pull request.
- **Scrubbed environment & process-group isolation:** Agent commands execute with `env_clear()`, a minimal sanitized environment with the `PATH` of your login shell, and `setsid()` + `killpg(..., SIGKILL)` deterministic cleanup on abort or timeout. A host command that you approved gets `SIGTERM` first and 10 seconds to clean up.
- **Real-time outbound secret redaction:** Every `bash` stdout/stderr stream is scanned locally before entering `transcript.json` or leaving the machine, automatically replacing leaked API keys (Anthropic, OpenAI, Google, AWS, Stripe, Slack), GitHub PATs, PEM private key blocks, and JWTs with `[REDACTED_SECRET]`.
- **Server-side fail-closed command safety gate:** Before returning proposed tool calls to the client, One AI Cloud blocks catastrophic filesystem wipes, raw disk writes, fork bombs, credential exfiltration commands, and custom organization-defined blocked command regexes, logging every block to the immutable Audit Log.

---

## 3. Transport & IPC Hardening
- **TLS 1.3 minimum + SPKI Certificate Pinning:** The native Rust client restricts cloud handshakes to TLS 1.3 (`rustls`), verifies chains against bundled `webpki-roots` (ignoring user-installed rogue Keychain CAs), bypasses `HTTP_PROXY`/`HTTPS_PROXY`, and enforces SHA-256 SPKI pinning to Google Trust Services roots/intermediates.
- **Per-device 256-bit HMAC-SHA256 request signing & replay protection:** On SSO device login, One AI Cloud mints a unique 256-bit per-session HMAC signing key (stored in macOS Keychain). Every orchestration request is signed over `METHOD|PATH|TIMESTAMP|NONCE|SHA256(BODY)` with `±300s` timestamp skew and bounded replay nonce enforcement.
- **Ephemeral loopback port + 256-bit IPC token:** The in-process localhost Axum server binds to an OS-assigned ephemeral port (`127.0.0.1:0`) to prevent port squatting, requires a per-launch 256-bit `X-OneAI-IPC-Token` (delivered privately via Tauri IPC), enforces a strict `Origin` allowlist, and issues a separate per-thread `ONEAI_BROWSER_TOKEN` scoped strictly to that thread's browser action endpoint.
- **Wire & web hygiene:** Cloud responses enforce `Cache-Control: no-store`, `Strict-Transport-Security`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, explicit CORS allowlists, sliding-window auth rate limiting, and strict Content-Security-Policy headers.

---

## 4. Enterprise Identity, Governance & Instant Revocation
- **Enterprise SSO (OIDC + PKCE + JWKS):** Supports Google Workspace, Okta, Microsoft Entra ID, and generic OIDC with SSRF-protected HTTPS issuer validation and `enforce_sso` domain locks.
- **Fail-closed 4-way spend circuit breakers:** Enforces org daily/monthly and member (custom override or org default) daily/monthly hard USD caps before every LLM call. Datastore read errors fail closed.
- **Instant remote kill-switch (`jti` revocation):** Admins can revoke any developer or individual Mac device session in one click from **Admin → Security & Policies → Active Devices & Sessions**. Revoking or removing a member immediately invalidates all active tokens across every endpoint.
- **Immutable Audit Log:** Records every SSO, policy, member, budget, provider vault, shared skill, Autopilot, session revocation, and safety-gate event with UTC timestamp and actor identity.

---

## 5. Binary Hardening & macOS Distribution
- **Compiled, stripped native ARM64 binary:** Built with Rust `opt-level = 3`, LTO, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"` — zero embedded Python runtime or readable scripts.
- **macOS Hardened Runtime + Apple Developer ID signing:** Signed with `codesign --options runtime --timestamp` using minimal entitlements (`com.apple.security.network.client` and `com.apple.security.network.server` only — no `get-task-allow`, no `allow-jit`, no `disable-library-validation`).
- **Process anti-tamper startup:** Scrubs `DYLD_*` and proxy environment variables on boot and invokes `PT_DENY_ATTACH` on release macOS builds to prevent runtime debugger attachment.
- **Automated release verification:** `scripts/release-macos.sh` runs `codesign --verify --deep --strict`, zero-`.py` bundle verification, and a `strings` binary audit before Apple Notarization (`xcrun notarytool submit --wait` + `xcrun stapler staple`).
