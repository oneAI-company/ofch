#!/usr/bin/env node
/**
 * OFCH - Thin local executor CLI for One AI Company Cloud.
 * Zero proprietary prompts, thresholds, or compaction algorithms live in this client;
 * every turn orchestrates via POST /api/v1/agent/step with per-session HMAC-SHA256 signing.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { spawn, spawnSync } from "node:child_process";
import { isDeepStrictEqual } from "node:util";

const VERSION = "0.11.0";
const DEFAULT_API_URL = "https://ofch.oneai.company";
const DEFAULT_MODEL = "gemini-4-neon";
const DEFAULT_MAX_TURNS = 40;
const MAX_OUTPUT_CHARS = 12_000;
const MAX_BASH_OUTPUT_CHARS = 128_000;
const MAX_OUTPUT_BYTES = 8 * 1024 * 1024;

// How a run ended, and the exit code of a one-shot run. `limit` is `--max-cost` or `--max-turns`. An `incomplete`
// answer is shown, but the model could not finish it.
const EXIT_CODES = { finished: 0, failed: 1, incomplete: 1, limit: 3, cancelled: 130 };

// --- Terminal styling & Halftone Themes (light- & dark-terminal safe) ---
const IS_TTY = Boolean(process.stdout.isTTY);
const IS_ERR_TTY = Boolean(process.stderr.isTTY);
const USE_COLOR = IS_TTY && !process.env.NO_COLOR && process.env.TERM !== "dumb";
const USE_ERR_COLOR = IS_ERR_TTY && !process.env.NO_COLOR && process.env.TERM !== "dumb";

const THEMES = {
  pine: {
    label: "pine",
    desc: "One AI signature emerald (default)",
    accent: "38;2;27;107;78",
    badgeBg: "48;2;27;77;62",
    halftone: [
      null,
      [215, 236, 227],
      [167, 217, 198],
      [92, 179, 146],
      [41, 134, 99],
      [20, 83, 61],
    ],
    lightFg: "38;2;225;250;240",
    darkFg: "38;2;20;70;52",
  },
  ice: {
    label: "ice",
    desc: "Glacier cyan halftone (butterfly)",
    accent: "38;2;14;116;144",
    badgeBg: "48;2;12;74;110",
    halftone: [
      null,
      [224, 242, 254],
      [186, 230, 253],
      [125, 211, 252],
      [56, 189, 248],
      [3, 105, 161],
    ],
    lightFg: "38;2;240;249;255",
    darkFg: "38;2;12;74;110",
  },
  amber: {
    label: "amber",
    desc: "Warm terracotta halftone (koi)",
    accent: "38;2;180;83;9",
    badgeBg: "48;2;124;45;18",
    halftone: [
      null,
      [255, 237, 213],
      [254, 215, 170],
      [253, 186, 116],
      [251, 146, 60],
      [194, 65, 12],
    ],
    lightFg: "38;2;255;247;237",
    darkFg: "38;2;124;45;18",
  },
  wine: {
    label: "wine",
    desc: "Dark peony rose halftone",
    accent: "38;2;157;23;77",
    badgeBg: "48;2;80;7;36",
    halftone: [
      null,
      [252, 231, 243],
      [251, 207, 232],
      [249, 168, 212],
      [244, 114, 182],
      [157, 23, 77],
    ],
    lightFg: "38;2;253;242;248",
    darkFg: "38;2;131;24;67",
  },
};

function configDir() {
  const base = process.env.XDG_CONFIG_HOME || path.join(os.homedir(), ".config");
  return path.join(base, "ofch");
}

const VALID_SESSION_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;

function isValidSessionId(id) {
  return typeof id === "string" && VALID_SESSION_ID_RE.test(id);
}

/**
 * Validate an external HTTP(S) URL before opening in a browser or sending credentials.
 * Permits `https://` to any host, and `http://` strictly to loopback (`localhost`, `127.0.0.1`, `[::1]`)
 * when `allowLoopbackHttp` is true. Rejects userinfo, backslashes, control/whitespace chars, and shell metachars.
 */
function validateExternalHttpUrl(rawUrl, allowLoopbackHttp = false) {
  if (typeof rawUrl !== "string" || rawUrl.length === 0) {
    throw new Error("URL must not be empty.");
  }
  if (/[\u0000-\u001f\u007f\s\\"'`<>|^;]/.test(rawUrl)) {
    throw new Error("URL contains forbidden whitespace, control, or shell characters.");
  }
  if (rawUrl.includes("&&")) {
    throw new Error("URL contains forbidden `&&` sequence.");
  }
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new Error("Invalid URL format.");
  }
  if (parsed.username || parsed.password) {
    throw new Error("URL must not contain userinfo credentials.");
  }
  const schemeIdx = rawUrl.indexOf("://");
  if (schemeIdx >= 0) {
    const afterScheme = rawUrl.slice(schemeIdx + 3);
    const authority = afterScheme.split(/[/?#]/, 1)[0] || "";
    if (authority.includes("@")) {
      throw new Error("URL authority must not contain `@`.");
    }
  }
  const host = parsed.hostname;
  if (!host || !/^[A-Za-z0-9.\-:\[\]]+$/.test(host)) {
    throw new Error("URL host contains invalid characters.");
  }
  const isStrictLoopback = host === "localhost" || host === "127.0.0.1" || host === "[::1]";
  if (parsed.protocol === "https:") return rawUrl;
  if (parsed.protocol === "http:" && allowLoopbackHttp && isStrictLoopback) return rawUrl;
  if (parsed.protocol === "http:") {
    throw new Error("Only https:// URLs are allowed (non-loopback http:// is blocked).");
  }
  throw new Error(`Unsupported URL scheme \`${parsed.protocol}\`: only https:// is allowed.`);
}

/**
 * Atomically write a private file with 0600 permissions, rejecting symlinks and directories.
 */
function writePrivateFileAtomic(filePath, content) {
  try {
    const st = fs.lstatSync(filePath);
    if (st.isSymbolicLink() || st.isDirectory()) {
      throw new Error(`Refusing to write private file through symlink or directory: ${filePath}`);
    }
  } catch (err) {
    if (err?.code !== "ENOENT") throw err;
  }
  const parent = path.dirname(filePath);
  fs.mkdirSync(parent, { recursive: true, mode: 0o700 });
  const baseName = path.basename(filePath) || "private";
  let tmpPath = null;
  let fd = null;
  for (let attempt = 0; attempt < 8; attempt++) {
    const cand = path.join(parent, `.${baseName}.tmp-${process.pid}-${crypto.randomBytes(8).toString("hex")}`);
    try {
      fd = fs.openSync(cand, fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL, 0o600);
      tmpPath = cand;
      break;
    } catch (err) {
      if (err?.code === "EEXIST") continue;
      throw err;
    }
  }
  if (fd === null || tmpPath === null) {
    throw new Error("Could not allocate unique temporary file.");
  }
  try {
    const buf = Buffer.isBuffer(content) ? content : Buffer.from(String(content), "utf8");
    fs.writeFileSync(fd, buf);
    try {
      fs.fchmodSync(fd, 0o600);
    } catch {
      // Windows does not enforce POSIX mode bits via fchmod
    }
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    fd = null;
    try {
      const st = fs.lstatSync(filePath);
      if (st.isSymbolicLink() || st.isDirectory()) {
        throw new Error(`Refusing to write private file through symlink or directory: ${filePath}`);
      }
    } catch (err) {
      if (err?.code !== "ENOENT") throw err;
    }
    fs.renameSync(tmpPath, filePath);
    tmpPath = null;
  } finally {
    if (fd !== null) {
      try {
        fs.closeSync(fd);
      } catch {
        // ignore
      }
    }
    if (tmpPath !== null) {
      try {
        fs.unlinkSync(tmpPath);
      } catch {
        // ignore
      }
    }
  }
}

const SAFE_SANDBOX_ENV_EXACT = new Set([
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "SHELL",
  "TERM",
  "TERM_PROGRAM",
  "TERM_PROGRAM_VERSION",
  "COLORTERM",
  "NO_COLOR",
  "CLICOLOR",
  "CLICOLOR_FORCE",
  "FORCE_COLOR",
  "LANG",
  "LANGUAGE",
  "TZ",
  "TMPDIR",
  "TMP",
  "TEMP",
  "COLUMNS",
  "LINES",
  "PWD",
  "SHLVL",
  "EDITOR",
  "VISUAL",
  "PAGER",
  "CI",
  "RUSTUP_HOME",
  "CARGO_HOME",
  "VOLTA_HOME",
  "NVM_DIR",
  "FNM_DIR",
  "GOPATH",
  "GOROOT",
  "GOMODCACHE",
  "GOCACHE",
  "VIRTUAL_ENV",
  "CONDA_DEFAULT_ENV",
  "CONDA_PREFIX",
  "PYENV_ROOT",
  "PNPM_HOME",
  "BUN_INSTALL",
  "DENO_DIR",
  "JAVA_HOME",
  "ANDROID_HOME",
  "SDKROOT",
  "CC",
  "CXX",
  "CFLAGS",
  "CXXFLAGS",
  "LDFLAGS",
  "PKG_CONFIG_PATH",
  "MANPATH",
  "INFOPATH",
]);

const SAFE_WIN32_ENV_UPPER = new Set([
  "PATH",
  "SYSTEMROOT",
  "COMSPEC",
  "PATHEXT",
  "WINDIR",
  "USERPROFILE",
  "HOMEDRIVE",
  "HOMEPATH",
  "APPDATA",
  "LOCALAPPDATA",
  "PROGRAMFILES",
  "PROGRAMFILES(X86)",
  "COMMONPROGRAMFILES",
  "OS",
  "PROCESSOR_ARCHITECTURE",
  "NUMBER_OF_PROCESSORS",
  "MSYSTEM",
  "TEMP",
  "TMP",
]);

function isSafeSandboxEnvKey(key) {
  if (SAFE_SANDBOX_ENV_EXACT.has(key) || key.startsWith("LC_") || key.startsWith("XDG_")) {
    return true;
  }
  if (process.platform === "win32" && SAFE_WIN32_ENV_UPPER.has(key.toUpperCase())) {
    return true;
  }
  return false;
}

function buildSandboxedEnv(extra = {}) {
  const clean = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined && isSafeSandboxEnvKey(k)) {
      clean[k] = v;
    }
  }
  clean.NPM_CONFIG_USERCONFIG = "/dev/null";
  clean.GIT_TERMINAL_PROMPT = "0";
  clean.PYTHONUNBUFFERED = "1";
  return { ...clean, ...extra };
}

