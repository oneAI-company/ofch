# One AI Company Harness (Desktop Client)

Open-source desktop thin client for **One AI Company Harness** — built with **Rust + Tauri 2 + React + TypeScript**.

This client executes local workspace tools inside a kernel-enforced sandbox, persists local transcripts/worktrees/artifacts, streams hands-free voice audio with local Silero VAD silence gating, and bridges your paired iOS/Android companion app over an outbound-only TLS relay. All agent orchestration, cost optimization, and voice prompts run server-side on **One AI Cloud**.

---

## Architecture

```
┌────────────────────────────────────────────────────────┐
│  One AI Company Harness (Open-Source Desktop Client)   │
│  ├─ React + TypeScript UI (Threads, Artifacts, Voice)  │
│  ├─ Local Rust Executor (Axum IPC, 256-bit ephemeral)  │
│  ├─ XNU Seatbelt Bash Sandbox + Secret Redaction       │
│  ├─ macOS Keychain Vault + TLS 1.3 SPKI Pinning        │
│  └─ Outbound-Only TLS Bridge for Mobile Companion      │
└───────────────────────────┬────────────────────────────┘
                            │ HTTPS (TLS 1.3 + Per-Session HMAC)
                            ▼
┌────────────────────────────────────────────────────────┐
│  One AI Cloud (Managed Orchestration & Relay)          │
│  ├─ /api/v1/agent/step   (Adaptive tokenomics & LLM)   │
│  ├─ /ws/remote/host      (Mobile remote relay)         │
│  └─ /ws/remote/voice     (Server-side Voice Director)  │
└────────────────────────────────────────────────────────┘
```

## Security Model (Auditable by Design)

- **Zero plaintext secrets on disk**: Session JWTs, per-session signing keys, and optional BYOK keys are stored in the OS Keychain (`company.oneai.harness`).
- **Kernel-enforced bash sandbox**: Every agent command runs inside macOS Seatbelt (`sandbox-exec`) blocking reads/writes to keys and logins (such as `~/.ssh`, `~/.aws`, `~/.config/gh`, `~/Library/Keychains` and browser data) and harness settings, opening other apps, and changes to what runs outside the sandbox later (such as `~/.zshrc` and `~/.gitconfig`), while enforcing read-only access on attached reference folders.
- **Real-time secret redaction**: Private keys, API keys, GitHub PATs, AWS keys, and JWTs are scrubbed before tool output reaches transcripts or the cloud.
- **Per-session cryptographic signing**: Authenticated requests to One AI Cloud are signed with a server-issued per-session 256-bit HMAC key (`X-OneAI-Timestamp`, `X-OneAI-Nonce`, `X-OneAI-Signature`) over TLS 1.3 with Google Trust Services SPKI pinning.
- **Zero open ports for Mobile Remote**: Pairing connects outbound over TLS WebSocket to One AI Remote Relay with a strict allowlist of thread actions and 1-click phone revocation directly from the desktop app.

---

## Building From Source

### Prerequisites
- macOS 13+ (Apple Silicon or Intel)
- Rust toolchain (`rustup`, stable)
- Node.js 20+ and `pnpm`

### Development
```bash
pnpm install
cd src-tauri && cargo test && cd ..
pnpm tauri dev
```

### Signed macOS `.app` & `.dmg` Release
```bash
COREPACK_ENABLE_DOWNLOAD_PROMPT=0 bash scripts/release-macos.sh
```

Set `APPLE_SIGNING_IDENTITY` (or have a `Developer ID Application` certificate in your login keychain) to produce a Hardened Runtime signed bundle, and optionally `APPLE_NOTARY_PROFILE` to notarize and staple the `.dmg`.

---

## License

Licensed under the [Apache License, Version 2.0](./LICENSE).
