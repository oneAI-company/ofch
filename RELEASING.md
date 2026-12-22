# Releasing OFCH

Merging into `main` publishes nothing. Pushing a version tag such as `v0.3.0` does.

Use the release skill in [`.skills/release`](.skills/release/SKILL.md) (`/release` in Claude Code). It writes the notes, raises the version, and pushes the tag. By hand, the same steps are:

```bash
# 1. Add a "## 0.3.0" section with one to four short lines at the top of CHANGELOG.md
node scripts/release.mjs set 0.3.0     # writes the version everywhere
node scripts/release.mjs check 0.3.0   # fails if a version or the notes are wrong
# 2. Merge into main, then tag that commit
git fetch origin && git tag -a v0.3.0 -m v0.3.0 origin/main && git push origin v0.3.0
```

## What the tag does

`.github/workflows/publish.yml` first repeats the check. If a version number does not match the tag or the notes are missing, nothing is published. Then it:

1. creates a draft GitHub release with the notes from `CHANGELOG.md`,
2. builds the native CLI and publishes the packages. npm and PyPI wait for the build, because they contain it:

   | Registry | Package | Directory |
   |---|---|---|
   | **npm** | `@oneai-company/ofch` | `packages/npm/` |
   | **PyPI** | `ofch` | `packages/python/` |
   | **crates.io** | `ofch-core`, then `ofch` | `crates/ofch-core/`, `packages/rust/` |

3. adds the CLI downloads and builds the Mac app (`release-macos.yml`), which is signed, notarized by Apple and packed for in-app updates,
4. adds checksums and publishes the release, but only when every download is there. Until then the "latest" links keep serving the previous version.

npm and PyPI use Trusted Publishing, so there is no token to store. crates.io uses the `CARGO_REGISTRY_TOKEN` secret.

**Last step:** refresh the update feed on `oneai.company/updates/`. Until then nobody is told about the release.

## Signing

The certificate, the Apple notary key and the update key are in Google Secret Manager. Google Cloud only hands them to `release-macos.yml` in this repository, and only for a pushed `v*` tag.

Installed desktop apps only accept updates signed with the update key. If that key is lost or replaced, they can't be updated any more.

If GitHub has no Mac runner available, build on a Mac with access to the secrets and upload the files to the draft release:

```bash
cd apps/desktop && bash scripts/with-release-secrets.sh bash scripts/release-macos.sh
```

## Publishing a single registry again

```bash
gh workflow run publish.yml --repo oneAI-company/ofch --ref v0.3.0 -f target=npm
# target choices: all | npm | pypi | crates | binaries
```