const SECRET_REDACT_PATTERNS = [
  [/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g, "[REDACTED_SECRET]"],
  [/\bsk-ant-[A-Za-z0-9_-]{12,}/g, "[REDACTED_SECRET]"],
  [/\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bsk-[A-Za-z0-9_-]{24,}/g, "[REDACTED_SECRET]"],
  [/\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})/g, "[REDACTED_SECRET]"],
  [/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, "[REDACTED_SECRET]"],
  [/\bABSK[A-Za-z0-9+/=_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bAIza[0-9A-Za-z_-]{20,}/g, "[REDACTED_SECRET]"],
  [/\bAQ\.[A-Za-z0-9_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bya29\.[0-9A-Za-z_.-]{20,}/g, "[REDACTED_SECRET]"],
  [/\b(?:sk|rk)_(?:org_)?(?:live|test)_[0-9A-Za-z]{12,}/g, "[REDACTED_SECRET]"],
  [/\bpk_live_[A-Za-z0-9_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bwhsec_[A-Za-z0-9_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bre_[A-Za-z0-9]{8}_[A-Za-z0-9]{16,}\b/g, "[REDACTED_SECRET]"],
  [/\bre_[A-Za-z0-9]{16,}\b/g, "[REDACTED_SECRET]"],
  [/\boneai_gw_[A-Za-z0-9_-]{16,}/g, "[REDACTED_SECRET]"],
  [/\bnpm_[A-Za-z0-9]{30,}/g, "[REDACTED_SECRET]"],
  [/\bxox[baprs]-[0-9A-Za-z-]{10,}/g, "[REDACTED_SECRET]"],
  [/\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/g, "[REDACTED_SECRET]"],
  [/\bBearer[ \t]+[A-Za-z0-9_.\-/+=]{24,}/g, "Bearer [REDACTED_SECRET]"],
];

function redactSecrets(input) {
  let out = String(input ?? "");
  for (const [re, repl] of SECRET_REDACT_PATTERNS) {
    out = out.replace(re, repl);
  }
  return out;
}

const SAFE_GIT_CONFIG_ARGS = [
  "-c", "core.fsmonitor=false",
  "-c", "core.hooksPath=/dev/null",
  "-c", "diff.external=",
  "-c", "core.pager=cat",
  "-c", "protocol.ext.allow=never",
  "-c", "protocol.file.allow=never",
  "-c", "core.sshCommand=/bin/false",
  "-c", "credential.helper=",
  "-c", "filter.lfs.clean=",
  "-c", "filter.lfs.smudge=",
  "-c", "filter.lfs.process=",
];

function runSafeGitSync(args, cwd, timeout) {
  return spawnSync("git", [...SAFE_GIT_CONFIG_ARGS, ...args], {
    cwd,
    encoding: "utf8",
    timeout,
    env: buildSandboxedEnv({ GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" }),
  });
}

function loadConfig() {
  try {
    const raw = fs.readFileSync(path.join(configDir(), "config.json"), "utf8");
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function saveConfig(patch) {
  const next = { ...loadConfig(), ...patch };
  writePrivateFileAtomic(path.join(configDir(), "config.json"), JSON.stringify(next, null, 2) + "\n");
  return next;
}

let activeThemeName = (() => {
  const t = loadConfig().theme;
  return t && THEMES[t] ? t : "pine";
})();
const currentTheme = () => THEMES[activeThemeName] || THEMES.pine;

const s = (code, text, enabled = USE_COLOR) => (enabled ? `\x1b[${code}m${text}\x1b[0m` : String(text));
const bold = (t, c = USE_COLOR) => s("1", t, c);
const dim = (t, c = USE_COLOR) => s("2", t, c);
const underline = (t, c = USE_COLOR) => s("4", t, c);
const accent = (t, c = USE_COLOR) => s(currentTheme().accent, t, c);
const green = (t, c = USE_COLOR) => s("32", t, c);
const amber = (t, c = USE_COLOR) => s("33", t, c);
const red = (t, c = USE_COLOR) => s("31", t, c);
const cyan = (t, c = USE_COLOR) => s("36", t, c);
const badge1 = (c = USE_COLOR) => (c ? `\x1b[${currentTheme().badgeBg}m\x1b[97m\x1b[1m 1 \x1b[0m` : "[1]");

// --- Numbered Halftone Matrix Art ("1" emblem + shimmering thinking bar) ---
const HALFTONE_ONE = [
  "00135620",
  "02589840",
  "01369830",
  "00049820",
  "00039820",
  "01479962",
];

function halftoneCell(level, digit, enabled = USE_COLOR) {
  if (!level) return "  ";
  if (!enabled) return level >= 5 ? `${digit} ` : "· ";
  const theme = currentTheme();
  const bucket = Math.min(5, Math.ceil(level / 2));
  const [r, g, b] = theme.halftone[bucket];
  const fg = bucket >= 4 ? theme.lightFg : theme.darkFg;
  return `\x1b[48;2;${r};${g};${b}m\x1b[${fg}m${digit} \x1b[0m`;
}

function renderHalftoneEmblem(seed = 0, enabled = USE_COLOR) {
  return HALFTONE_ONE.map((row, r) =>
    row
      .split("")
      .map((ch, c) => {
        const lvl = Number(ch);
        if (!lvl) return "  ";
        const digit = (lvl + r * 3 + c * 7 + seed) % 10;
        return halftoneCell(lvl, digit, enabled);
      })
      .join(""),
  );
}

function hyperlink(url, label = url, enabled = USE_COLOR) {
  if (!enabled) return label;
  return `\x1b]8;;${url}\x07${underline(accent(label, true), true)}\x1b]8;;\x07`;
}

function openBrowser(url) {
  try {
    validateExternalHttpUrl(url, true);
    let cmd;
    let args;
    if (process.platform === "darwin") {
      cmd = "open";
      args = [url];
    } else if (process.platform === "win32") {
      cmd = "rundll32.exe";
      args = ["url.dll,FileProtocolHandler", url];
    } else {
      cmd = "xdg-open";
      args = [url];
    }
    const child = spawn(cmd, args, { detached: true, stdio: "ignore" });
    child.on("error", () => {});
    child.unref();
    return true;
  } catch {
    return false;
  }
}

function startSpinner(text, stream = process.stderr, silent = false) {
  const tty = !silent && Boolean(stream.isTTY) && !process.env.NO_COLOR && process.env.TERM !== "dumb";
  let tick = 0;
  let currentText = text;
  const startedAt = Date.now();
  if (!tty) {
    return {
      update(next) {
        currentText = next;
      },
      stop(finalLine) {
        if (!silent && finalLine) stream.write(`${finalLine}\n`);
      },
    };
  }
  const render = () => {
    const secs = Math.floor((Date.now() - startedAt) / 1000);
    const suffix = secs >= 2 ? dim(` (${secs}s)`, true) : "";
    let bar = "";
    for (let i = 0; i < 6; i++) {
      const wave = Math.sin((tick - i) * 0.65);
      const lvl = Math.max(1, Math.min(9, Math.round((wave + 1) * 4.2 + 1)));
      const digit = (lvl + tick + i * 3) % 10;
      bar += halftoneCell(lvl, digit, true);
    }
    tick++;
    stream.write(`\r\x1b[2K${bar} ${currentText}${suffix}`);
  };
  render();
  const timer = setInterval(render, 110);
  return {
    update(next) {
      currentText = next;
    },
    stop(finalLine) {
      clearInterval(timer);
      stream.write("\r\x1b[2K");
      if (finalLine) stream.write(`${finalLine}\n`);
    },
  };
}

function stripAnsi(str) {
  return String(str).replace(/\x1b\]8;;.*?\x07/g, "").replace(/\x1b\[[0-9;]*m/g, "");
}

function truncateVisible(str, maxCols) {
  if (stripAnsi(str).length <= maxCols) return str;
  // Walk string preserving ANSI escape codes until visible length hits maxCols - 1
  let out = "";
  let vis = 0;
  let i = 0;
  while (i < str.length && vis < maxCols - 1) {
    if (str[i] === "\x1b") {
      const m = str.slice(i).match(/^\x1b(?:\]8;;[^\x07]*\x07|\[[0-9;]*m)/);
      if (m) {
        out += m[0];
        i += m[0].length;
        continue;
      }
    }
    out += str[i++];
    vis++;
  }
  return out + "…" + (USE_COLOR ? "\x1b[0m" : "");
}

function drawBox(lines) {
  const maxCols = Math.max(48, (process.stdout.columns || 90) - 6);
  const clipped = lines.map((l) => truncateVisible(l, maxCols));
  const width = Math.min(maxCols, Math.max(46, ...clipped.map((l) => stripAnsi(l).length)));
  const top = dim(`╭${"─".repeat(width + 2)}╮`);
  const bot = dim(`╰${"─".repeat(width + 2)}╯`);
  const body = clipped.map((l) => {
    const pad = Math.max(0, width - stripAnsi(l).length);
    return `${dim("│")} ${l}${" ".repeat(pad)} ${dim("│")}`;
  });
  return [top, ...body, bot].join("\n");
}

/**
 * ANSI-aware word wrap with optional hanging indent for bullets/paragraphs.
 */
function wrapAnsiLine(str, maxWidth, firstPrefix = "", contPrefix = "") {
  const words = str.split(/(\s+)/);
  const lines = [];
  let cur = firstPrefix;
  let curLen = stripAnsi(firstPrefix).length;
  const contLen = stripAnsi(contPrefix).length;

  for (const token of words) {
    if (!token) continue;
    const tokLen = stripAnsi(token).length;
    const isSpace = /^\s+$/.test(token);
    if (isSpace) {
      if (curLen > (lines.length === 0 ? stripAnsi(firstPrefix).length : contLen)) {
        cur += " ";
        curLen += 1;
      }
      continue;
    }
    if (curLen + tokLen > maxWidth && curLen > (lines.length === 0 ? stripAnsi(firstPrefix).length : contLen)) {
      lines.push(cur.trimEnd());
      cur = contPrefix + token;
      curLen = contLen + tokLen;
    } else {
      cur += token;
      curLen += tokLen;
    }
  }
  if (cur.trim().length > 0 || lines.length === 0) {
    lines.push(cur.trimEnd());
  }
  return lines;
}

/**
 * Render a parsed markdown table as a real Unicode bordered grid with
 * multi-line cell wrapping across the full terminal width (falling back to
 * vertical cards only on very narrow terminals).
 */
function renderMarkdownTable(rawRows, styleInline, tableWidth) {
  const splitRow = (line) =>
    line
      .trim()
      .replace(/^\|/, "")
      .replace(/\|$/, "")
      .split("|")
      .map((c) => c.trim());

  const parsed = rawRows.map(splitRow);
  const isSep = (cells) => cells.length > 0 && cells.every((c) => /^:?-{2,}:?$/.test(c));

  let headers = [];
  let dataRows = parsed;
  if (parsed.length >= 2 && isSep(parsed[1])) {
    headers = parsed[0];
    dataRows = parsed.slice(2).filter((r) => !isSep(r));
  }
  const colCount = Math.max(headers.length, ...dataRows.map((r) => r.length));
  if (colCount === 0) return [];

  const norm = (r) => Array.from({ length: colCount }, (_, i) => styleInline(r[i] || ""));
  const styledHeaders = headers.length ? norm(headers) : [];
  const styledRows = dataRows.map(norm);

  const borderOverhead = colCount * 3 + 1;
  const innerBudget = tableWidth - borderOverhead;

  // Only fall back to vertical cards if terminal is genuinely too narrow for a grid
  if (innerBudget < colCount * 8) {
    const out = [];
    for (const r of styledRows) {
      const title = r[0] || "";
      const badge = r[1] ? `  ${dim("·", true)} ${dim(stripAnsi(r[1]), true)}` : "";
      out.push(...wrapAnsiLine(`${bold(accent(stripAnsi(title), true), true)}${badge}`, tableWidth, `${accent("▪", true)} `, "  "));
      for (let c = 2; c < colCount; c++) {
        if (!stripAnsi(r[c]).trim()) continue;
        const lbl = headers[c] ? `${dim(`${headers[c]}:`, true)} ` : "";
        out.push(...wrapAnsiLine(`${lbl}${r[c]}`, tableWidth, "  ", "  "));
      }
      out.push("");
    }
    if (out.length > 0 && out[out.length - 1] === "") out.pop();
    return out;
  }

  // Compute natural column widths, then allocate proportionally to fit full terminal width
  const natural = Array.from({ length: colCount }, (_, c) =>
    Math.max(
      1,
      styledHeaders[c] ? stripAnsi(styledHeaders[c]).length : 0,
      ...styledRows.map((r) => stripAnsi(r[c]).length),
    ),
  );
  const sumNatural = natural.reduce((a, b) => a + b, 0);
  let widths;
  if (sumNatural <= innerBudget) {
    widths = natural;
  } else {
    // Keep compact columns (e.g. "#", "Category") at their natural width; wrap long prose columns
    const fixedLimit = Math.max(10, Math.floor(innerBudget / (colCount + 1)));
    widths = natural.slice();
    const flexIndices = [];
    let used = 0;
    for (let c = 0; c < colCount; c++) {
      if (natural[c] <= fixedLimit) {
        used += natural[c];
      } else {
        flexIndices.push(c);
      }
    }
    const remaining = Math.max(flexIndices.length * 8, innerBudget - used);
    const flexSum = flexIndices.reduce((a, c) => a + natural[c], 0) || 1;
    let assigned = 0;
    for (let k = 0; k < flexIndices.length; k++) {
      const c = flexIndices[k];
      if (k === flexIndices.length - 1) {
        widths[c] = Math.max(8, remaining - assigned);
      } else {
        const share = Math.max(8, Math.floor((remaining * natural[c]) / flexSum));
        widths[c] = share;
        assigned += share;
      }
    }
  }

  const padCell = (text, w) => {
    const vis = stripAnsi(text).length;
    if (vis > w) return truncateVisible(text, w);
    return text + " ".repeat(w - vis);
  };
  const border = (l, m, r) => dim(`${l}${widths.map((w) => "─".repeat(w + 2)).join(m)}${r}`, true);
  const renderGridRow = (cells, isHdr = false) => {
    const wrappedCols = cells.map((cell, i) => {
      const styled = isHdr ? bold(accent(stripAnsi(cell), true), true) : cell;
      return wrapAnsiLine(styled, widths[i]);
    });
    const height = Math.max(1, ...wrappedCols.map((lines) => lines.length));
    const rowLines = [];
    for (let ln = 0; ln < height; ln++) {
      const lineStr = wrappedCols
        .map((colLines, i) => padCell(colLines[ln] || "", widths[i]))
        .join(` ${dim("│", true)} `);
      rowLines.push(`${dim("│", true)} ${lineStr} ${dim("│", true)}`);
    }
    return rowLines;
  };

  const out = [border("┌", "┬", "┐")];
  if (styledHeaders.length) {
    out.push(...renderGridRow(styledHeaders, true));
    out.push(border("├", "┼", "┤"));
  }
  const hasMultilineRows = sumNatural > innerBudget;
  for (let rIdx = 0; rIdx < styledRows.length; rIdx++) {
    out.push(...renderGridRow(styledRows[rIdx], false));
    if (hasMultilineRows && rIdx < styledRows.length - 1) {
      out.push(border("├", "┼", "┤"));
    }
  }
  out.push(border("└", "┴", "┘"));
  return out;
}

/**
 * Lightweight zero-dependency terminal markdown renderer with proper bold+code
 * nesting, full-width multi-line tables, and word-wrapping with hanging bullet indents.
 */
function renderMarkdown(md, enabled = USE_COLOR) {
  if (!md) return "";
  if (!enabled) return md.trim();
  const termCols = process.stdout.columns || 100;
  const maxWidth = Math.max(56, termCols - 2);
  const lines = md.trim().split("\n");
  const out = [];
  let inCode = false;

  const styleCodeAndLinks = (text, isBold = false) => {
    const parts = text.split(/(`[^`]+`)/g);
    return parts
      .map((seg) => {
        if (seg.startsWith("`") && seg.endsWith("`") && seg.length >= 2) {
          const inner = seg.slice(1, -1);
          return isBold ? bold(accent(inner, true), true) : accent(inner, true);
        }
        const linked = seg
          .replace(/\[([^\]]+)\]\((https?:\/\/[^)]+)\)/g, (_, lbl, url) => hyperlink(url, lbl, true))
          .replace(/(^|[\s(])\*([^*\n]+?)\*(?=[\s).,;:!?]|$)/g, (_, pre, inner) => `${pre}${s("3", inner, true)}`);
        return isBold ? bold(linked, true) : linked;
      })
      .join("");
  };

  const styleInline = (line) => {
    const boldParts = line.split(/(\*\*[^*\n]+?\*\*)/g);
    return boldParts
      .map((seg) => {
        if (seg.startsWith("**") && seg.endsWith("**") && seg.length > 4) {
          return styleCodeAndLinks(seg.slice(2, -2), true);
        }
        return styleCodeAndLinks(seg, false);
      })
      .join("");
  };

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    if (raw.trim().startsWith("```")) {
      const lang = raw.trim().slice(3).trim();
      if (!inCode) {
        inCode = true;
        out.push(dim(`  ┌─${lang ? ` ${lang} ` : ""}────────────────────`, true));
      } else {
        inCode = false;
        out.push(dim("  └────────────────────────", true));
      }
      continue;
    }
    if (inCode) {
      out.push(`${dim("  │ ", true)}${raw}`);
      continue;
    }
    // Detect markdown table blocks (2+ consecutive lines containing `|`)
    if (/^\s*\|.*\|\s*$/.test(raw)) {
      const tableLines = [raw];
      while (i + 1 < lines.length && /^\s*\|.*\|\s*$/.test(lines[i + 1])) {
        tableLines.push(lines[++i]);
      }
      if (tableLines.length >= 2) {
        out.push(...renderMarkdownTable(tableLines, styleInline, maxWidth));
        continue;
      }
    }
    if (raw.trim() === "") {
      out.push("");
      continue;
    }
    if (/^\s*([-*_])\1{2,}\s*$/.test(raw)) {
      out.push(dim("─".repeat(Math.min(maxWidth, 60)), true));
      continue;
    }
    const hMatch = raw.match(/^(#{1,6})\s+(.*)$/);
    if (hMatch) {
      const level = hMatch[1].length;
      const styledHeading = level <= 2 ? bold(accent(hMatch[2], true), true) : bold(styleInline(hMatch[2]), true);
      out.push(styledHeading);
      continue;
    }
    if (/^\s*[-*]\s+/.test(raw)) {
      const indent = raw.match(/^(\s*)/)[1];
      const rest = raw.replace(/^\s*[-*]\s+/, "");
      out.push(`${indent}${accent("•", true)} ${styleInline(rest)}`);
      continue;
    }
    const numMatch = raw.match(/^(\s*)(\d+\.)\s+(.*)$/);
    if (numMatch) {
      const [, indent, num, rest] = numMatch;
      out.push(`${indent}${accent(num, true)} ${styleInline(rest)}`);
      continue;
    }
    if (/^\s*>\s?/.test(raw)) {
      out.push(`${dim("  │ ", true)}${dim(styleInline(raw.replace(/^\s*>\s?/, "")), true)}`);
      continue;
    }
    // Emit prose as logical lines (no hard `\n` wraps) so macOS Terminal reflows cleanly on window resize!
    out.push(styleInline(raw));
  }
  return out.join("\n");
}

function apiBaseUrl() {
  return (process.env.OFCH_API_URL || DEFAULT_API_URL).replace(/\/+$/, "");
}

function effectiveApiBaseUrl(sess = null) {
  const envUrl = String(process.env.OFCH_API_URL || "").trim().replace(/\/+$/, "");
  if (envUrl) return envUrl;
  const sessUrl = String(sess?.api_url || "").trim().replace(/\/+$/, "");
  return sessUrl || DEFAULT_API_URL;
}

function sessionPath() {
  return path.join(configDir(), "session.json");
}

function loadSession() {
  try {
    const raw = fs.readFileSync(sessionPath(), "utf8");
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : null;
  } catch {
    return null;
  }
}

function saveSession(data) {
  writePrivateFileAtomic(sessionPath(), JSON.stringify(data, null, 2) + "\n");
}

function clearSession() {
  try {
    fs.unlinkSync(sessionPath());
    return true;
  } catch {
    return false;
  }
}

async function revokeAndClearSession() {
  const s = loadSession();
  const token = String(s?.token || "").trim();
  if (token) {
    const base = effectiveApiBaseUrl(s);
    let validBase = false;
    try {
      validateExternalHttpUrl(base, true);
      validBase = true;
    } catch {
      validBase = false;
    }
    const reqPath = "/api/v1/auth/logout";
    const bodyBuf = Buffer.from("{}");
    const headers = {
      "Content-Type": "application/json",
      Authorization: `Bearer ${token}`,
      "X-OneAI-Client-Version": VERSION,
    };
    const signingKey = String(s?.signing_key || "").trim();
    if (signingKey) {
      const sig = signRequest("POST", reqPath, bodyBuf, signingKey);
      headers["X-OneAI-Timestamp"] = sig.timestamp;
      headers["X-OneAI-Nonce"] = sig.nonce;
      headers["X-OneAI-Signature"] = sig.signature;
    }
    if (validBase) {
      try {
        await fetch(`${base}${reqPath}`, {
          method: "POST",
          headers,
          body: bodyBuf,
          redirect: "error",
          signal: AbortSignal.timeout(5000),
        });
      } catch {
        // Offline best-effort revocation; always clear local session below.
      }
    }
  }
  return clearSession();
}

// --- Local CLI Session Persistence (for `ofch -c` / `--resume`) ---
function cliSessionsDir() {
  const home = process.env.ONEAI_OFCH_HOME || path.join(os.homedir(), ".one-ai-company-ofch");
  return path.join(home, "cli-sessions");
}

function makeSessionId() {
  return `cli-${Date.now().toString(36)}-${crypto.randomBytes(3).toString("hex")}`;
}

function persistCliSession(state, meta) {
  try {
    const dir = cliSessionsDir();
    const id = isValidSessionId(state.id) ? state.id : makeSessionId();
    state.id = id;
    const record = {
      id,
      cwd: meta.cwd,
      model: meta.model,
      effort: meta.effort,
      title: state.title || meta.title || "Untitled session",
      updated_at: new Date().toISOString(),
      spent_usd: state.spentUsd || 0,
      turns: state.totalTurns || 0,
      base_thinking_level: state.baseThinking || "",
      turn_state: state.turnState || {},
      contents: state.contents || [],
    };
    const file = path.join(dir, `${id}.json`);
    writePrivateFileAtomic(file, JSON.stringify(record, null, 2) + "\n");
  } catch {
    // non-fatal persistence error
  }
}

function listCliSessions(limit = 15) {
  try {
    const dir = cliSessionsDir();
    if (!fs.existsSync(dir)) return [];
    const files = fs.readdirSync(dir).filter((f) => f.endsWith(".json"));
    const items = [];
    for (const f of files) {
      try {
        const file = path.join(dir, f);
        const parsed = JSON.parse(fs.readFileSync(file, "utf8"));
        // The native client writes `updated_at` in another format, so the time of the file decides
        if (parsed && isValidSessionId(parsed.id)) items.push({ parsed, time: fs.statSync(file).mtimeMs });
      } catch {
        // skip corrupt
      }
    }
    items.sort((a, b) => b.time - a.time);
    return items.slice(0, limit).map((item) => item.parsed);
  } catch {
    return [];
  }
}

/** The newest session of this folder, for `-c`. The folder counts, not how it was written. */
function lastSessionIn(cwd) {
  const real = (dir) => {
    try {
      return fs.realpathSync(dir);
    } catch {
      return dir;
    }
  };
  const here = real(cwd);
  return listCliSessions(Infinity).find((rec) => path.isAbsolute(String(rec.cwd || "")) && real(rec.cwd) === here) || null;
}

function getGitInfo(cwd) {
  try {
    const br = runSafeGitSync(["rev-parse", "--abbrev-ref", "HEAD"], cwd, 1500);
    if (br.status !== 0) return null;
    const branch = (br.stdout || "").trim();
    const st = runSafeGitSync(["status", "--porcelain"], cwd, 1500);
    const dirty = st.status === 0 && (st.stdout || "").trim().length > 0;
    return { branch, dirty };
  } catch {
    return null;
  }
}

function printGitDiff(cwd) {
  const stat = runSafeGitSync(["diff", "--no-ext-diff", "--no-textconv", "--stat"], cwd, 3000);
  const diff = runSafeGitSync(["diff", "--no-ext-diff", "--no-textconv"], cwd, 3000);
  if (diff.status !== 0) {
    console.log(dim("  Not a git repository (or git unavailable).\n"));
    return;
  }
  const raw = (diff.stdout || "").trim();
  if (!raw) {
    console.log(dim("  Working tree clean — no unstaged diffs.\n"));
    return;
  }
  if (stat.stdout?.trim()) {
    console.log(`\n${dim(stat.stdout.trim())}\n`);
  }
  const lines = raw.split("\n");
  const maxShow = 140;
  for (const l of lines.slice(0, maxShow)) {
    if (l.startsWith("+++") || l.startsWith("---")) console.log(bold(l));
    else if (l.startsWith("+")) console.log(green(l));
    else if (l.startsWith("-")) console.log(red(l));
    else if (l.startsWith("@@")) console.log(cyan(l));
    else console.log(dim(l));
  }
  if (lines.length > maxShow) {
    console.log(dim(`\n  … +${lines.length - maxShow} more diff lines (run \`git diff\` for full output)`));
  }
  console.log("");
}

function signRequest(method, reqPath, bodyBytes, signingKey) {
  const timestamp = String(Math.floor(Date.now() / 1000));
  const nonce = crypto.randomBytes(16).toString("hex");
  const bodySha = crypto.createHash("sha256").update(bodyBytes).digest("hex");
  const canonical = `${method.toUpperCase()}|${reqPath}|${timestamp}|${nonce}|${bodySha}`;
  const signature = crypto.createHmac("sha256", signingKey).update(canonical).digest("hex");
  return { timestamp, nonce, signature };
}

function truncateMiddle(text, maxChars = MAX_OUTPUT_CHARS) {
  if (!text || text.length <= maxChars) return text || "(no output)";
  const head = Math.floor(maxChars * 0.55);
  const tail = maxChars - head - 64;
  const omitted = text.length - head - tail;
  return `${text.slice(0, head)}\n\n... [${omitted} chars omitted] ...\n\n${text.slice(text.length - tail)}`;
}

/**
 * Kills bash and everything it started. The command stays in our process group so that Ctrl+C in the terminal still
 * reaches it, which is why this walks the process tree.
 */
function killProcessTree(pid) {
  const tree = [pid];
  if (process.platform !== "win32") {
    const ps = spawnSync("ps", ["-axo", "pid=,ppid="], { encoding: "utf8" }).stdout || "";
    const table = ps.trim().split("\n").map((line) => line.trim().split(/\s+/).map(Number));
    for (const parent of tree) tree.push(...table.filter(([, ppid]) => ppid === parent).map(([child]) => child));
  }
  for (const p of tree) {
    try {
      process.kill(p, "SIGKILL");
    } catch {
      // It has ended already.
    }
  }
}

const DEFAULT_BASH_TIMEOUT_S = 150;
const MAX_BASH_TIMEOUT_S = 235;

/** Runs a command. It is killed after the timeout, or when `signal` is aborted. */
function runBash(command, cwd, timeoutSec, signal) {
  const timeout = Math.max(5, Math.min(MAX_BASH_TIMEOUT_S, Number(timeoutSec) || DEFAULT_BASH_TIMEOUT_S));
  // The command may ask something in the terminal, for example for a password. So do not take the keys away from it.
  const readsKeys = process.stdin.readableFlowing;
  process.stdin.pause();
  return new Promise((resolve) => {
    // Use non-login `bash -c` so user ~/.profile warnings never pollute tool stderr,
    // and scrub parent env so API keys / cloud tokens are never inherited by commands.
    const child = spawn("bash", ["-c", command], { cwd, env: buildSandboxedEnv(), stdio: ["ignore", "pipe", "pipe"] });
    const chunks = { stdout: [], stderr: [] };
    let size = 0;
    let stopped = null;
    let waiting;
    const stop = (exitCode, note) => {
      if (stopped) return;
      stopped = { exitCode, note };
      killProcessTree(child.pid);
    };
    const cancel = () => stop(130, "[cancelled]");
    const timer = setTimeout(() => stop(124, `[timed out after ${timeout}s]`), timeout * 1000);
    signal.addEventListener("abort", cancel);

    const end = (code, note) => {
      clearTimeout(timer);
      clearTimeout(waiting);
      signal.removeEventListener("abort", cancel);
      if (readsKeys) process.stdin.resume();
      const text = ([name, label]) => [Buffer.concat(chunks[name]).toString("utf8").trim()].filter(Boolean).map((s) => label + s);
      const rawOutput = [["stdout", ""], ["stderr", "[stderr]\n"]].flatMap(text).join("\n");
      const output = truncateMiddle(redactSecrets(rawOutput), MAX_BASH_OUTPUT_CHARS);
      const why = stopped?.note ?? note;
      resolve({ exitCode: stopped?.exitCode ?? code ?? 1, output: why ? `${output}\n${why}` : output });
    };
    for (const name of ["stdout", "stderr"]) {
      child[name]?.on("data", (chunk) => {
        size += chunk.length;
        chunks[name].push(chunk);
        if (size > MAX_OUTPUT_BYTES) stop(1, "[stopped: too much output]");
      });
    }
    child.on("error", (err) => end(1, `Failed to execute bash: ${err.message}`));
    child.on("close", (code) => end(code));
    // Background children (`server &`) inherit the pipes; do not wait for them to exit
    child.on("exit", (code) => {
      waiting = setTimeout(() => {
        for (const pipe of [child.stdout, child.stderr]) pipe.removeAllListeners("data").resume().unref();
        end(code, "[a background process is still running; its further output is not captured]");
      }, 1000);
    });
  });
}

// --- Ctrl+C ---
let runningTurn = null; // The AbortController of the turn that runs
let lastInterrupt = 0;

/** Ctrl+C stops the turn that runs. The next one, or one without a turn, ends the program. */
function onInterrupt() {
  // npx passes on the signal that the terminal has sent already
  if (Date.now() - lastInterrupt < 300) return;
  lastInterrupt = Date.now();
  if (runningTurn && !runningTurn.signal.aborted) runningTurn.abort();
  else process.exit(EXIT_CODES.cancelled);
}

// --- Answers to the calls of the model ---
// Every call needs exactly one answer, in the same order. Without one, every later request of the session fails.
const toolAnswer = (name, exitCode, output) => ({ functionResponse: { name, response: { exit_code: exitCode, output } } });
const callName = (call) => (call.name && String(call.name)) || "bash";
const callsIn = (entry) => (Array.isArray(entry?.parts) ? entry.parts : []).map((p) => p?.functionCall).filter(Boolean);

/** What the model reads about a call that did not run. The notice says why. Without one it was not a policy. */
function blockedOutput(notice) {
  const why = String(notice || "").trim();
  return why ? `[Not run: blocked by a safety policy. ${why}]` : "[Not run]";
}

/**
 * The calls that need an answer, and whether each may run. A blocked call stays in the history but is missing in
 * `allowed`.
 */
function callsToAnswer(modelContent, allowed) {
  const open = [...allowed];
  const isSame = (a, b) => callName(a) === callName(b) && isDeepStrictEqual(a.args ?? {}, b.args ?? {});
  const calls = callsIn(modelContent).map((call) => {
    const i = open.findIndex((a) => isSame(a, call));
    return i < 0 ? { call, mayRun: false } : { call: open.splice(i, 1)[0], mayRun: true };
  });
  return calls.length > 0 ? calls : allowed.map((call) => ({ call, mayRun: true }));
}

/** Adds the answers that older versions left out for blocked calls, so that such a session works again. */
function addMissingAnswers(contents) {
  const isAnswer = (part) => Boolean(part?.functionResponse);
  for (let i = 0; i < contents.length; i++) {
    const calls = contents[i]?.role === "model" ? callsIn(contents[i]) : [];
    if (calls.length === 0) continue;
    i++;
    if (!contents[i]?.parts?.some?.(isAnswer)) contents.splice(i, 0, { role: "user", parts: [] });
    const given = contents[i].parts.filter(isAnswer);
    if (given.length >= calls.length) continue;
    const all = calls.map(callName).map((name) => {
      const n = given.findIndex((part) => part.functionResponse.name === name);
      return n < 0 ? toolAnswer(name, 126, blockedOutput("")) : given.splice(n, 1)[0];
    });
    contents[i].parts = [...all, ...contents[i].parts.filter((part) => !isAnswer(part))];
  }
  return contents;
}

function keysPath() {
  return path.join(configDir(), "keys.json");
}

function loadLocalKeys() {
  try {
    const raw = fs.readFileSync(keysPath(), "utf8");
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function saveLocalKeys(patch) {
  const next = { ...loadLocalKeys(), ...patch };
  for (const [k, v] of Object.entries(next)) {
    if (v === null || v === undefined || v === "") delete next[k];
  }
  writePrivateFileAtomic(keysPath(), JSON.stringify(next, null, 2) + "\n");
  return next;
}

function clearLocalKeys() {
  try {
    fs.unlinkSync(keysPath());
    return true;
  } catch {
    return false;
  }
}

let _gcloudCache = { token: "", project: "", fetchedAt: 0 };

function detectGcloudProject() {
  const keys = loadLocalKeys();
  const explicit = (keys.vertex_project || process.env.VERTEX_PROJECT || process.env.GOOGLE_CLOUD_PROJECT || "").trim();
  if (explicit) return explicit;
  // Fast zero-spawn read of ~/.config/gcloud active configuration (~0.2ms vs ~2.5s gcloud CLI boot)
  try {
    const gcDir = process.env.CLOUDSDK_CONFIG || path.join(os.homedir(), ".config", "gcloud");
    const activeName = fs.existsSync(path.join(gcDir, "active_config"))
      ? fs.readFileSync(path.join(gcDir, "active_config"), "utf8").trim() || "default"
      : "default";
    const cfgPath = path.join(gcDir, "configurations", `config_${activeName}`);
    if (fs.existsSync(cfgPath)) {
      const m = fs.readFileSync(cfgPath, "utf8").match(/^\s*project\s*=\s*(\S+)/m);
      if (m && m[1]) return m[1].trim();
    }
  } catch {
    // fall through to gcloud CLI
  }
  try {
    const res = spawnSync("gcloud", ["config", "get-value", "project"], { encoding: "utf8", timeout: 10000 });
    if (res.status === 0) {
      const p = (res.stdout || "").trim();
      if (p && p !== "(unset)") return p;
    }
  } catch {
    // gcloud not installed
  }
  return "";
}

function fetchGcloudAccessToken() {
  const now = Date.now();
  if (_gcloudCache.token && now - _gcloudCache.fetchedAt < 25 * 60 * 1000) {
    return _gcloudCache.token;
  }
  try {
    const res = spawnSync("gcloud", ["auth", "print-access-token"], { encoding: "utf8", timeout: 10000 });
    if (res.status === 0) {
      const tok = (res.stdout || "").trim();
      if (tok && !tok.includes(" ")) {
        _gcloudCache = { token: tok, project: detectGcloudProject(), fetchedAt: now };
        return tok;
      }
    }
  } catch {
    // gcloud unavailable or not logged in
  }
  return "";
}

function orgVaultSummary(org) {
  const prov = org?.providers || {};
  const active = [];
  const vtx = prov.vertex;
  const vtxWifConfigured = Boolean(vtx?.wif_configured);
  const vtxHasWif = vtxWifConfigured || Boolean(String(vtx?.wif_provider || "").trim());
  const vtxProject = String(vtx?.project || "").trim();
  const vtxHasSa = Boolean(vtx?.sa_configured);
  const vtxMode = String(vtx?.auth_mode || "").trim().toLowerCase();
  const vtxUsesWif =
    (vtxMode === "wif" && vtxHasWif) ||
    (vtxMode !== "sa_json" && vtxHasWif && !vtxHasSa) ||
    (!vtxHasSa && vtxHasWif);
  if (vtx?.enabled && ((vtxUsesWif && (vtxWifConfigured || Boolean(vtxProject))) || vtxHasSa)) {
    active.push("vertex");
  }
  if (prov.gemini?.enabled && prov.gemini?.key_configured) active.push("gemini");
  if (prov.anthropic?.enabled && prov.anthropic?.key_configured) active.push("anthropic");
  if (prov.openai?.enabled && prov.openai?.key_configured) active.push("openai");
  const bdr = prov.bedrock;
  const bdrHasOidc = Boolean(bdr?.oidc_configured || String(bdr?.role_arn || "").trim());
  if (bdr?.enabled && (bdrHasOidc || bdr?.key_configured)) active.push("bedrock");
  return active;
}

function providerForModel(model) {
  const m = String(model || "").trim().toLowerCase();
  if (m.startsWith("vertex/")) {
    return "vertex";
  }
  if (
    m.startsWith("anthropic.") ||
    m.startsWith("us.anthropic.") ||
    m.startsWith("eu.anthropic.") ||
    m.startsWith("apac.anthropic.") ||
    m.startsWith("global.anthropic.") ||
    m.startsWith("amazon.") ||
    m.startsWith("us.amazon.") ||
    m.startsWith("eu.amazon.")
  ) {
    return "bedrock";
  }
  if (m.startsWith("claude-") || m.includes("opus") || m.includes("sonnet") || m.includes("haiku")) {
    return "anthropic";
  }
  if (m.startsWith("openai-") || m.startsWith("gpt-") || m.startsWith("o3") || m.startsWith("o4")) {
    return "openai";
  }
  return "vertex";
}

const AUTO_DIRECT_FALLBACK = {
  "claude-auto": { model: "claude-sonnet-5-6", defaultEffort: "low" },
  "vertex/claude-auto": { model: "vertex/claude-sonnet-5-6", defaultEffort: "low" },
  "gemini-auto": { model: "gemini-4-neon", defaultEffort: "auto" },
  "openai-auto": { model: "gpt-5.5", defaultEffort: "auto" },
};

function resolveDirectByokModel(model, effort) {
  const spec = AUTO_DIRECT_FALLBACK[String(model || "").trim().toLowerCase()];
  if (!spec) return null;
  const eff = String(effort || "auto").trim().toLowerCase() || "auto";
  return {
    model: spec.model,
    effort: eff === "auto" ? spec.defaultEffort : eff,
  };
}

function resolveByokHeaders(model, org = null) {
  const keys = loadLocalKeys();
  const prov = providerForModel(model);
  const vaultProviders = orgVaultSummary(org);
  const explicitVertex = String(model || "").trim().toLowerCase().startsWith("vertex/");

  if (prov === "anthropic") {
    const k = (process.env.ANTHROPIC_API_KEY || keys.anthropic_api_key || "").trim();
    if (k) return { "X-OneAI-BYOK-Provider": "anthropic", "X-OneAI-BYOK-Key": k };
    return {};
  }
  if (prov === "openai") {
    const k = (process.env.OPENAI_API_KEY || keys.openai_api_key || "").trim();
    if (k) return { "X-OneAI-BYOK-Provider": "openai", "X-OneAI-BYOK-Key": k };
    return {};
  }
  if (prov === "bedrock") {
    const k = (process.env.AWS_BEARER_TOKEN_BEDROCK || process.env.BEDROCK_API_KEY || keys.bedrock_api_key || "").trim();
    if (k) {
      const reg = (process.env.AWS_REGION || process.env.BEDROCK_REGION || keys.bedrock_region || "us-east-1").trim();
      return {
        "X-OneAI-BYOK-Provider": "bedrock",
        "X-OneAI-BYOK-Key": k,
        "X-OneAI-BYOK-Location": reg,
      };
    }
    return {};
  }

  // Gemini / Vertex AI:
  // 1. Explicit GEMINI_API_KEY (never for explicit `vertex/*` models!)
  if (!explicitVertex) {
    const gemKey = (process.env.GEMINI_API_KEY || keys.gemini_api_key || "").trim();
    if (gemKey) {
      return { "X-OneAI-BYOK-Provider": "gemini", "X-OneAI-BYOK-Key": gemKey };
    }
  }
  // 2. If Org Vault covers this model and no explicit local vertex_project override, use Org Vault
  const explicitProject = (keys.vertex_project || process.env.VERTEX_PROJECT || "").trim();
  const orgCoversModel = explicitVertex
    ? vaultProviders.includes("vertex")
    : vaultProviders.includes("vertex") || vaultProviders.includes("gemini");
  if (!explicitProject && orgCoversModel) {
    return {};
  }
  // 3. Auto-detect local gcloud Vertex AI auth (zero API key needed!)
  const project = detectGcloudProject();
  if (project) {
    const token = fetchGcloudAccessToken();
    if (token) {
      const loc = (keys.vertex_location || process.env.VERTEX_LOCATION || "global").trim();
      return {
        "X-OneAI-BYOK-Provider": "vertex",
        "X-OneAI-BYOK-Key": token,
        "X-OneAI-BYOK-Project": project,
        "X-OneAI-BYOK-Location": loc,
      };
    }
  }
  return {};
}

function summarizeLocalProviders() {
  const keys = loadLocalKeys();
  const found = [];
  if (process.env.ANTHROPIC_API_KEY || keys.anthropic_api_key) found.push("Anthropic");
  if (process.env.OPENAI_API_KEY || keys.openai_api_key) found.push("OpenAI");
  if (process.env.GEMINI_API_KEY || keys.gemini_api_key) found.push("Gemini API");
  if (process.env.AWS_BEARER_TOKEN_BEDROCK || process.env.BEDROCK_API_KEY || keys.bedrock_api_key) found.push("AWS Bedrock");
  const proj = detectGcloudProject();
  if (proj && fetchGcloudAccessToken()) {
    const loc = (keys.vertex_location || process.env.VERTEX_LOCATION || "global").trim();
    found.push(`gcloud Vertex (${proj}, ${loc})`);
  }
  return found;
}

async function readLineMasked(promptLabel, { secret = false, defaultValue = "" } = {}) {
  if (!process.stdin.isTTY || !process.stdout.isTTY) return null;
  return await new Promise((resolve) => {
    let buf = defaultValue || "";
    const wasRaw = process.stdin.isRaw;
    readline.emitKeypressEvents(process.stdin);
    if (process.stdin.setRawMode) process.stdin.setRawMode(true);
    process.stdin.resume();

    const render = () => {
      const shown = secret ? "•".repeat(Math.min(buf.length, 32)) : buf;
      process.stdout.write(`\r\x1b[2K  ${promptLabel}${shown}`);
    };
    const done = (val) => {
      process.stdin.removeListener("keypress", onKey);
      if (process.stdin.setRawMode) process.stdin.setRawMode(Boolean(wasRaw));
      process.stdout.write("\n");
      resolve(val);
    };
    const onKey = (str, key = {}) => {
      if (key.name === "escape" || (key.ctrl && key.name === "c")) {
        done(null);
        return;
      }
      if (key.name === "return" || key.name === "enter") {
        done(buf.trim());
        return;
      }
      if (key.name === "backspace") {
        buf = buf.slice(0, -1);
        render();
        return;
      }
      if (str && !key.ctrl && !key.meta && str >= " ") {
        buf += str;
        render();
      }
    };
    render();
    process.stdin.on("keypress", onKey);
  });
}

async function cmdKeys() {
  const sess = loadSession();
  const vaultActive = orgVaultSummary(sess?.org);
  const localActive = summarizeLocalProviders();
  const keys = loadLocalKeys();

  console.log("");
  console.log(`  ${bold("Model Provider Keys")} ${dim("(stored locally in ~/.config/ofch/keys.json with 0600 perms)")}`);
  console.log(`  ${dim("Org Vault:")}       ${vaultActive.length ? accent(vaultActive.join(", ")) : dim("none configured")}`);
  console.log(`  ${dim("Local / gcloud:")}  ${localActive.length ? accent(localActive.join(", ")) : amber("none detected")}`);
  console.log("");

  const picked = await selectMenu(
    "Configure a provider",
    [
      { value: "vertex", label: "GCP Vertex AI (local gcloud)", meta: detectGcloudProject() ? `detected project: ${detectGcloudProject()}` : "uses `gcloud auth print-access-token`" },
      { value: "anthropic", label: "Anthropic API key", meta: keys.anthropic_api_key ? "saved locally" : "sk-ant-…" },
      { value: "gemini", label: "Google Gemini API key", meta: keys.gemini_api_key ? "saved locally" : "AIza…" },
      { value: "openai", label: "OpenAI API key", meta: keys.openai_api_key ? "saved locally" : "sk-…" },
      { value: "bedrock", label: "AWS Bedrock API key", meta: keys.bedrock_api_key ? `saved (${keys.bedrock_region || "us-east-1"})` : "Bedrock bearer token" },
      { value: "clear", label: "Clear all saved local keys", meta: "remove ~/.config/ofch/keys.json" },
    ],
    "vertex",
  );
  if (!picked) return;

  if (picked === "clear") {
    console.log(clearLocalKeys() ? `  ${accent("✓")} Cleared all local keys.\n` : dim("  No saved local keys to clear.\n"));
    return;
  }
  if (picked === "vertex") {
    const curProj = detectGcloudProject();
    const proj = await readLineMasked("GCP Project ID: ", { defaultValue: curProj });
    if (proj === null) return;
    const loc = await readLineMasked("Vertex Location (default: global): ", { defaultValue: keys.vertex_location || "global" });
    if (loc === null) return;
    saveLocalKeys({ vertex_project: proj, vertex_location: loc || "global" });
    const tok = fetchGcloudAccessToken();
    if (tok) {
      console.log(`  ${accent("✓")} Vertex AI configured (${bold(proj)} / ${loc || "global"}) — local gcloud auth verified!\n`);
    } else {
      console.log(`  ${amber("!")} Saved project ${bold(proj)}, but \`gcloud auth print-access-token\` failed. Run ${bold("gcloud auth login")} first.\n`);
    }
    return;
  }
  if (picked === "anthropic") {
    const val = await readLineMasked("Anthropic API key (sk-ant-…): ", { secret: true });
    if (!val) return;
    saveLocalKeys({ anthropic_api_key: val });
    console.log(`  ${accent("✓")} Saved Anthropic API key locally.\n`);
    return;
  }
  if (picked === "gemini") {
    const val = await readLineMasked("Gemini API key (AIza…): ", { secret: true });
    if (!val) return;
    saveLocalKeys({ gemini_api_key: val });
    console.log(`  ${accent("✓")} Saved Gemini API key locally.\n`);
    return;
  }
  if (picked === "openai") {
    const val = await readLineMasked("OpenAI API key (sk-…): ", { secret: true });
    if (!val) return;
    saveLocalKeys({ openai_api_key: val });
    console.log(`  ${accent("✓")} Saved OpenAI API key locally.\n`);
    return;
  }
  if (picked === "bedrock") {
    const val = await readLineMasked("AWS Bedrock API key: ", { secret: true });
    if (!val) return;
    const reg = await readLineMasked("AWS Region (default: us-east-1): ", { defaultValue: keys.bedrock_region || "us-east-1" });
    if (reg === null) return;
    saveLocalKeys({ bedrock_api_key: val, bedrock_region: reg || "us-east-1" });
    console.log(`  ${accent("✓")} Saved AWS Bedrock key locally (${reg || "us-east-1"}).\n`);
  }
}

function printAccount() {
  const sData = loadSession();
  const base = effectiveApiBaseUrl(sData);
  const adminUrl = `${base}/admin`;
  if (!sData?.token) {
    console.log(`${amber("○")} Not signed in.`);
    console.log(`  ${dim("Run")} ${bold("ofch login")} ${dim("or visit")} ${hyperlink(adminUrl)}\n`);
    return;
  }
  const org = sData.org || {};
  const seatLimit = Number(org.billing?.seat_limit || 1);
  const isOrg = seatLimit > 1 || Boolean(org.sso?.enabled);
  const vault = orgVaultSummary(org);
  const local = summarizeLocalProviders();

  console.log("");
  console.log(`  ${accent("●")} ${bold(sData.user?.email || "unknown")} ${dim(`(${sData.user?.role || "member"})`)}`);
  console.log(`  ${dim("Workspace:")}  ${org.name || sData.user?.org_id || "-"} ${dim(isOrg ? "· Team / Org" : "· Personal")}`);
  console.log(`  ${dim("Org Vault:")}  ${vault.length ? accent(vault.join(", ")) : dim("not configured")}`);
  console.log(`  ${dim("Local Keys:")} ${local.length ? accent(local.join(", ")) : dim("none (run /keys to add)")}`);
  console.log(`  ${dim("Account / Billing:")} ${hyperlink(adminUrl)}`);
  console.log("");
}

async function readPipedStdin() {
  if (process.stdin.isTTY) return "";
  const chunks = [];
  for await (const chunk of process.stdin) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk)));
  }
  return Buffer.concat(chunks).toString("utf8").trim();
}

/** Saves piped text that is too long for the prompt. Only the user can read the file, and it is gone after a day. */
function savePipedText(text) {
  const dir = os.tmpdir();
  for (const name of fs.readdirSync(dir).filter((f) => f.startsWith("ofch-stdin-"))) {
    try {
      const file = path.join(dir, name);
      if (Date.now() - fs.statSync(file).mtimeMs > 24 * 3600 * 1000) fs.unlinkSync(file);
    } catch {
      // Another run removed it.
    }
  }
  const file = path.join(dir, `ofch-stdin-${crypto.randomBytes(8).toString("hex")}.txt`);
  fs.writeFileSync(file, text, { mode: 0o600, flag: "wx" });
  return file;
}

/** Puts piped text below the prompt. What is too long for that goes to a file that the agent can read. */
function addPiped(prompt, piped) {
  const short = truncateMiddle(piped, MAX_OUTPUT_CHARS);
  const out = prompt ? `${prompt}\n\n<stdin>\n${short}\n</stdin>` : short;
  if (piped.length <= MAX_OUTPUT_CHARS) return out;
  const size = `${piped.length} characters`;
  try {
    const file = savePipedText(piped);
    console.error(`The piped text has ${size}. The agent gets the start and the end, and can read the rest in ${file}`);
    return `${out}\n\nThe piped text is shortened here. All ${size} are in the file ${file}`;
  } catch (err) {
    console.error(`The piped text has ${size}. The agent only gets the start and the end, because it could not be saved: ${err.message}`);
    return out;
  }
}

async function cmdLogin({ noBrowser = false } = {}) {
  const base = apiBaseUrl();
  try {
    validateExternalHttpUrl(base, true);
  } catch (err) {
    console.error(`${red("✗", USE_ERR_COLOR)} Refusing insecure OFCH API URL \`${base}\`: ${err.message}`);
    process.exit(1);
  }
  const initSpin = startSpinner(`Connecting to ${dim(base, USE_ERR_COLOR)}…`, process.stderr);
  let startRes;
  try {
    startRes = await fetch(`${base}/api/v1/auth/device/start`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ client_name: `ofch-npm/${VERSION}` }),
      redirect: "error",
    });
  } catch (err) {
    initSpin.stop();
    const cause = err?.cause?.code || err?.cause?.message || err?.message || String(err);
    console.error(`${red("✗", USE_ERR_COLOR)} Could not reach ${base}/api/v1/auth/device/start (${cause}).`);
    process.exit(1);
  }
  initSpin.stop();

  if (!startRes.ok) {
    console.error(`${red("✗", USE_ERR_COLOR)} Device login start failed (HTTP ${startRes.status}): ${await startRes.text()}`);
    process.exit(1);
  }
  const start = await startRes.json();
  const verifyUrl = String(start.verification_uri || "");
  const userCode = String(start.user_code || "");
  try {
    validateExternalHttpUrl(verifyUrl, true);
  } catch (err) {
    console.error(`${red("✗", USE_ERR_COLOR)} Server returned an invalid sign-in URL: ${err.message}`);
    process.exit(1);
  }

  console.log("");
  console.log(
    drawBox([
      `${badge1()}  ${bold("OFCH")} ${dim(`· ${brandTagline()}`)}`,
      "",
      `${dim("Verify code:")}  ${bold(accent(userCode))}`,
      `${dim("Sign-in URL:")}  ${hyperlink(verifyUrl)}`,
    ]),
  );
  console.log("");

  const opened = !noBrowser && verifyUrl ? openBrowser(verifyUrl) : false;
  const waitMsg = opened
    ? "Browser opened — waiting for approval…"
    : "Open the link above in your browser — waiting for approval…";
  const pollSpin = startSpinner(waitMsg, process.stderr);

  const intervalMs = Math.max(2, Number(start.interval) || 2) * 1000;
  const deadline = Date.now() + (Number(start.expires_in) || 900) * 1000;

  while (Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, intervalMs));
    let pollRes;
    try {
      pollRes = await fetch(`${base}/api/v1/auth/device/poll`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ device_code: start.device_code }),
        redirect: "error",
      });
    } catch {
      continue;
    }
    if (!pollRes.ok) continue;
    const poll = await pollRes.json();
    if (poll.status === "approved" && poll.token) {
      saveSession({
        api_url: base,
        token: poll.token,
        signing_key: poll.signing_key || "",
        session_id: poll.session_id || "",
        user: poll.user || {},
        org: poll.org || {},
      });
      const who = poll.user?.email || "user";
      const orgName = poll.org?.name || "workspace";
      pollSpin.stop(`${accent("✓", USE_ERR_COLOR)} Signed in as ${bold(who, USE_ERR_COLOR)} ${dim(`(${orgName})`, USE_ERR_COLOR)}`);

      // Smart post-login provider check (solo vs company org)
      const vault = orgVaultSummary(poll.org);
      const local = summarizeLocalProviders();
      if (vault.length > 0) {
        console.error(`  ${accent("●", USE_ERR_COLOR)} ${dim(`Org Vault active (${vault.join(", ")}) — ready to run.`, USE_ERR_COLOR)}`);
      } else if (local.length > 0) {
        console.error(`  ${accent("●", USE_ERR_COLOR)} ${dim(`Using local provider: ${local.join(", ")} — ready to run.`, USE_ERR_COLOR)}`);
      } else if (IS_TTY) {
        console.error(`  ${amber("!", USE_ERR_COLOR)} No model key detected yet (solo workspace). Let's connect one now (or press Esc to skip):`);
        await cmdKeys();
      }
      return;
    }
    if (poll.status === "expired" || poll.status === "denied") {
      pollSpin.stop(`${red("✗", USE_ERR_COLOR)} Device login ${poll.status}.`);
      process.exit(1);
    }
  }
  pollSpin.stop(`${red("✗", USE_ERR_COLOR)} Device login timed out.`);
  process.exit(1);
}

