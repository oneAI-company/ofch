#!/usr/bin/env node
// Version numbers and release notes for a release. Used by the release skill, the GitHub workflows and
// apps/desktop/scripts/release-macos.sh.
//
//   node scripts/release.mjs next [major|minor|patch]   print the next version
//   node scripts/release.mjs set 0.3.0                  write the version everywhere
//   node scripts/release.mjs check 0.3.0                fail unless versions and notes are ready
//   node scripts/release.mjs notes 0.3.0                print the notes from CHANGELOG.md
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = process.env.OFCH_RELEASE_ROOT || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
// The desktop update card shows four short lines.
const MAX_NOTES = 4;
const MAX_NOTE_CHARS = 60;

const V = "(\\d+\\.\\d+\\.\\d+)";
const lockEntry = (name) => ["Cargo.lock", `^name = "${name}"\\nversion = "${V}"`];
/** Every place that carries the version: file and a pattern whose only group is the version. */
const PLACES = [
  ["packages/npm/package.json", `^  "version": "${V}"`],
  ["packages/npm/bin/ofch.mjs", `^const VERSION = "${V}"`],
  ["packages/python/pyproject.toml", `^version = "${V}"`],
  ["packages/python/src/ofch/__init__.py", `^__version__ = "${V}"`],
  ["packages/rust/Cargo.toml", `^version = "${V}"`],
  ["packages/rust/Cargo.toml", `^ofch-core = \\{ version = "${V}"`],
  ["crates/ofch-core/Cargo.toml", `^version = "${V}"`],
  ["apps/desktop/package.json", `^  "version": "${V}"`],
  ["apps/desktop/src-tauri/Cargo.toml", `^version = "${V}"`],
  ["apps/desktop/src-tauri/tauri.conf.json", `^  "version": "${V}"`],
  lockEntry("ofch"),
  lockEntry("ofch-core"),
  lockEntry("oneai-harness"),
];

const read = (file) => readFileSync(path.join(ROOT, file), "utf8");

function fail(message) {
  console.error(`release: ${message}`);
  process.exit(1);
}

function findVersion([file, pattern]) {
  const hits = [...read(file).matchAll(new RegExp(pattern, "gm"))];
  if (hits.length !== 1) fail(`expected one version in ${file} for ${pattern}, found ${hits.length}`);
  return hits[0];
}

function parse(version) {
  if (!/^\d+\.\d+\.\d+$/.test(version || "")) fail(`"${version ?? ""}" is not a version like 0.3.0`);
  return version.split(".").map(Number);
}

function compare(a, b) {
  const [x, y] = [parse(a), parse(b)];
  return x[0] - y[0] || x[1] - y[1] || x[2] - y[2];
}

/** The packages can be ahead of the last tag, so the next version builds on the highest one. */
function currentVersion() {
  const tags = execFileSync("git", ["tag", "-l", "v*"], { cwd: ROOT, encoding: "utf8" })
    .split("\n")
    .map((t) => t.slice(1))
    .filter((t) => /^\d+\.\d+\.\d+$/.test(t));
  return [...PLACES.map((p) => findVersion(p)[1]), ...tags].sort(compare).at(-1);
}

function notesFor(version) {
  parse(version);
  const sections = read("CHANGELOG.md").split(/^## /m).slice(1);
  const section = sections.find((s) => s.split("\n", 1)[0].trim() === version);
  if (!section) fail(`CHANGELOG.md has no "## ${version}" section`);
  const lines = section.split("\n").slice(1).map((l) => l.trim()).filter(Boolean);
  const problems = [];
  if (lines.length < 1 || lines.length > MAX_NOTES) problems.push(`needs 1 to ${MAX_NOTES} lines, has ${lines.length}`);
  for (const line of lines) {
    if (!line.startsWith("- ")) problems.push(`must start with "- ": ${line}`);
    else if (line.length - 2 > MAX_NOTE_CHARS) problems.push(`is over ${MAX_NOTE_CHARS} characters: ${line}`);
  }
  if (problems.length) fail(`CHANGELOG.md ${version}:\n  ${problems.join("\n  ")}`);
  return lines.join("\n");
}

const [command, arg] = process.argv.slice(2);
switch (command) {
  case "next": {
    const [major, minor, patch] = parse(currentVersion());
    const next = { major: [major + 1, 0, 0], minor: [major, minor + 1, 0], patch: [major, minor, patch + 1] }[arg || "minor"];
    if (!next) fail(`"${arg}" is not major, minor or patch`);
    console.log(next.join("."));
    break;
  }
  case "set": {
    const current = currentVersion();
    if (compare(arg, current) <= 0) fail(`${arg} is not newer than ${current}`);
    for (const place of PLACES) {
      const hit = findVersion(place);
      const text = read(place[0]);
      const at = hit.index + hit[0].lastIndexOf(hit[1]);
      writeFileSync(path.join(ROOT, place[0]), text.slice(0, at) + arg + text.slice(at + hit[1].length));
    }
    console.log(`Set ${PLACES.length} versions to ${arg}`);
    break;
  }
  case "check": {
    parse(arg);
    const wrong = PLACES.map((p) => [p[0], findVersion(p)[1]]).filter(([, v]) => v !== arg);
    if (wrong.length) fail(`these are not ${arg}:\n  ${wrong.map(([f, v]) => `${f}: ${v}`).join("\n  ")}`);
    notesFor(arg);
    console.log(`Ready to release ${arg}`);
    break;
  }
  case "notes":
    console.log(notesFor(arg));
    break;
  default:
    fail("use next, set, check or notes");
}
