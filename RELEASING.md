# Releasing OFCH

This repository publishes three thin CLI packages from one monorepo via `.github/workflows/publish.yml`:

| Registry | Package | Directory | Install |
|---|---|---|---|
| **npm** | `@oneai-company/ofch` | `packages/npm/` | `npm i -g @oneai-company/ofch` |
| **PyPI** | `ofch` | `packages/python/` | `uvx ofch` / `pipx install ofch` |
| **crates.io** | `ofch` | `packages/rust/` | `cargo install ofch` |
| **crates.io** | `ofch-core` (library used by `ofch`) | `crates/ofch-core/` | – |

## Cutting a New Version (`vX.Y.Z`)

1. Bump the version consistently across all three packages:
   - `packages/npm/package.json` (`version`) and `packages/npm/bin/ofch.mjs` (`VERSION`)
   - `packages/python/pyproject.toml` (`version`) and `packages/python/src/ofch/__init__.py` (`__version__`)
   - `packages/rust/Cargo.toml` (`version` **and** the `ofch-core` dependency version), `crates/ofch-core/Cargo.toml` (`version`), then update the root `Cargo.lock` via `cargo check`
   - `apps/desktop/src-tauri/Cargo.toml` and `apps/desktop/src-tauri/tauri.conf.json` (`version`) for the desktop app

   Always bump `ofch-core` when its code changed: an already published version is skipped, not replaced.
2. Verify all three locally:
   ```bash
   node packages/npm/bin/ofch.mjs --version
   (cd packages/npm && npm pack --dry-run)

   PYTHONPATH=packages/python/src python3 -m ofch --version
   (cd packages/python && python3 -m build)

   cargo test -p ofch-core -p ofch && cargo package --allow-dirty -p ofch-core -p ofch
   ```
3. Commit and merge to `main`, then create and push an annotated tag:
   ```bash
   git tag -a vX.Y.Z -m "vX.Y.Z"
   git push origin vX.Y.Z
   ```
4. Pushing `v*` triggers `.github/workflows/publish.yml` to publish to **npm**, **PyPI** (OIDC Trusted Publishing), and **crates.io** (`ofch-core` first, then `ofch`), and to attach native binaries to the GitHub release. It also triggers `.github/workflows/release-macos.yml`, which builds the desktop app (signed and notarized when the Apple secrets are set).

## Desktop Update Package

Installed desktop apps update themselves. They only accept packages signed with the update key, which is kept in the company secret store and never in this repository. If that key is lost, installed apps can't be updated any more.

1. Build with the key and a short list of changes, one per line. The first four are shown in the app:
   ```bash
   TAURI_SIGNING_PRIVATE_KEY="$KEY" UPDATE_NOTES=$'First change\nSecond change' pnpm --dir apps/desktop release:macos
   ```
2. Upload the `.dmg` and both files from `target/release/bundle/updater/` (`ofch-desktop-<arch>.app.tar.gz` and `desktop.json`) to the `vX.Y.Z` release.
3. Refresh the update feed on `oneai.company/updates/`. Until then nobody is told about the release. Do this for CLI releases too: the feed is where all three CLIs look for new versions.

## Publishing a Single Registry Target

To re-run only one registry without re-publishing the others, trigger the workflow manually with a target input:

```bash
gh workflow run publish.yml --repo oneAI-company/ofch -f target=npm
# target choices: all | npm | pypi | crates | binaries
```