async function cmdDoctor() {
  const sess = loadSession();
  const base = effectiveApiBaseUrl(sess);
  const cwd = process.cwd();
  const git = getGitInfo(cwd);
  const ok = (lbl, detail) => console.log(`  ${accent("✓")} ${bold(lbl.padEnd(18))} ${detail}`);
  const warn = (lbl, detail) => console.log(`  ${amber("!")} ${bold(lbl.padEnd(18))} ${detail}`);
  const fail = (lbl, detail) => console.log(`  ${red("✗")} ${bold(lbl.padEnd(18))} ${detail}`);

  console.log(`\n${badge1()}  ${bold("OFCH Doctor")} ${dim(`v${VERSION} · environment & cloud check`)}\n`);
  ok("Runtime", `Node ${process.version} (${process.platform}/${process.arch})`);

  if (sess?.token) {
    ok("Auth Session", `${sess.user?.email || "signed in"} ${dim(`(${sess.org?.name || sess.user?.org_id || "workspace"})`)}`);
  } else {
    warn("Auth Session", `Not signed in — run ${bold("ofch login")}`);
  }

  const t0 = Date.now();
  try {
    validateExternalHttpUrl(base, true);
    const res = await fetch(`${base}/health`, { method: "GET", redirect: "error" });
    const ms = Date.now() - t0;
    if (res.ok) ok("Cloud API", `${base} ${dim(`(HTTP ${res.status}, ${ms}ms)`)}`);
    else warn("Cloud API", `${base} returned HTTP ${res.status} (${ms}ms)`);
  } catch (err) {
    const cause = err?.cause?.code || err?.message || String(err);
    fail("Cloud API", `Unreachable or invalid URL at ${base} (${cause})`);
  }

  if (sess?.token) {
    const models = await fetchAllowedModels(sess, true);
    if (models && models.length > 0) {
      ok("Model Catalog", `${models.length} allowed models (${models.slice(0, 3).map((m) => m.id).join(", ")}${models.length > 3 ? "…" : ""})`);
    } else {
      warn("Model Catalog", "Could not fetch /api/v1/models (session may be expired — re-run `ofch login`)");
    }
  }

  const localProv = summarizeLocalProviders();
  const vaultProv = orgVaultSummary(sess?.org);
  if (vaultProv.length > 0) {
    ok("Org Vault", vaultProv.join(", "));
  }
  if (localProv.length > 0) {
    ok("Local Providers", localProv.join(", "));
  } else if (vaultProv.length === 0) {
    warn("Local Providers", `None configured — run ${bold("ofch keys")} or ${bold("gcloud auth login")}`);
  }
  ok("Account / Admin", hyperlink(`${base}/admin`));

  if (process.platform === "darwin") {
    const sb = spawnSync("which", ["sandbox-exec"], { encoding: "utf8" });
    if (sb.status === 0) ok("macOS Sandbox", dim("sandbox-exec available"));
    else warn("macOS Sandbox", "sandbox-exec not found");
  }

  if (git) {
    ok("Git Workspace", `${git.branch}${git.dirty ? amber(" (uncommitted changes)") : dim(" (clean)")}`);
  } else {
    ok("Git Workspace", dim(`${cwd} (not a git repo)`));
  }

  const saved = listCliSessions(50);
  ok("Saved Sessions", `${saved.length} session(s) in ${dim(cliSessionsDir())}`);
  console.log("");
}

