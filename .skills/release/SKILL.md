---
name: release
description: Release a new version of ofch. Raises the version everywhere, writes a short CHANGELOG.md entry from what changed since the last release, and pushes the version tag that publishes the CLIs and the Mac app. Use only when the user asks for a release, for example "/release", "/release patch" or "/release 0.4.0".
---

# Release ofch

Pushing the tag publishes to npm, PyPI and crates.io, builds and signs the Mac app, and creates the GitHub release. A published version can never be changed or reused, so stop and ask if anything below does not add up.

An argument sets the version: `major`, `minor`, `patch` or an exact number. Without one, choose `minor` if users get something new and `patch` if there are only fixes.

## 1. Start clean

```bash
git fetch origin --tags && git status --short && git log --oneline origin/main -1
```

Work in a new branch from `origin/main`. If the working tree has other changes, use a separate worktree and leave them alone.

## 2. See what changed

```bash
LAST=$(git describe --tags --abbrev=0 --match 'v*' origin/main)
git log --format='%h %s' "$LAST..origin/main"
git diff --stat "$LAST..origin/main"
```

Read the diffs behind the commits you want to mention. Commit titles alone are not reliable. Changes already listed in `CHANGELOG.md` under a newer version than `$LAST` were released before: leave them out. If nothing changed for users, say so and stop.

## 3. Write the notes

Add a section at the top of `CHANGELOG.md`, above the newest one:

```markdown
## 0.3.0

- Twelve themes and your own custom palettes
- The desktop app now updates itself
```

These lines appear in the desktop update card and on the GitHub release page:

- One to four lines, at most 60 characters each. Most important first.
- Say what the user can now do or what works again, in plain words. No commit hashes, file names or internal names.
- Leave out refactoring, tests, docs and build changes. Combine small fixes into one line.
- Only list what really shipped.
- This repository is public. Never describe how the hosted service saves cost.

## 4. Raise the version

```bash
VERSION=$(node scripts/release.mjs next minor)   # or the exact number
node scripts/release.mjs set "$VERSION"
node scripts/release.mjs check "$VERSION"
cargo test --locked -p ofch-core -p ofch
```

`check` must pass. It compares every version number and the notes. GitHub runs it again on the tag and publishes nothing if it fails.

## 5. Merge, then tag

Show the user the version and the notes. Then commit as `chore: release vX.Y.Z`, open a pull request, wait for any checks and review comments, and merge it.

Tag the merged commit on `main`, never the branch:

```bash
git fetch origin && git show "origin/main:CHANGELOG.md" | grep -q "^## $VERSION$" \
  && git tag -a "v$VERSION" -m "v$VERSION" origin/main && git push origin "v$VERSION"
```

## 6. Check the result

Watch the "Publish OFCH Packages" run for the tag until it ends, then look at what users really get:

```bash
npm view @oneai-company/ofch version
curl -s https://pypi.org/pypi/ofch/json | node -p 'JSON.parse(require("fs").readFileSync(0)).info.version'
curl -s -A ofch-release https://crates.io/api/v1/crates/ofch | node -p 'JSON.parse(require("fs").readFileSync(0)).crate.max_version'
```

npm reviews new versions, so it can take a few minutes. The Mac app needs the longest: it is built, checked by Apple and uploaded. The GitHub release stays a draft until every download is there, so nobody sees a half finished one.

If a job fails, report the error. When the cause is outside the code, such as a busy runner, rerun it with `gh run rerun RUN_ID --failed`. Never move or reuse a tag: fix code problems in a new patch release.

## 7. Tell users

The CLIs and the desktop app only announce the version once the update feed on `oneai.company/updates/` is refreshed. That happens in a different, private repository. Tell the user it is the last step and offer to do it if you have access.
