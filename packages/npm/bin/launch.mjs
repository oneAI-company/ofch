#!/usr/bin/env node
/**
 * Starts the native `ofch` that ships in this package. Computers without a native build get the simple
 * JavaScript client in `ofch.mjs`.
 */

import fs from "node:fs";
import { constants } from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "linux-arm64": "aarch64-unknown-linux-gnu",
};
const here = path.dirname(fileURLToPath(import.meta.url));

function nativeBinary() {
  const target = TARGETS[`${process.platform}-${process.arch}`];
  const file = target && path.join(here, "..", "vendor", target, "ofch");
  if (!file || !fs.existsSync(file)) return null;
  try {
    fs.accessSync(file, fs.constants.X_OK);
  } catch {
    try {
      fs.chmodSync(file, 0o755);
    } catch {
      return null;
    }
  }
  // Alpine and older Linux systems lack the C library that the binary needs
  if (process.platform === "linux" && spawnSync(file, ["--version"], { stdio: "ignore" }).status !== 0) return null;
  return file;
}

/** The native client shows the update command that fits this. */
function installedWith() {
  const where = here.replaceAll("\\", "/") + "/";
  if (where.includes("/_npx/")) return "npx";
  if (where.includes("/.bun/")) return "bun";
  if (/\/\.?pnpm\//.test(where)) return "pnpm";
  return "npm";
}

const args = process.argv.slice(2);
const native = nativeBinary();
if (native) {
  const child = spawn(native, args, { stdio: "inherit", env: { ...process.env, OFCH_INSTALLED_WITH: installedWith() } });
  // The terminal sends Ctrl+C to the native client too, and it decides what to do
  process.on("SIGINT", () => {});
  for (const signal of ["SIGTERM", "SIGHUP"]) process.on(signal, () => child.kill(signal));
  child.on("error", (err) => {
    console.error(`Could not start ofch: ${err.message}`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => process.exit(code ?? 128 + (constants.signals[signal] || 0)));
} else {
  if (process.stderr.isTTY && !args.includes("--json")) {
    console.error("There is no native ofch for this computer yet. This simple version has no sandbox, skills, MCP or undo.");
  }
  await import("./ofch.mjs");
}