function emitJson(obj) {
  process.stdout.write(JSON.stringify(obj) + "\n");
}

// Verified full 89-task Terminal-Bench 2.1 cost multipliers (oneai.company/benchmark):
// - vs Claude Code (Opus 5.5):     $19.64 / $8.63 = 2.28x (-56% cost)
// - vs Antigravity CLI (Gemini 4): $37.64 / $7.98 = 4.72x (-79% cost)
const DEFAULT_CC_MULT = 2.28;
const DEFAULT_AG_MULT = 4.72;

function resolveSavingsPolicy(org) {
  const sav = org?.savings || {};
  const pol = org?.policies || {};
  const enabled = sav.enabled !== undefined ? Boolean(sav.enabled) : pol.show_cost_savings !== false;
  const baseline = String(sav.baseline || pol.savings_baseline || "both").toLowerCase();
  const ccMult = Number(sav.claude_code_multiplier ?? pol.claude_code_multiplier ?? DEFAULT_CC_MULT);
  const agMult = Number(sav.antigravity_multiplier ?? pol.antigravity_multiplier ?? DEFAULT_AG_MULT);
  return {
    enabled,
    baseline: baseline === "claude_code" || baseline === "antigravity" ? baseline : "both",
    ccMult: Math.max(1.05, ccMult || DEFAULT_CC_MULT),
    agMult: Math.max(1.05, agMult || DEFAULT_AG_MULT),
  };
}

function fmtUsdShort(val) {
  if (val >= 10) return `$${val.toFixed(1)}`;
  if (val >= 0.1) return `$${val.toFixed(2)}`;
  return `$${val.toFixed(3)}`;
}

function formatSavingsCompact(actualUsd, org) {
  const cfg = resolveSavingsPolicy(org);
  if (!cfg.enabled || actualUsd <= 0.0005) return "";
  const savedCC = Math.max(0, actualUsd * cfg.ccMult - actualUsd);
  const savedAG = Math.max(0, actualUsd * cfg.agMult - actualUsd);
  if (cfg.baseline === "claude_code") return `saved ~${fmtUsdShort(savedCC)} vs CC`;
  if (cfg.baseline === "antigravity") return `saved ~${fmtUsdShort(savedAG)} vs AG`;
  const lo = Math.min(savedCC, savedAG);
  const hi = Math.max(savedCC, savedAG);
  return `saved ~${fmtUsdShort(lo)}–${fmtUsdShort(hi)}`;
}

function printSavings(spentUsd, org) {
  const cfg = resolveSavingsPolicy(org);
  const savedCC = Math.max(0, spentUsd * cfg.ccMult - spentUsd);
  const savedAG = Math.max(0, spentUsd * cfg.agMult - spentUsd);
  const pctCC = Math.round((1 - 1 / cfg.ccMult) * 100);
  const pctAG = Math.round((1 - 1 / cfg.agMult) * 100);
  console.log("");
  console.log(`  ${bold("Session Savings")} ${dim(`(actual OFCH spend: ${fmtUsdShort(spentUsd)})`)}`);
  console.log(`  ${accent("•")} vs Claude Code (${cfg.ccMult.toFixed(2)}×):    est. ${fmtUsdShort(spentUsd * cfg.ccMult)} → ${accent(`saved ~${fmtUsdShort(savedCC)}`)} ${dim(`(-${pctCC}%)`)}`);
  console.log(`  ${accent("•")} vs Antigravity (${cfg.agMult.toFixed(2)}×):    est. ${fmtUsdShort(spentUsd * cfg.agMult)} → ${accent(`saved ~${fmtUsdShort(savedAG)}`)} ${dim(`(-${pctAG}%)`)}`);
  console.log(`  ${dim("Receipts:")} ${hyperlink("https://oneai.company/benchmark")}`);
  console.log("");
}

function printToolOutputPreview(output, exitCode) {
  if (!output || output === "(no output)") return;
  const lines = output.split("\n").map((l) => l.trimEnd()).filter((l) => l.length > 0);
  if (lines.length === 0) return;
  const preview = lines.slice(-3);
  const hidden = lines.length - preview.length;
  if (hidden > 0) {
    console.error(`    ${dim(`│ … +${hidden} earlier line${hidden === 1 ? "" : "s"}`, USE_ERR_COLOR)}`);
  }
  for (const l of preview) {
    const clipped = l.length > 100 ? l.slice(0, 99) + "…" : l;
    const styled = exitCode === 0 ? dim(clipped, USE_ERR_COLOR) : red(clipped, USE_ERR_COLOR);
    console.error(`    ${dim("│", USE_ERR_COLOR)} ${styled}`);
  }
}

const sessionMeta = (opts) => ({
  cwd: path.resolve(opts.workspace || process.cwd()),
  model: opts.model || DEFAULT_MODEL,
  effort: opts.effort || "auto",
});

/** Runs one prompt and returns how it ended, see `EXIT_CODES`. */
async function runTurnLoop(prompt, opts, state) {
  const turnsBefore = state.totalTurns || 0;
  runningTurn = new AbortController();
  const outcome = await runTurns(prompt, opts, state, runningTurn.signal).finally(() => (runningTurn = null));
  if (outcome === "cancelled") {
    persistCliSession(state, sessionMeta(opts));
    if (opts.json) emitDone("cancelled", state, state.totalTurns - turnsBefore);
    else console.error(`  ${amber("!", USE_ERR_COLOR)} Cancelled. The session is kept.`);
  }
  return outcome;
}

function emitDone(reason, state, turns) {
  emitJson({ type: "done", reason, session_id: state.id, spent_usd: state.spentUsd, turns });
}

async function runTurns(prompt, opts, state, signal) {
  const jsonMode = Boolean(opts.json);
  const canAsk = !opts.exec && !jsonMode && Boolean(process.stdin.isTTY && IS_ERR_TTY);
  if (!canAsk && !opts.trust) {
    const message = "The fallback CLI has no OS sandbox, and nobody can be asked before a command runs here, so nothing was run. To run without protection, add `--trust`.";
    if (jsonMode) emitJson({ type: "error", message });
    else console.error(`${red("✗", USE_ERR_COLOR)} ${message}`);
    return "failed";
  }
  const sess = loadSession();
  if (!sess?.token) {
    if (jsonMode) emitJson({ type: "error", message: "Not signed in. Run `ofch login` first." });
    else console.error(`${red("✗", USE_ERR_COLOR)} Not signed in. Run ${bold("ofch login", USE_ERR_COLOR)} first.`);
    return "failed";
  }
  const base = effectiveApiBaseUrl(sess);
  try {
    validateExternalHttpUrl(base, true);
  } catch (err) {
    const message = `Refusing insecure OFCH API URL \`${base}\`: ${err.message}`;
    if (jsonMode) emitJson({ type: "error", message });
    else console.error(`${red("✗", USE_ERR_COLOR)} ${message}`);
    return "failed";
  }
  const { cwd, model, effort } = sessionMeta(opts);
  const maxTurns = opts.maxTurns || DEFAULT_MAX_TURNS;
  const maxCost = opts.maxCost ?? null;
  const byokHeaders = resolveByokHeaders(model, sess.org);

  if (!isValidSessionId(state.id)) {
    state.id = makeSessionId();
  }
  if (!state.title) {
    state.title = prompt.replace(/\s+/g, " ").slice(0, 72);
  }
  state.contents.push({ role: "user", parts: [{ text: prompt }] });
  let lastTool = null;
  const t0 = Date.now();

  for (let turn = 1; turn <= maxTurns; turn++) {
    state.totalTurns = (state.totalTurns || 0) + 1;
    const reqPath = "/api/v1/agent/step";
    const payload = {
      org_id: sess.user?.org_id || sess.org?.id || "",
      thread_id: state.id,
      task_title: state.title,
      model,
      requested_effort: effort,
      base_thinking_level: state.baseThinking,
      local_turn_index: turn,
      prompt,
      contents: state.contents,
      turn_state: state.turnState,
      workspace_meta: { workspace_dir: cwd, agents_files: ["AGENTS.md", "CLAUDE.md"].filter((f) => fs.existsSync(path.join(cwd, f))) },
      last_tool: lastTool,
      spent_usd: state.spentUsd,
      max_cost_usd: maxCost,
      use_org_managed: Object.keys(byokHeaders).length === 0,
    };
    const bodyStr = JSON.stringify(payload);
    const bodyBuf = Buffer.from(bodyStr, "utf8");
    const headers = {
      "Content-Type": "application/json",
      Authorization: `Bearer ${sess.token}`,
      "X-OneAI-Client-Version": VERSION,
      ...byokHeaders,
    };
    if (sess.signing_key) {
      const sig = signRequest("POST", reqPath, bodyBuf, sess.signing_key);
      headers["X-OneAI-Timestamp"] = sig.timestamp;
      headers["X-OneAI-Nonce"] = sig.nonce;
      headers["X-OneAI-Signature"] = sig.signature;
    }

    const spin = startSpinner(
      turn === 1 ? `Thinking ${dim(`(${model})`, USE_ERR_COLOR)}…` : `Continuing ${dim(`(turn ${turn})`, USE_ERR_COLOR)}…`,
      process.stderr,
      jsonMode,
    );
    let res;
    let reply;
    let fallbackResolvedModel = "";
    try {
      res = await fetch(`${base}${reqPath}`, { method: "POST", headers, body: bodyBuf, redirect: "error", signal });
      reply = await res.text();
      const autoFb = res.status === 400 ? resolveDirectByokModel(model, effort) : null;
      if (autoFb && /invalid model|unknown model|unsupported model|model_not_found|claude-auto|gemini-auto|openai-auto/i.test(reply)) {
        const fbPayload = { ...payload, model: autoFb.model, requested_effort: autoFb.effort };
        const fbBuf = Buffer.from(JSON.stringify(fbPayload), "utf8");
        const fbHeaders = { ...headers };
        if (sess.signing_key) {
          const sig2 = signRequest("POST", reqPath, fbBuf, sess.signing_key);
          fbHeaders["X-OneAI-Timestamp"] = sig2.timestamp;
          fbHeaders["X-OneAI-Nonce"] = sig2.nonce;
          fbHeaders["X-OneAI-Signature"] = sig2.signature;
        }
        res = await fetch(`${base}${reqPath}`, { method: "POST", headers: fbHeaders, body: fbBuf, redirect: "error", signal });
        reply = await res.text();
        fallbackResolvedModel = autoFb.model;
      }
    } catch (err) {
      spin.stop();
      if (signal.aborted) return "cancelled";
      const cause = err?.cause?.code || err?.cause?.message || err?.message || String(err);
      if (jsonMode) emitJson({ type: "error", message: `Request failed: ${cause}` });
      else console.error(`${red("✗", USE_ERR_COLOR)} Request failed (${base}${reqPath}): ${cause}`);
      return "failed";
    }
    spin.stop();

    if (!res.ok) {
      if (jsonMode) {
        emitJson({ type: "error", status: res.status, message: reply });
      } else {
        console.error(`${red("✗", USE_ERR_COLOR)} OFCH API error (HTTP ${res.status}): ${reply}`);
        if (res.status === 403 && /provider configured|BYOK/i.test(reply)) {
          console.error(`  ${dim("Tip:", USE_ERR_COLOR)} Run ${bold("/keys", USE_ERR_COLOR)} (or ${bold("ofch keys", USE_ERR_COLOR)}) to add a local key / GCP project, or manage Org Vault at ${hyperlink(`${base}/admin`, `${base}/admin`, USE_ERR_COLOR)}`);
        }
      }
      return "failed";
    }
    const step = JSON.parse(reply);
    const resolvedModel = String(step.resolved_model || step.model_id || res.headers.get("x-oneai-resolved-model") || fallbackResolvedModel || "").trim();
    if (step.turn_state && typeof step.turn_state === "object") {
      state.turnState = step.turn_state;
    }
    if (Array.isArray(step.compacted_contents) && step.compacted_contents.length > 0) {
      state.contents = step.compacted_contents;
      if (jsonMode) emitJson({ type: "compaction", entries: state.contents.length });
    }
    if (step.base_thinking_level) state.baseThinking = step.base_thinking_level;

    state.spentUsd = Number((state.spentUsd + (Number(step.cost_usd) || 0)).toFixed(5));
    const inTok = Number(step.input_tokens) || 0;
    const cachedTok = Number(step.cached_tokens) || 0;
    const cachePct = inTok > 0 ? Math.round((100 * cachedTok) / inTok) : 0;
    const elapsed = Math.round((Date.now() - t0) / 1000);
    state.lastCtxTok = inTok;
    state.lastCachePct = cachePct;

    const savingsTag = formatSavingsCompact(state.spentUsd, sess.org);
    const modelTagPlain = resolvedModel && resolvedModel !== model ? `${resolvedModel} | ` : "";
    const modelTagPretty = resolvedModel && resolvedModel !== model ? `${dim(resolvedModel, USE_ERR_COLOR)} ${dim("·", USE_ERR_COLOR)} ` : "";
    const plainHud = `[ofch turn ${turn} | ${modelTagPlain}${step.thinking_level || effort} | ctx ${(inTok / 1000).toFixed(1)}k (${cachePct}% cached) | $${state.spentUsd.toFixed(4)}${savingsTag ? ` (${savingsTag})` : ""} | ${elapsed}s]`;
    const modelMeter = `[turn ${turn} | ctx ${(inTok / 1000).toFixed(1)}k (${cachePct}% cached) | ${elapsed}s]`;
    const prettyHud = `  ${dim("─", USE_ERR_COLOR)} ${dim(`turn ${turn}`, USE_ERR_COLOR)} ${dim("·", USE_ERR_COLOR)} ${modelTagPretty}${cyan(step.thinking_level || effort, USE_ERR_COLOR)} ${dim("·", USE_ERR_COLOR)} ${dim(`${(inTok / 1000).toFixed(1)}k ctx (${cachePct}% cached)`, USE_ERR_COLOR)} ${dim("·", USE_ERR_COLOR)} ${accent(`$${state.spentUsd.toFixed(4)}`, USE_ERR_COLOR)}${savingsTag ? ` ${accent(`(${savingsTag})`, USE_ERR_COLOR)}` : ""} ${dim(`· ${elapsed}s`, USE_ERR_COLOR)}`;

    if (jsonMode) {
      emitJson({
        type: "turn",
        turn,
        model,
        resolved_model: resolvedModel || null,
        thinking_level: step.thinking_level || effort,
        input_tokens: inTok,
        cached_tokens: cachedTok,
        cache_pct: cachePct,
        cost_usd: Number(step.cost_usd) || 0,
        spent_usd: state.spentUsd,
        elapsed_s: elapsed,
      });
    }

    const modelContent = step.raw_model_content || { role: "model", parts: [{ text: step.text || "" }] };
    // Set when the model could not finish its answer. The text says why.
    const stopReason = String(step.stop_reason || "");
    const calls = stopReason ? [] : callsToAnswer(modelContent, Array.isArray(step.tool_calls) ? step.tool_calls : []);
    const empty = calls.length === 0 && !String(step.text || "").trim();
    if (!empty) state.contents.push(modelContent);
    if (stopReason) addMissingAnswers(state.contents);

    if (calls.length === 0) {
      persistCliSession(state, { cwd, model, effort });
      const problem = "The model sent an empty answer.";
      if (jsonMode) {
        emitJson(empty ? { type: "error", message: problem } : { type: "message", text: step.text });
        emitDone(stopReason || (empty ? "empty_answer" : "finished"), state, turn);
      } else {
        if (empty) console.error(`${red("✗", USE_ERR_COLOR)} ${problem}`);
        else console.log(`\n${renderMarkdown(step.text)}\n`);
        console.error(prettyHud);
      }
      if (empty) return "failed";
      return stopReason ? "incomplete" : "finished";
    }

    const fnResponses = [];
    for (const { call: tc, mayRun } of calls) {
      const name = callName(tc);
      const cmd = String(tc.args?.command || "");
      const summary = String(tc.args?.summary || "").trim();
      const label = summary || cmd.split("\n")[0];
      if (!mayRun) {
        const output = blockedOutput(step.safety_notice);
        if (jsonMode) {
          emitJson({ type: "tool_start", tool: name, command: cmd, summary });
          emitJson({ type: "tool_end", tool: name, exit_code: 126, output });
        } else {
          console.error(`  ${red("✗ (126)", USE_ERR_COLOR)} ${bold(name, USE_ERR_COLOR)} ${dim(label, USE_ERR_COLOR)}`);
          console.error(`    ${dim("│", USE_ERR_COLOR)} ${red(output, USE_ERR_COLOR)}`);
        }
        fnResponses.push(toolAnswer(name, 126, output));
      } else if (signal.aborted) {
        fnResponses.push(toolAnswer(name, 130, "[cancelled]"));
      } else if (name === "bash") {
        if (opts.confirm) {
          const choice = await confirmCommand(label, cmd);
          if (choice === "all") opts.confirm = false;
          if (choice === "skip") {
            fnResponses.push(signal.aborted ? toolAnswer(name, 130, "[cancelled]") : toolAnswer(name, 1, "Command skipped by user confirmation."));
            continue;
          }
        }
        const maxToolCols = Math.max(50, (process.stderr.columns || 88) - 4);
        if (jsonMode) emitJson({ type: "tool_start", tool: "bash", command: cmd, summary });
        const runSpin = startSpinner(
          truncateVisible(`${bold("bash", USE_ERR_COLOR)} ${dim(label, USE_ERR_COLOR)}`, maxToolCols - 14),
          process.stderr,
          jsonMode,
        );
        const { exitCode, output } = await runBash(cmd, cwd, tc.args?.timeout_seconds, signal);
        const mark = exitCode === 0 ? accent("✓", USE_ERR_COLOR) : red(`✗ (${exitCode})`, USE_ERR_COLOR);
        const lineCount = output && output !== "(no output)" ? output.split("\n").length : 0;
        const countMeta = lineCount > 0 ? dim(` (${lineCount} lines)`, USE_ERR_COLOR) : "";
        runSpin.stop(truncateVisible(`  ${mark} ${bold("bash", USE_ERR_COLOR)} ${dim(label, USE_ERR_COLOR)}${countMeta}`, maxToolCols));
        if (jsonMode) {
          emitJson({ type: "tool_end", tool: "bash", exit_code: exitCode, output: output.slice(-2000) });
        } else if (exitCode !== 0) {
          // Only expand output preview on non-zero exit so successful tool runs stay whisper-clean
          printToolOutputPreview(output, exitCode);
        }
        lastTool = { tool: "bash", command: cmd, exit_code: exitCode, output: output.slice(-2000) };
        fnResponses.push(toolAnswer("bash", exitCode, `${output}\n${modelMeter}`));
      } else {
        fnResponses.push(name === "view_image" ? toolAnswer(name, 1, "This client cannot show images.") : toolAnswer(name, 0, "ok"));
      }
    }
    if (!jsonMode) console.error(prettyHud);
    state.contents.push({ role: "user", parts: fnResponses });
    persistCliSession(state, { cwd, model, effort });
    if (signal.aborted) return "cancelled";

    if (maxCost !== null && state.spentUsd >= maxCost) {
      if (jsonMode) emitDone("cost_cap", state, turn);
      else console.error(`  ${amber("!", USE_ERR_COLOR)} Stopped at cost cap ($${state.spentUsd.toFixed(4)} >= $${maxCost.toFixed(2)})`);
      return "limit";
    }
  }
  persistCliSession(state, { cwd, model, effort });
  if (jsonMode) emitDone("max_turns", state, maxTurns);
  else console.error(`  ${amber("!", USE_ERR_COLOR)} Reached max turns (${maxTurns})`);
  return "limit";
}

// ── Update notice ───────────────────────────────────────────────────────────
// Asks oneai.company once an hour which version is current. The npm, PyPI and Rust CLIs share the
// cached answer. The feed only supplies version numbers; the update commands are fixed in here.
const UPDATE_FEED_URL = "https://oneai.company/updates/ofch.json";
const UPDATE_INTERVAL_MS = 60 * 60 * 1000;
const UPDATE_RETRY_MS = 2 * 60 * 1000;
const UPDATE_SNOOZE_MS = 24 * 60 * 60 * 1000;
const UPDATE_CHANNELS = ["npm", "pypi", "crates", "github"];

let updateChecksOn = false;
let updateNoticeShown = false;
let updateRequest = null;

const updateCachePath = () => path.join(configDir(), "update-check.json");

function parseVersion(value) {
  const m = /^(\d{1,6})\.(\d{1,6})\.(\d{1,6})$/.exec(typeof value === "string" ? value : "");
  return m ? m.slice(1).map(Number) : null;
}

function isNewerVersion(candidate, current) {
  const a = parseVersion(candidate);
  const b = parseVersion(current);
  if (!a || !b) return false;
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i] > b[i];
  return false;
}

function readUpdateCache() {
  try {
    const raw = JSON.parse(fs.readFileSync(updateCachePath(), "utf8"));
    return raw && typeof raw === "object" ? raw : {};
  } catch {
    return {};
  }
}

function writeUpdateCache(patch) {
  try {
    const merged = { ...readUpdateCache(), ...patch };
    for (const [k, v] of Object.entries(merged)) {
      if (v === undefined) delete merged[k];
    }
    writePrivateFileAtomic(updateCachePath(), JSON.stringify(merged) + "\n");
  } catch {
    // A read-only home only means we ask again next time.
  }
}

function isUpdateSnoozed(cache, latest, now = Date.now()) {
  const until = Number(cache.snoozed_until_ms || 0);
  return cache.snoozed_version === latest && until > now && until - now <= UPDATE_SNOOZE_MS;
}

function startUpdateCheck(args) {
  updateChecksOn =
    IS_ERR_TTY &&
    !process.env.CI &&
    !process.env.OFCH_NO_UPDATE_CHECK &&
    !process.env.NO_UPDATE_NOTIFIER &&
    args[0] !== "exec" &&
    args[0] !== "update" &&
    !args.includes("--json");
  if (!updateChecksOn) return;
  process.on("exit", () => showUpdateNotice(process.stderr));

  const cache = readUpdateCache();
  const now = Date.now();
  const wait = Number(cache.next_check_ms) - now;
  if (wait > 0 && wait <= UPDATE_INTERVAL_MS) return;

  const save = (latest, wait) => {
    updateRequest = null;
    writeUpdateCache({ next_check_ms: now + wait, latest });
  };
  const failed = () => updateRequest && save(cache.latest || {}, UPDATE_RETRY_MS);
  // node:https instead of fetch: destroy() also drops a connection that is still opening, so an
  // unreachable network cannot keep a finished command waiting.
  const url = process.env.OFCH_UPDATE_FEED_URL || UPDATE_FEED_URL;
  try {
    validateExternalHttpUrl(url, true);
    updateRequest = (url.startsWith("http:") ? http : https).get(url, { headers: { "User-Agent": `ofch-npm/${VERSION}` }, timeout: 3000 }, (res) => {
      let body = "";
      res.setEncoding("utf8");
      res.on("data", (chunk) => {
        body += chunk;
        if (body.length > 65_536) res.destroy();
      });
      res.on("error", failed);
      res.on("end", () => {
        try {
          if (res.statusCode !== 200) throw new Error(`HTTP ${res.statusCode}`);
          const { cli } = JSON.parse(body);
          save(Object.fromEntries(UPDATE_CHANNELS.filter((c) => parseVersion(cli[c])).map((c) => [c, cli[c]])), UPDATE_INTERVAL_MS);
        } catch {
          failed();
        }
      });
    });
    updateRequest.on("timeout", () => updateRequest?.destroy(new Error("timeout")));
    updateRequest.on("error", failed);
  } catch {
    failed();
  }
}

/** Never keep a finished command waiting for the update check. */
function endUpdateCheck() {
  const pending = updateRequest;
  updateRequest = null;
  pending?.destroy();
}

function updateInfo(scriptPath = process.argv[1] || "") {
  let file = scriptPath;
  try {
    file = fs.realpathSync(scriptPath);
  } catch {
    // Keep the path as given.
  }
  const where = file.replaceAll("\\", "/");
  if (where.includes("/_npx/")) {
    return { command: "npx @oneai-company/ofch@latest", program: "npx", args: ["@oneai-company/ofch@latest"], ephemeral: true };
  }
  if (where.includes("/.bun/")) {
    return { command: "bun add -g @oneai-company/ofch@latest", program: "bun", args: ["add", "-g", "@oneai-company/ofch@latest"], ephemeral: false };
  }
  if (/\/\.?pnpm\//.test(where)) {
    return { command: "pnpm add -g @oneai-company/ofch@latest", program: "pnpm", args: ["add", "-g", "@oneai-company/ofch@latest"], ephemeral: false };
  }
  return { command: "npm i -g @oneai-company/ofch@latest", program: "npm", args: ["i", "-g", "@oneai-company/ofch@latest"], ephemeral: false };
}

function updateCommand(scriptPath = process.argv[1] || "") {
  return updateInfo(scriptPath).command;
}

function showUpdateNotice(stream) {
  if (!updateChecksOn || updateNoticeShown) return;
  const latest = readUpdateCache().latest?.npm;
  if (!isNewerVersion(latest, VERSION)) return;
  updateNoticeShown = true;
  const info = updateInfo();
  const c = Boolean(stream.isTTY) && !process.env.NO_COLOR && process.env.TERM !== "dumb";
  const hint = info.ephemeral ? "" : `  ${dim("(run `ofch update`)", c)}`;
  stream.write(
    `\n${accent("▌", c)} ${bold("Update available", c)}  ${dim(`${VERSION} →`, c)} ${bold(accent(latest, c), c)}${hint}\n` +
      `${accent("▌", c)} ${info.command}\n\n`,
  );
}

function fetchLatestVersions() {
  const url = process.env.OFCH_UPDATE_FEED_URL || UPDATE_FEED_URL;
  return new Promise((resolve) => {
    try {
      validateExternalHttpUrl(url, true);
      const req = (url.startsWith("http:") ? http : https).get(url, { headers: { "User-Agent": `ofch-npm/${VERSION}` }, timeout: 3000 }, (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => {
          body += chunk;
          if (body.length > 65_536) res.destroy();
        });
        res.on("error", () => resolve(null));
        res.on("end", () => {
          try {
            if (res.statusCode !== 200) return resolve(null);
            const { cli } = JSON.parse(body);
            resolve(Object.fromEntries(UPDATE_CHANNELS.filter((ch) => parseVersion(cli?.[ch])).map((ch) => [ch, cli[ch]])));
          } catch {
            resolve(null);
          }
        });
      });
      req.on("timeout", () => { req.destroy(); resolve(null); });
      req.on("error", () => resolve(null));
    } catch {
      resolve(null);
    }
  });
}

function runPackageUpdate(info, latest) {
  console.log(`${accent("▌")} ${dim(info.command)}\n`);
  const res = spawnSync(info.program, info.args, { stdio: "inherit", shell: process.platform === "win32" });
  if (res.status === 0) {
    writeUpdateCache({ snoozed_version: undefined, snoozed_until_ms: undefined });
    console.log(`\n${accent("✓")} Updated to ${bold(accent(latest))}. Restart ${bold("ofch")} to use the new version.\n`);
    return true;
  }
  const detail = res.error ? res.error.message : `exited with status ${res.status}`;
  console.log(`\n${red("✗")} Update failed (${detail}). Run manually:\n  ${info.command}\n`);
  return false;
}

async function promptUpdateIfAvailable() {
  if (!updateChecksOn || updateNoticeShown) return;
  const cache = readUpdateCache();
  const latest = cache.latest?.npm;
  if (!isNewerVersion(latest, VERSION)) return;
  updateNoticeShown = true;
  if (isUpdateSnoozed(cache, latest)) return;

  const info = updateInfo();
  if (info.ephemeral || !process.stdin.isTTY || !process.stdout.isTTY) {
    console.log(
      `${accent("▌")} ${bold("Update available")}  ${dim(`${VERSION} →`)} ${bold(accent(latest))}\n` +
        `${accent("▌")} ${info.command}\n`,
    );
    return;
  }

  console.log(`${accent("▌")} ${bold("Update available")}  ${dim(`${VERSION} →`)} ${bold(accent(latest))}\n`);
  const picked = await selectMenu(
    "Update OFCH?",
    [
      { value: "update", label: "Update now", meta: `Run ${info.command}` },
      { value: "later", label: "Ask later", meta: "Remind me tomorrow (or run /update)" },
    ],
    "update",
  );
  if (picked === "update") {
    runPackageUpdate(info, latest);
  } else {
    if (picked === "later") {
      writeUpdateCache({ snoozed_version: latest, snoozed_until_ms: Date.now() + UPDATE_SNOOZE_MS });
    }
    console.log(dim("  Skipped for now — run /update anytime.\n"));
  }
}

async function cmdUpdate() {
  updateNoticeShown = true;
  const info = updateInfo();
  if (process.stdout.isTTY) process.stdout.write(dim("  Checking for updates..."));
  const latestMap = await fetchLatestVersions();
  if (process.stdout.isTTY) process.stdout.write("\r\x1b[2K");
  if (!latestMap) {
    console.log(`${amber("!")} Could not check for updates (network unreachable).\n${dim(`  Manual update: ${info.command}`)}\n`);
    return false;
  }
  writeUpdateCache({ next_check_ms: Date.now() + UPDATE_INTERVAL_MS, latest: latestMap });
  const latest = latestMap.npm;
  if (!isNewerVersion(latest, VERSION)) {
    writeUpdateCache({ snoozed_version: undefined, snoozed_until_ms: undefined });
    console.log(`${accent("✓")} OFCH ${bold(`v${VERSION}`)} is already up to date.\n`);
    return true;
  }
  console.log(`${accent("▌")} ${bold("Update available")}  ${dim(`${VERSION} →`)} ${bold(accent(latest))}`);
  if (info.ephemeral) {
    console.log(`${amber("!")} Running via ${bold("npx")}. Exit and run:\n  ${info.command}\n`);
    return true;
  }
  return runPackageUpdate(info, latest);
}

async function cmdRun(prompt, opts, initialState = null) {
  const state = initialState || { contents: [], turnState: {}, baseThinking: "", spentUsd: 0, totalTurns: 0 };
  process.exitCode = EXIT_CODES[await runTurnLoop(prompt, opts, state)];
}

const SLASH_COMMANDS = [
  { cmd: "/model", desc: "Switch model (live picker or /model <id>)" },
  { cmd: "/keys", desc: "Configure local API keys or GCP Vertex (gcloud)" },
  { cmd: "/account", desc: "Show account, workspace & clickable Billing/Admin link" },
  { cmd: "/savings", desc: "Show estimated session savings vs Claude Code & Antigravity" },
  { cmd: "/effort", desc: "Set reasoning effort (auto | low | medium | high | xhigh)" },
  { cmd: "/diff", desc: "Show colorized git diff in current workspace" },
  { cmd: "/resume", desc: "Resume a previous saved OFCH session" },
  { cmd: "/theme", desc: "Switch halftone theme (pine | ice | amber | wine)" },
  { cmd: "/confirm", desc: "Ask before every command (saved)" },
  { cmd: "/doctor", desc: "Run environment, auth, and cloud health check" },
  { cmd: "/update", desc: "Check for updates and upgrade OFCH" },
  { cmd: "/status", desc: "Show active session, org, and API endpoint" },
  { cmd: "/login", desc: "Sign in to One AI Cloud via browser" },
  { cmd: "/logout", desc: "Clear local session credentials" },
  { cmd: "/clear", desc: "Clear current session context" },
  { cmd: "/help", desc: "List available slash commands" },
  { cmd: "/exit", desc: "Quit interactive session" },
];

function showFullBrand() {
  const envRaw = String(process.env.OFCH_FULL_BRAND || "").trim().toLowerCase();
  if (["1", "true", "yes", "on"].includes(envRaw)) return true;
  if (["0", "false", "no", "off"].includes(envRaw)) return false;
  try {
    const home = process.env.ONEAI_OFCH_HOME || path.join(os.homedir(), ".one-ai-company-ofch");
    const raw = fs.readFileSync(path.join(home, "settings.json"), "utf8");
    return JSON.parse(raw)?.show_full_brand_name === true;
  } catch {
    return false;
  }
}

function brandTagline() {
  return showFullBrand() ? "One Fucking Cheap Harness" : "One AI Company";
}

const EFFORT_OPTIONS = [
  { value: "auto", label: "auto", meta: "Adaptive · max savings" },
  { value: "low", label: "low", meta: "Fastest & cheapest" },
  { value: "medium", label: "medium", meta: "Balanced speed & depth" },
  { value: "high", label: "high", meta: "Deep multi-file reasoning" },
  { value: "xhigh", label: "xhigh", meta: "Maximum reasoning budget" },
];

function effortOptions() {
  const autoMeta = showFullBrand()
    ? "Fucking trust us (max savings · adaptive)"
    : "Adaptive · max savings";
  return EFFORT_OPTIONS.map((e) => (e.value === "auto" ? { ...e, meta: autoMeta } : e));
}

const FALLBACK_MODELS = [
  { id: "claude-auto", label: "Claude Auto — Smart routing (Sonnet 5.6 low/high)", provider: "anthropic" },
  { id: "gemini-auto", label: "Gemini Auto — Smart routing (Gemini 4 Neon / Helium)", provider: "vertex" },
  { id: "openai-auto", label: "OpenAI Auto — Smart routing (GPT-5.5 / mini)", provider: "openai" },
  { id: "claude-sonnet-5-6", label: "Claude Sonnet 5.6", provider: "anthropic" },
  { id: "claude-opus-5-6", label: "Claude Opus 5.6", provider: "anthropic" },
  { id: "claude-opus-5-5", label: "Claude Opus 5.5", provider: "anthropic" },
  { id: "gemini-4-neon", label: "Gemini 4 Neon", provider: "vertex" },
  { id: "gpt-5.5", label: "GPT-5.5", provider: "openai" },
  { id: "gemini-2.5-pro", label: "Gemini 2.5 Pro", provider: "vertex" },
  { id: "claude-sonnet-4-6", label: "Claude Sonnet 4.6", provider: "anthropic" },
  { id: "claude-opus-4-6", label: "Claude Opus 4.6", provider: "anthropic" },
];

async function fetchAllowedModels(sess, strict = false) {
  if (!sess?.token) return strict ? null : FALLBACK_MODELS;
  const base = effectiveApiBaseUrl(sess);
  try {
    validateExternalHttpUrl(base, true);
  } catch {
    return strict ? null : FALLBACK_MODELS;
  }
  const orgId = encodeURIComponent(sess.user?.org_id || sess.org?.id || "");
  const qs = orgId ? `?org_id=${orgId}` : "";
  try {
    const res = await fetch(`${base}/api/v1/models${qs}`, {
      method: "GET",
      headers: {
        Authorization: `Bearer ${sess.token}`,
        "X-OneAI-Client-Version": VERSION,
      },
      redirect: "error",
    });
    if (!res.ok) return strict ? null : FALLBACK_MODELS;
    const data = await res.json();
    if (Array.isArray(data?.models) && data.models.length > 0) {
      return data.models
        .map((m) => ({
          id: String(m.id || ""),
          label: String(m.label || m.id || ""),
          provider: String(m.provider || ""),
        }))
        .filter((m) => m.id);
    }
  } catch {
    // offline or transient failure
  }
  return strict ? null : FALLBACK_MODELS;
}

/**
 * Zero-dependency interactive arrow-key picker (↑/↓, Enter, Esc, or 1-9).
 */
async function selectMenu(title, items, currentValue) {
  if (!process.stdin.isTTY || !process.stdout.isTTY || items.length === 0) return null;
  let idx = Math.max(0, items.findIndex((it) => it.value === currentValue));
  let renderedLines = 0;

  const render = () => {
    if (renderedLines > 0) {
      process.stdout.write(`\x1b[${renderedLines}A\x1b[0J`);
    }
    const out = [
      `  ${bold(title)} ${dim("(↑/↓ to move · Enter to select · Esc to cancel)")}`,
      ...items.map((it, i) => {
        const active = i === idx;
        const isCurrent = it.value === currentValue;
        const pointer = active ? accent("❯") : " ";
        const num = dim(`${i + 1}.`);
        const main = active ? bold(accent(it.label)) : it.label;
        const meta = it.meta ? `  ${dim(it.meta)}` : "";
        const tag = isCurrent ? ` ${accent("●")}` : "";
        return `  ${pointer} ${num} ${main}${meta}${tag}`;
      }),
    ];
    renderedLines = out.length;
    process.stdout.write(out.join("\n") + "\n");
  };

  return await new Promise((resolve) => {
    const wasRaw = process.stdin.isRaw;
    readline.emitKeypressEvents(process.stdin);
    if (process.stdin.setRawMode) process.stdin.setRawMode(true);
    process.stdin.resume();

    const cleanup = (result) => {
      process.stdin.removeListener("keypress", onKey);
      if (process.stdin.setRawMode) process.stdin.setRawMode(Boolean(wasRaw));
      if (renderedLines > 0) {
        process.stdout.write(`\x1b[${renderedLines}A\x1b[0J`);
      }
      resolve(result);
    };

    const onKey = (str, key) => {
      if (!key) return;
      if (key.name === "up" || (key.ctrl && key.name === "p")) {
        idx = (idx - 1 + items.length) % items.length;
        render();
      } else if (key.name === "down" || (key.ctrl && key.name === "n")) {
        idx = (idx + 1) % items.length;
        render();
      } else if (key.name === "return" || key.name === "enter") {
        cleanup(items[idx].value);
      } else if (key.name === "escape" || (key.ctrl && key.name === "c")) {
        cleanup(null);
      } else if (str && /^[1-9]$/.test(str)) {
        const pick = Number(str) - 1;
        if (pick < items.length) cleanup(items[pick].value);
      }
    };

    render();
    process.stdin.on("keypress", onKey);
  });
}

/** Make invisible characters visible, so a command cannot hide or rewrite part of itself on screen. */
function visibleText(text) {
  const hidden = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g;
  return String(text).replace(hidden, (ch) => `\\u{${ch.codePointAt(0).toString(16)}}`);
}

/**
 * Asks before a command runs. Shows the whole command: anything left out would be approved without being seen.
 * Returns "run", "all" or "skip". Ctrl+C means no, and stops the whole turn.
 */
async function confirmCommand(title, command) {
  const c = USE_ERR_COLOR;
  readline.emitKeypressEvents(process.stdin);
  process.stdin.setRawMode(true);
  process.stdin.resume();
  // Keys typed before the question appears are not an answer to it
  await new Promise((resolve) => setTimeout(resolve, 50));

  console.error(`  ${amber("?", c)} ${bold(visibleText(title || "Approve command?"), c)}`);
  for (const [i, line] of visibleText(command).split("\n").entries()) console.error(`    ${dim(i === 0 ? "$" : " ", c)} ${line}`);
  process.stderr.write(`  ${accent("›", c)} [${bold("y", c)}] run · [${bold("n", c)}] skip · [${bold("a", c)}] approve rest of session: `);
  const choice = await new Promise((resolve) => {
    const answers = { y: "run", return: "run", enter: "run", n: "skip", escape: "skip", a: "all" };
    const onKey = (_, key = {}) => {
      const stop = key.ctrl && key.name === "c";
      if (stop) runningTurn?.abort();
      const picked = stop ? "skip" : !key.ctrl && !key.meta && answers[key.name];
      if (!picked) return;
      process.stdin.removeListener("keypress", onKey);
      resolve(picked);
    };
    process.stdin.on("keypress", onKey);
  });
  process.stdin.setRawMode(false);
  process.stderr.write("\n");
  return choice;
}

/**
 * Raw-mode interactive prompt with LIVE inline slash-command & argument
 * autocomplete dropdown as you type `/` + live status footer.
 */
async function readInteractivePrompt({ getSuggestions, history, statusLine }) {
  if (!process.stdin.isTTY || !process.stdout.isTTY) return null;

  return await new Promise((resolve) => {
    let buf = "";
    let cursor = 0;
    let selIdx = 0;
    let menuDismissed = false;
    let histIdx = history.length;
    let draftBeforeHist = "";
    let prevCursorRow = 0;

    const wasRaw = process.stdin.isRaw;
    readline.emitKeypressEvents(process.stdin);
    if (process.stdin.setRawMode) process.stdin.setRawMode(true);
    process.stdin.resume();

    const activeSuggestions = () => {
      if (menuDismissed) return [];
      const list = getSuggestions(buf);
      if (selIdx >= list.length) selIdx = Math.max(0, list.length - 1);
      return list;
    };

    const moveToPromptOrigin = () => {
      if (prevCursorRow > 0) {
        process.stdout.write(`\x1b[${prevCursorRow}A`);
      }
      process.stdout.write("\r\x1b[0J");
    };

    const render = () => {
      const cols = Math.max(20, process.stdout.columns || 80);
      const suggestions = activeSuggestions();
      moveToPromptOrigin();

      const promptText = `${accent("›")} ${buf}`;
      process.stdout.write(promptText);

      // Compute exact wrapped row geometry for `› ${buf}`
      const totalChars = 2 + buf.length;
      const endRow = totalChars > 0 ? Math.floor((totalChars - 1) / cols) : 0;
      // If text ended exactly on the right margin, terminal stays on endRow until next char
      const endAtMargin = totalChars > 0 && totalChars % cols === 0;
      const cursorPos = 2 + cursor;
      const cursorRow = Math.floor(cursorPos / cols);
      const cursorCol = cursorPos % cols;

      const below = [];
      if (suggestions.length > 0) {
        for (const [i, it] of suggestions.slice(0, 7).entries()) {
          const active = i === selIdx;
          const ptr = active ? accent("❯") : " ";
          const lbl = active ? bold(accent(it.label.padEnd(22))) : it.label.padEnd(22);
          const desc = it.desc ? dim(it.desc) : "";
          below.push(truncateVisible(`  ${ptr} ${lbl} ${desc}`, cols - 1));
        }
      } else if (statusLine) {
        below.push(truncateVisible(statusLine, cols - 1));
      }

      if (below.length > 0) {
        process.stdout.write("\n" + below.join("\n"));
        const curRowAfterBelow = endRow + below.length;
        const up = curRowAfterBelow - cursorRow;
        if (up > 0) process.stdout.write(`\x1b[${up}A`);
      } else {
        const curRowAfterPrompt = endAtMargin ? endRow : endRow;
        const up = curRowAfterPrompt - cursorRow;
        if (up > 0) process.stdout.write(`\x1b[${up}A`);
      }

      process.stdout.write("\r");
      if (cursorCol > 0) process.stdout.write(`\x1b[${cursorCol}C`);
      prevCursorRow = cursorRow;
    };

    const finish = (value) => {
      process.stdin.removeListener("keypress", onKey);
      if (process.stdin.setRawMode) process.stdin.setRawMode(Boolean(wasRaw));
      moveToPromptOrigin();
      prevCursorRow = 0;
      if (value !== null) {
        process.stdout.write(`${accent("›")} ${value}\n`);
      }
      resolve(value);
    };

    const onKey = (str, key = {}) => {
      if (key.ctrl && key.name === "c") {
        if (buf.length > 0) {
          buf = "";
          cursor = 0;
          selIdx = 0;
          menuDismissed = false;
          render();
        } else {
          finish(null);
        }
        return;
      }
      if (key.ctrl && key.name === "d" && buf.length === 0) {
        finish(null);
        return;
      }

      const suggestions = activeSuggestions();

      if (key.name === "escape") {
        if (suggestions.length > 0) {
          menuDismissed = true;
          render();
        }
        return;
      }

      if (key.name === "tab") {
        if (suggestions.length > 0) {
          const picked = suggestions[selIdx];
          buf = picked.insert;
          cursor = buf.length;
          selIdx = 0;
          menuDismissed = false;
          render();
        }
        return;
      }

      if (key.name === "up") {
        if (suggestions.length > 0) {
          selIdx = (selIdx - 1 + suggestions.length) % suggestions.length;
          render();
        } else if (history.length > 0 && histIdx > 0) {
          if (histIdx === history.length) draftBeforeHist = buf;
          histIdx--;
          buf = history[histIdx];
          cursor = buf.length;
          menuDismissed = true;
          render();
        }
        return;
      }

      if (key.name === "down") {
        if (suggestions.length > 0) {
          selIdx = (selIdx + 1) % suggestions.length;
          render();
        } else if (histIdx < history.length) {
          histIdx++;
          buf = histIdx === history.length ? draftBeforeHist : history[histIdx];
          cursor = buf.length;
          menuDismissed = true;
          render();
        }
        return;
      }

      if (key.name === "return" || key.name === "enter") {
        if (suggestions.length > 0) {
          const picked = suggestions[selIdx];
          const trimmed = buf.trim();
          if (picked.submitOnEnter || trimmed !== picked.insert.trim()) {
            finish(picked.insert.trim());
            return;
          }
        }
        finish(buf);
        return;
      }

      if (key.name === "left") {
        if (cursor > 0) cursor--;
        render();
        return;
      }
      if (key.name === "right") {
        if (cursor < buf.length) cursor++;
        render();
        return;
      }
      if (key.name === "home" || (key.ctrl && key.name === "a")) {
        cursor = 0;
        render();
        return;
      }
      if (key.name === "end" || (key.ctrl && key.name === "e")) {
        cursor = buf.length;
        render();
        return;
      }
      if (key.ctrl && key.name === "u") {
        buf = buf.slice(cursor);
        cursor = 0;
        selIdx = 0;
        menuDismissed = false;
        render();
        return;
      }
      if (key.name === "backspace") {
        if (cursor > 0) {
          buf = buf.slice(0, cursor - 1) + buf.slice(cursor);
          cursor--;
          selIdx = 0;
          menuDismissed = false;
          render();
        }
        return;
      }
      if (key.name === "delete") {
        if (cursor < buf.length) {
          buf = buf.slice(0, cursor) + buf.slice(cursor + 1);
          selIdx = 0;
          menuDismissed = false;
          render();
        }
        return;
      }

      if (str && !key.ctrl && !key.meta && str >= " ") {
        buf = buf.slice(0, cursor) + str + buf.slice(cursor);
        cursor += str.length;
        selIdx = 0;
        menuDismissed = false;
        render();
      }
    };

    render();
    process.stdin.on("keypress", onKey);
  });
}

function hydrateStateFromRecord(rec) {
  return {
    id: isValidSessionId(rec.id) ? rec.id : makeSessionId(),
    title: rec.title || "",
    contents: addMissingAnswers(Array.isArray(rec.contents) ? rec.contents : []),
    turnState: rec.turn_state && typeof rec.turn_state === "object" ? rec.turn_state : {},
    baseThinking: rec.base_thinking_level || "",
    spentUsd: Number(rec.spent_usd) || 0,
    totalTurns: Number(rec.turns) || 0,
    lastCtxTok: 0,
    lastCachePct: 0,
  };
}

function activeProviderLabel(model, org = null) {
  const keys = loadLocalKeys();
  const prov = providerForModel(model);
  const vaultProviders = orgVaultSummary(org);

  if (prov === "anthropic") {
    if (process.env.ANTHROPIC_API_KEY) return `${accent("Anthropic")} ${dim("(env ANTHROPIC_API_KEY)")}`;
    if (keys.anthropic_api_key) return `${accent("Anthropic")} ${dim("(local key)")}`;
    if (vaultProviders.includes("anthropic")) return `${accent("Anthropic")} ${dim("(Org Vault)")}`;
    return `${amber("none")} ${dim("— run /keys")}`;
  }
  if (prov === "openai") {
    if (process.env.OPENAI_API_KEY) return `${accent("OpenAI")} ${dim("(env OPENAI_API_KEY)")}`;
    if (keys.openai_api_key) return `${accent("OpenAI")} ${dim("(local key)")}`;
    if (vaultProviders.includes("openai")) return `${accent("OpenAI")} ${dim("(Org Vault)")}`;
    return `${amber("none")} ${dim("— run /keys")}`;
  }
  if (prov === "bedrock") {
    const reg = (process.env.AWS_REGION || keys.bedrock_region || "us-east-1").trim();
    if (process.env.AWS_BEARER_TOKEN_BEDROCK || process.env.BEDROCK_API_KEY) return `${accent("AWS Bedrock")} ${dim(`(env · ${reg})`)}`;
    if (keys.bedrock_api_key) return `${accent("AWS Bedrock")} ${dim(`(local key · ${reg})`)}`;
    if (vaultProviders.includes("bedrock")) return `${accent("AWS Bedrock")} ${dim("(Org Vault)")}`;
    return `${amber("none")} ${dim("— run /keys")}`;
  }

  // Gemini / Vertex
  const explicitVertex = String(model || "").trim().toLowerCase().startsWith("vertex/");
  if (!explicitVertex) {
    if (process.env.GEMINI_API_KEY) return `${accent("Gemini API")} ${dim("(env GEMINI_API_KEY)")}`;
    if (keys.gemini_api_key) return `${accent("Gemini API")} ${dim("(local key)")}`;
  }
  const explicitProject = (keys.vertex_project || process.env.VERTEX_PROJECT || "").trim();
  const orgCoversModel = explicitVertex
    ? vaultProviders.includes("vertex")
    : vaultProviders.includes("vertex") || vaultProviders.includes("gemini");
  if (!explicitProject && orgCoversModel) {
    const v = vaultProviders.includes("vertex") ? "Vertex AI" : "Gemini API";
    return `${accent(v)} ${dim("(Org Vault)")}`;
  }
  const project = detectGcloudProject();
  if (project && fetchGcloudAccessToken()) {
    const loc = (keys.vertex_location || process.env.VERTEX_LOCATION || "global").trim();
    return `${accent("Vertex AI")} ${dim(`(gcloud · ${project} · ${loc})`)}`;
  }
  return `${amber("none")} ${dim("— run /keys or gcloud auth login")}`;
}

function printWelcomeBanner(sess, opts, cwd, resumedRec = null) {
  const account = sess?.token
    ? `${accent("●")} ${sess.user?.email || "signed in"} ${dim(`(${sess.org?.name || "workspace"})`)}`
    : `${amber("○")} Not signed in ${dim("— run /login")}`;
  const emblem = renderHalftoneEmblem(Math.floor(Date.now() / 1000) % 10);
  const infoLines = [
    `${bold("OFCH")} ${dim(`v${VERSION} · ${brandTagline()}`)}`,
    `${dim("Account:")}   ${account}`,
    `${dim("Model:")}     ${bold(opts.model)} ${dim(`(effort: ${opts.effort} · theme: ${activeThemeName})`)}`,
    `${dim("Provider:")}  ${activeProviderLabel(opts.model, sess?.org)}`,
    `${dim("Workspace:")} ${dim(cwd)}`,
    resumedRec
      ? `${accent("↻")} ${dim(`Resumed: ${resumedRec.title.slice(0, 44)} ($${Number(resumedRec.spent_usd || 0).toFixed(4)})`)}`
      : dim("Type / for live commands · ↑/↓ + Enter or Tab"),
  ];
  const combined = emblem.map((art, i) => `${art}   ${infoLines[i] || ""}`);
  console.log("");
  console.log(drawBox(combined));
  console.log("");
}

async function cmdInteractive(opts, initialRecord = null) {
  let sess = loadSession();
  let allowedModels = await fetchAllowedModels(sess);
  const cwd = path.resolve(opts.workspace || process.cwd());
  if (!opts.model) opts.model = initialRecord?.model || DEFAULT_MODEL;
  if (!opts.effort) opts.effort = initialRecord?.effort || "auto";

  printWelcomeBanner(sess, opts, cwd, initialRecord);
  await promptUpdateIfAvailable();

  let state = initialRecord
    ? hydrateStateFromRecord(initialRecord)
    : { contents: [], turnState: {}, baseThinking: "", spentUsd: 0, totalTurns: 0, lastCtxTok: 0, lastCachePct: 0 };
  const history = [];

  const getSuggestions = (input) => {
    if (!input.startsWith("/")) return [];
    if (input.startsWith("/model ")) {
      const q = input.slice(7).toLowerCase();
      return allowedModels
        .filter((m) => m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q))
        .map((m) => ({
          label: m.id,
          desc: [m.label !== m.id ? m.label : "", m.provider].filter(Boolean).join(" · "),
          insert: `/model ${m.id}`,
          submitOnEnter: true,
        }));
    }
    if (input.startsWith("/effort ")) {
      const q = input.slice(8).toLowerCase();
      return effortOptions()
        .filter((e) => e.value.startsWith(q))
        .map((e) => ({
          label: e.value,
          desc: e.meta,
          insert: `/effort ${e.value}`,
          submitOnEnter: true,
        }));
    }
    if (input.startsWith("/theme ")) {
      const q = input.slice(7).toLowerCase();
      return Object.values(THEMES)
        .filter((t) => t.label.startsWith(q))
        .map((t) => ({
          label: t.label,
          desc: t.desc,
          insert: `/theme ${t.label}`,
          submitOnEnter: true,
        }));
    }
    const q = input.toLowerCase();
    return SLASH_COMMANDS
      .filter((c) => c.cmd.startsWith(q))
      .map((c) => ({
        label: c.cmd,
        desc: c.desc,
        insert: c.cmd === "/model" || c.cmd === "/effort" || c.cmd === "/theme" ? `${c.cmd} ` : c.cmd,
        submitOnEnter: c.cmd !== "/model" && c.cmd !== "/effort" && c.cmd !== "/theme",
      }));
  };

  while (true) {
    const git = getGitInfo(cwd);
    const gitPart = git ? `${git.branch}${git.dirty ? "*" : ""}` : path.basename(cwd);
    const ctxPart = state.lastCtxTok ? ` · ${(state.lastCtxTok / 1000).toFixed(1)}k ctx (${state.lastCachePct}% cached)` : "";
    const savPart = formatSavingsCompact(state.spentUsd, sess?.org);
    const statusLine = dim(`  ${gitPart} · ${opts.model} (${opts.effort})${ctxPart} · $${state.spentUsd.toFixed(4)}${savPart ? ` · ${savPart}` : ""}`);

    const rawLine = await readInteractivePrompt({ getSuggestions, history, statusLine });
    if (rawLine === null) {
      console.log("");
      return;
    }
    const line = rawLine.trim();
    if (!line) continue;
    history.push(line);

    if (line === "/exit" || line === "/quit" || line === "exit") {
      return;
    }
    if (line === "/clear") {
      state = { contents: [], turnState: {}, baseThinking: "", spentUsd: 0, totalTurns: 0, lastCtxTok: 0, lastCachePct: 0 };
      console.log(dim("  Session context cleared.\n"));
      continue;
    }
    if (line === "/keys") {
      await cmdKeys();
      continue;
    }
    if (line === "/account") {
      printAccount();
      continue;
    }
    if (line === "/savings") {
      printSavings(state.spentUsd, sess?.org);
      continue;
    }
    if (line === "/diff") {
      printGitDiff(cwd);
      continue;
    }
    if (line === "/confirm") {
      opts.confirm = !opts.confirm;
      saveConfig({ confirm: opts.confirm });
      console.log(`${accent("✓")} Bash command confirmation ${opts.confirm ? bold("enabled") : dim("disabled")}.\n`);
      continue;
    }
    if (line === "/doctor") {
      await cmdDoctor();
      continue;
    }
    if (line === "/update") {
      await cmdUpdate();
      continue;
    }
    if (line === "/resume") {
      const saved = listCliSessions(9);
      if (saved.length === 0) {
        console.log(dim("  No saved sessions yet.\n"));
        continue;
      }
      const pickedId = await selectMenu(
        "Resume session",
        saved.map((rec) => ({
          value: rec.id,
          label: (rec.title || rec.id).slice(0, 40),
          meta: `${path.basename(rec.cwd || ".")} · $${Number(rec.spent_usd || 0).toFixed(4)} · ${String(rec.updated_at || "").slice(0, 16).replace("T", " ")}`,
        })),
        state.id,
      );
      if (pickedId) {
        const rec = saved.find((r) => r.id === pickedId);
        if (rec) {
          state = hydrateStateFromRecord(rec);
          if (rec.model) opts.model = rec.model;
          if (rec.effort) opts.effort = rec.effort;
          console.log(`${accent("✓")} Resumed ${bold(rec.title || rec.id)} ${dim(`($${state.spentUsd.toFixed(4)})`)}\n`);
        }
      }
      continue;
    }
    if (line === "/theme") {
      const picked = await selectMenu(
        "Select halftone theme",
        Object.values(THEMES).map((t) => ({ value: t.label, label: t.label, meta: t.desc })),
        activeThemeName,
      );
      if (picked && THEMES[picked]) {
        activeThemeName = picked;
        saveConfig({ theme: picked });
        printWelcomeBanner(sess, opts, cwd);
      }
      continue;
    }
    if (line.startsWith("/theme ")) {
      const next = line.slice(7).trim().toLowerCase();
      if (THEMES[next]) {
        activeThemeName = next;
        saveConfig({ theme: next });
        printWelcomeBanner(sess, opts, cwd);
      } else {
        console.log(`${red("✗")} Unknown theme "${next}". Choose: ${Object.keys(THEMES).join(", ")}\n`);
      }
      continue;
    }
    if (line === "/login") {
      await cmdLogin();
      sess = loadSession();
      allowedModels = await fetchAllowedModels(sess);
      console.log("");
      continue;
    }
    if (line === "/logout") {
      console.log((await revokeAndClearSession()) ? `${accent("✓")} Logged out.\n` : dim("  No active session.\n"));
      sess = null;
      allowedModels = FALLBACK_MODELS;
      continue;
    }
    if (line === "/status") {
      printStatus();
      console.log(`  ${dim("Model:")} ${bold(opts.model)} ${dim(`(effort: ${opts.effort} · theme: ${activeThemeName})`)}\n`);
      continue;
    }
    if (line === "/model") {
      allowedModels = await fetchAllowedModels(loadSession());
      const picked = await selectMenu(
        "Select model",
        allowedModels.map((m) => ({
          value: m.id,
          label: m.id,
          meta: [m.label !== m.id ? m.label : "", m.provider].filter(Boolean).join(" · "),
        })),
        opts.model,
      );
      if (picked) {
        opts.model = picked;
        console.log(`${accent("✓")} Model set to ${bold(picked)} ${dim("·")} ${activeProviderLabel(picked, sess?.org)}\n`);
      }
      continue;
    }
    if (line.startsWith("/model ")) {
      const next = line.slice(7).trim();
      if (next) {
        opts.model = next;
        console.log(`${accent("✓")} Model set to ${bold(next)} ${dim("·")} ${activeProviderLabel(next, sess?.org)}\n`);
      }
      continue;
    }
    if (line === "/effort") {
      const picked = await selectMenu("Select reasoning effort", effortOptions(), opts.effort);
      if (picked) {
        opts.effort = picked;
        console.log(`${accent("✓")} Effort set to ${bold(picked)}\n`);
      }
      continue;
    }
    if (line.startsWith("/effort ")) {
      const next = line.slice(8).trim().toLowerCase();
      if (EFFORT_OPTIONS.some((e) => e.value === next)) {
        opts.effort = next;
        console.log(`${accent("✓")} Effort set to ${bold(next)}\n`);
      } else {
        console.log(`${red("✗")} Unknown effort "${next}". Choose: auto, low, medium, high, xhigh\n`);
      }
      continue;
    }
    if (line === "/help") {
      console.log("");
      for (const c of SLASH_COMMANDS) {
        console.log(`  ${accent(c.cmd.padEnd(10))} ${dim(c.desc)}`);
      }
      console.log("");
      continue;
    }
    if (line.startsWith("/")) {
      const suggestions = SLASH_COMMANDS.filter((c) => c.cmd.startsWith(line.toLowerCase()));
      if (suggestions.length > 0) {
        console.log(dim(`  Did you mean: ${suggestions.map((c) => c.cmd).join(", ")}?\n`));
      } else {
        console.log(`${amber("!")} Unknown command ${bold(line)}. Type ${bold("/help")} for available commands.\n`);
      }
      continue;
    }

    await runTurnLoop(line, opts, state);
    console.log("");
  }
}

function printStatus() {
  const sData = loadSession();
  const base = effectiveApiBaseUrl(sData);
  if (!sData?.token) {
    console.log(`${amber("○")} Not signed in ${dim(`(API: ${base})`)}`);
    console.log(dim(`  Run ${bold("ofch login")} to authenticate.`));
    return;
  }
  const local = summarizeLocalProviders();
  const vault = orgVaultSummary(sData.org);
  console.log(`${accent("●")} Signed in as ${bold(sData.user?.email || "unknown")}`);
  console.log(`  ${dim("Workspace:")} ${sData.org?.name || sData.user?.org_id || "-"}`);
  console.log(`  ${dim("Providers:")} ${[...vault.map((v) => `vault:${v}`), ...local].join(", ") || dim("none (run ofch keys)")}`);
  console.log(`  ${dim("Account:")}   ${hyperlink(`${base}/admin`)}`);
}

function printHelp() {
  console.log(`
${badge1()}  ${bold("OFCH")} ${dim(`v${VERSION} · ${brandTagline()}`)}  ${hyperlink("https://oneai.company/harness")}

${bold("Usage")}
  ${accent("ofch")}                               Start interactive session
  ${accent("ofch -c | --continue")}               Resume the last session in this folder
  ${accent("ofch --resume")}                      Pick a previous session to resume
  ${accent("ofch login")}                         Sign in to One AI Cloud (opens browser)
  ${accent("ofch logout")}                        Clear local session credentials
  ${accent("ofch status")}                        Show active session and API endpoint
  ${accent("ofch doctor")}                        Check auth, API, models, BYOK, and git
  ${accent("ofch update")}                        Check for updates and upgrade OFCH
  ${accent("ofch")} ${dim('[options] "<prompt>"')}          Run a one-shot task (also reads piped stdin)
  ${accent("ofch exec --json")} ${dim('"<prompt>"')}       Headless NDJSON event stream (CI / T3 Code)

${bold("Options")}
  ${dim("-m, --model <id>")}                   Model ID ${dim(`(default: ${DEFAULT_MODEL})`)}
  ${dim("-e, --effort <level>")}               auto | low | medium | high | xhigh ${dim("(default: auto)")}
  ${dim("-w, --workspace <dir>")}              Workspace directory ${dim("(default: cwd)")}
  ${dim("-c, --continue")}                     Continue the last session in this folder
  ${dim("--resume")}                           Choose a saved session interactively
  ${dim("--json")}                             Emit newline-delimited JSON events
  ${dim("--confirm")}                          Ask before every command ${dim("(default in a terminal)")}
  ${dim("--trust")}                            Don't ask before commands
  ${dim("--theme <name>")}                     Halftone theme: pine | ice | amber | wine
  ${dim("--max-turns <n>")}                    Maximum turns ${dim(`(default: ${DEFAULT_MAX_TURNS})`)}
  ${dim("--max-cost <usd>")}                   Optional hard USD spend ceiling
  ${dim("--no-browser")}                       Don't auto-open browser during login
  ${dim("-v, --version")}                      Print version
  ${dim("-h, --help")}                         Show this help

${bold("Environment")}
  ${dim("OFCH_API_URL")}                       One AI Cloud base URL ${dim(`(default: ${DEFAULT_API_URL})`)}
  ${dim("OFCH_NO_UPDATE_CHECK=1")}             Don't look for new versions every hour
  ${dim("ANTHROPIC_API_KEY / OPENAI_API_KEY / GEMINI_API_KEY")}  Optional transient BYOK keys
`);
}

/** Reads the flags into `opts` and returns the prompt. Everything after `--` belongs to the prompt. */
function readFlags(args, opts) {
  const prompt = [];
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--") {
      prompt.push(...args.slice(i + 1));
      break;
    }
    const end = arg.startsWith("-") && arg.includes("=") ? arg.indexOf("=") : arg.length;
    const name = arg.slice(0, end);
    // A prompt can start with a dash too, for example a list. A flag has no spaces in its name.
    if (name === "-" || !name.startsWith("-") || /\s/.test(name)) {
      prompt.push(arg);
      continue;
    }
    const value = () => {
      const given = end < arg.length ? arg.slice(end + 1) : args[i + 1]?.startsWith("--") ? "" : args[++i];
      if (!given) throw new Error(`${name} needs a value.`);
      return given;
    };
    if (name === "-m" || name === "--model") opts.model = value();
    else if (name === "-e" || name === "--effort") opts.effort = value();
    else if (name === "-w" || name === "--workspace") opts.workspace = value();
    else if (name === "--theme") {
      const t = value().toLowerCase();
      if (THEMES[t]) activeThemeName = t;
    } else if (name === "--max-turns") {
      const v = value();
      opts.maxTurns = /^\d+$/.test(v) ? Number(v) : 0;
      if (!opts.maxTurns) throw new Error(`--max-turns needs a whole number like 20, not "${v}".`);
    } else if (name === "--max-cost") {
      const v = value();
      opts.maxCost = Number(v);
      if (!Number.isFinite(opts.maxCost) || opts.maxCost < 0) throw new Error(`--max-cost needs a number like 0.50, not "${v}".`);
    } else if (arg === "-c" || arg === "--continue") opts.continueSession = true;
    else if (arg === "--resume") opts.resumeSession = true;
    else if (arg === "--json") opts.json = true;
    else if (arg === "--confirm") opts.confirm = true;
    else if (arg === "--trust") opts.trust = true;
    else if (arg === "--no-browser") opts.noBrowser = true;
    else throw new Error(`Unknown option ${arg}. If it belongs to the prompt, put -- in front of the prompt.`);
  }
  return prompt.join(" ").trim();
}

async function main() {
  const args = process.argv.slice(2);
  // What follows `--` is the prompt
  const flags = args.includes("--") ? args.slice(0, args.indexOf("--")) : args;
  if (flags.includes("-h") || flags.includes("--help")) {
    printHelp();
    return;
  }
  if (flags.includes("-v") || flags.includes("--version")) {
    console.log(`ofch ${VERSION}`);
    return;
  }
  startUpdateCheck(args);
  if (args[0] === "login") {
    await cmdLogin({ noBrowser: args.includes("--no-browser") });
    return;
  }
  if (args[0] === "logout") {
    console.log((await revokeAndClearSession()) ? `${accent("✓")} Logged out.` : dim("No active session."));
    return;
  }
  if (args[0] === "status") {
    printStatus();
    return;
  }
  if (args[0] === "doctor") {
    await cmdDoctor();
    return;
  }
  if (args[0] === "update") {
    const ok = await cmdUpdate();
    if (!ok) process.exit(1);
    return;
  }
  if (args[0] === "keys") {
    await cmdKeys();
    return;
  }
  if (args[0] === "account") {
    printAccount();
    return;
  }

  const opts = { exec: args[0] === "exec" };
  const wrongUse = (problem) => {
    console.error(`${problem} Nothing was run.`);
    process.exitCode = 2;
  };
  let prompt;
  try {
    prompt = readFlags(args.slice(opts.exec ? 1 : 0), opts);
  } catch (err) {
    return wrongUse(err.message);
  }
  if (opts.confirm && (opts.json || !process.stdin.isTTY)) {
    return wrongUse("--confirm needs a terminal to ask in, so it can't be used with --json or piped input.");
  }
  if (!opts.exec && !opts.json && process.stdin.isTTY && IS_ERR_TTY) {
    // There is no sandbox here, so asking is the only protection
    const saved = loadConfig();
    opts.confirm ||= saved.confirm ?? !(opts.trust || saved.trust === true);
  }
  process.on("SIGINT", onInterrupt);

  const pipedInput = await readPipedStdin();
  if (pipedInput) prompt = addPiped(prompt, pipedInput);

  let resumedRecord = null;
  if (opts.continueSession) {
    resumedRecord = lastSessionIn(path.resolve(opts.workspace || process.cwd()));
    if (!resumedRecord && prompt) return wrongUse("No saved session in this folder, so there is nothing to continue.");
    if (!resumedRecord) console.error("No saved session in this folder yet. This is a new one.");
  } else if (opts.resumeSession && IS_TTY) {
    const saved = listCliSessions(9);
    if (saved.length > 0) {
      const pickedId = await selectMenu(
        "Resume session",
        saved.map((rec) => ({
          value: rec.id,
          label: (rec.title || rec.id).slice(0, 40),
          meta: `${path.basename(rec.cwd || ".")} · $${Number(rec.spent_usd || 0).toFixed(4)} · ${String(rec.updated_at || "").slice(0, 16).replace("T", " ")}`,
        })),
        null,
      );
      if (pickedId) resumedRecord = saved.find((r) => r.id === pickedId) || null;
    }
  }

  if (!prompt) {
    if (IS_TTY && !opts.exec) {
      await cmdInteractive(opts, resumedRecord);
    } else {
      printHelp();
    }
    return;
  }

  const initialState = resumedRecord ? hydrateStateFromRecord(resumedRecord) : null;
  await cmdRun(prompt, opts, initialState);
}

main().finally(() => {
  endUpdateCheck();
  process.stdin.pause(); // The program does not end while a terminal is read
}).catch((err) => {
  console.error(`${red("✗", USE_ERR_COLOR)} ${err?.message || String(err)}`);
  process.exit(1);
});
