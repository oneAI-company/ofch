//! Zero-dependency lightweight syntax highlighter for OFCH Desktop code blocks.
//! Outputs token spans (`.tok-kw`, `.tok-str`, `.tok-num`, `.tok-cmt`, `.tok-fn`, `.tok-type`,
//! `.tok-prop`, `.tok-op`, `.tok-tag`, `.tok-ins`, `.tok-del`) styled via `--syn-*` CSS variables
//! driven by the active OFCH or imported VS Code / Open VSX theme.

export type SyntaxTokenKind =
  | "plain"
  | "comment"
  | "keyword"
  | "string"
  | "number"
  | "constant"
  | "function"
  | "type"
  | "property"
  | "operator"
  | "tag"
  | "attribute"
  | "inserted"
  | "deleted"
  | "heading";

export interface SyntaxToken {
  kind: SyntaxTokenKind;
  text: string;
}

const KEYWORDS_BY_FAMILY: Record<string, Set<string>> = {
  js: new Set([
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default",
    "delete", "do", "else", "enum", "export", "extends", "finally", "for", "from", "function", "if",
    "implements", "import", "in", "instanceof", "interface", "let", "new", "of", "package", "private",
    "protected", "public", "readonly", "return", "static", "super", "switch", "this", "throw", "try",
    "type", "typeof", "var", "void", "while", "with", "yield", "as", "keyof", "infer", "satisfies",
  ]),
  rust: new Set([
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use", "where",
    "while", "macro_rules",
  ]),
  python: new Set([
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "match", "case", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
    "yield",
  ]),
  go: new Set([
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for",
    "func", "go", "goto", "if", "import", "interface", "map", "package", "range", "return", "select",
    "struct", "switch", "type", "var",
  ]),
  shell: new Set([
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case", "esac",
    "function", "return", "exit", "export", "local", "readonly", "set", "unset", "shift", "trap",
    "exec", "eval", "source",
  ]),
  sql: new Set([
    "select", "from", "where", "join", "left", "right", "inner", "outer", "on", "group", "by",
    "order", "having", "limit", "offset", "insert", "into", "values", "update", "set", "delete",
    "create", "table", "index", "alter", "drop", "as", "and", "or", "not", "in", "is", "null",
    "distinct", "union", "all", "case", "when", "then", "else", "end", "with", "returning",
  ]),
  c_like: new Set([
    "auto", "break", "case", "catch", "class", "const", "continue", "default", "do", "else", "enum",
    "extern", "final", "finally", "for", "func", "guard", "if", "import", "in", "inline", "interface",
    "let", "namespace", "new", "override", "package", "private", "protected", "protocol", "public",
    "return", "sizeof", "static", "struct", "super", "switch", "template", "this", "throw", "throws",
    "try", "typedef", "typename", "union", "using", "var", "virtual", "void", "volatile", "while",
  ]),
};

const CONSTANTS = new Set([
  "true", "false", "null", "undefined", "None", "True", "False", "nil", "NaN", "Infinity",
  "Some", "Ok", "Err", "SELECT", "FROM", "WHERE",
]);

function normalizeLangFamily(rawLang: string): string {
  const l = (rawLang || "").trim().toLowerCase();
  if (["ts", "tsx", "typescript", "js", "jsx", "javascript", "mjs", "cjs"].includes(l)) return "js";
  if (["rs", "rust"].includes(l)) return "rust";
  if (["py", "python", "python3"].includes(l)) return "python";
  if (["go", "golang"].includes(l)) return "go";
  if (["sh", "bash", "zsh", "shell", "console", "terminal"].includes(l)) return "shell";
  if (["json", "jsonc"].includes(l)) return "json";
  if (["css", "scss", "less"].includes(l)) return "css";
  if (["html", "xml", "svg"].includes(l)) return "html";
  if (["sql", "postgres", "sqlite"].includes(l)) return "sql";
  if (["yaml", "yml", "toml"].includes(l)) return "yaml";
  if (["diff", "patch"].includes(l)) return "diff";
  if (["md", "markdown"].includes(l)) return "markdown";
  if (["c", "cpp", "cc", "h", "hpp", "java", "kt", "kotlin", "swift", "dart", "cs", "csharp"].includes(l)) {
    return "c_like";
  }
  return "generic";
}

function tokenizeLineDiff(code: string): SyntaxToken[] {
  const tokens: SyntaxToken[] = [];
  const lines = code.split("\n");
  lines.forEach((line, idx) => {
    let kind: SyntaxTokenKind = "plain";
    if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("@@")) {
      kind = "heading";
    } else if (line.startsWith("+")) {
      kind = "inserted";
    } else if (line.startsWith("-")) {
      kind = "deleted";
    }
    tokens.push({ kind, text: idx < lines.length - 1 ? `${line}\n` : line });
  });
  return tokens;
}

function tokenizeGeneric(code: string, family: string): SyntaxToken[] {
  const out: SyntaxToken[] = [];
  const kw = KEYWORDS_BY_FAMILY[family] || KEYWORDS_BY_FAMILY.js;
  const hashComment = family === "python" || family === "shell" || family === "yaml";
  const slashComment = family !== "python" && family !== "shell" && family !== "yaml";
  const dashComment = family === "sql";

  let i = 0;
  const n = code.length;
  const push = (kind: SyntaxTokenKind, text: string) => {
    if (!text) return;
    const prev = out[out.length - 1];
    if (prev && prev.kind === kind) prev.text += text;
    else out.push({ kind, text });
  };

  while (i < n) {
    const ch = code[i];
    const next = code[i + 1] || "";

    // Comments
    if (slashComment && ch === "/" && next === "/") {
      const end = code.indexOf("\n", i);
      const stop = end === -1 ? n : end;
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (slashComment && ch === "/" && next === "*") {
      const end = code.indexOf("*/", i + 2);
      const stop = end === -1 ? n : end + 2;
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (hashComment && ch === "#") {
      const end = code.indexOf("\n", i);
      const stop = end === -1 ? n : end;
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (dashComment && ch === "-" && next === "-") {
      const end = code.indexOf("\n", i);
      const stop = end === -1 ? n : end;
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }

    // HTML / XML tags
    if (family === "html" && ch === "<") {
      if (code.startsWith("<!--", i)) {
        const end = code.indexOf("-->", i + 4);
        const stop = end === -1 ? n : end + 3;
        push("comment", code.slice(i, stop));
        i = stop;
        continue;
      }
      const m = /^<\/?[A-Za-z][A-Za-z0-9:_-]*/.exec(code.slice(i));
      if (m) {
        push("tag", m[0]);
        i += m[0].length;
        continue;
      }
    }

    // Strings (double, single, backtick)
    if (ch === '"' || ch === "'" || (ch === "`" && family !== "python")) {
      // Rust lifetime `'a` is not a string
      if (family === "rust" && ch === "'" && /[a-zA-Z_]/.test(next) && code[i + 2] !== "'") {
        let j = i + 1;
        while (j < n && /[a-zA-Z0-9_]/.test(code[j])) j++;
        push("type", code.slice(i, j));
        i = j;
        continue;
      }
      let j = i + 1;
      while (j < n) {
        if (code[j] === "\\" && j + 1 < n) {
          j += 2;
          continue;
        }
        if (code[j] === ch) {
          j++;
          break;
        }
        if (ch !== "`" && code[j] === "\n") break;
        j++;
      }
      const strText = code.slice(i, j);
      // JSON property keys: `"foo":`
      if (family === "json" && ch === '"') {
        let k = j;
        while (k < n && (code[k] === " " || code[k] === "\t")) k++;
        push(code[k] === ":" ? "property" : "string", strText);
      } else {
        push("string", strText);
      }
      i = j;
      continue;
    }

    // Numbers (hex, float, int)
    if (
      (ch >= "0" && ch <= "9") &&
      (i === 0 || !/[A-Za-z0-9_$]/.test(code[i - 1]))
    ) {
      let j = i;
      if (ch === "0" && (next === "x" || next === "X" || next === "b" || next === "o")) {
        j += 2;
        while (j < n && /[0-9a-fA-F_]/.test(code[j])) j++;
      } else {
        while (j < n && /[0-9._eE+-]/.test(code[j])) {
          if ((code[j] === "+" || code[j] === "-") && code[j - 1] !== "e" && code[j - 1] !== "E") break;
          j++;
        }
      }
      push("number", code.slice(i, j));
      i = j;
      continue;
    }

    // CSS custom properties `--foo` or selectors / properties
    if (family === "css" && ch === "-" && next === "-") {
      let j = i + 2;
      while (j < n && /[a-zA-Z0-9_-]/.test(code[j])) j++;
      push("property", code.slice(i, j));
      i = j;
      continue;
    }

    // Identifiers, keywords, types, functions
    if (/[A-Za-z_$]/.test(ch)) {
      let j = i + 1;
      while (j < n && /[A-Za-z0-9_$-]/.test(code[j]) && (code[j] !== "-" || family === "css" || family === "yaml")) {
        j++;
      }
      const word = code.slice(i, j);
      const wordCheck = family === "sql" ? word.toLowerCase() : word;
      let k = j;
      while (k < n && code[k] === " ") k++;

      if (family === "yaml" && code[k] === ":" && (i === 0 || code[i - 1] === "\n" || code[i - 1] === " ")) {
        push("property", word);
      } else if (family === "css" && code[k] === ":") {
        push("property", word);
      } else if (family === "html" && code[k] === "=") {
        push("attribute", word);
      } else if (kw.has(wordCheck)) {
        push("keyword", word);
      } else if (CONSTANTS.has(word)) {
        push("constant", word);
      } else if (code[k] === "(" && family !== "json" && family !== "yaml") {
        push("function", word);
      } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && word.length > 1) {
        push("type", word);
      } else {
        push("plain", word);
      }
      i = j;
      continue;
    }

    // Operators
    if ("=+-*/%&|^!<>?:~".includes(ch)) {
      push("operator", ch);
      i++;
      continue;
    }

    push("plain", ch);
    i++;
  }
  return out;
}

const MAX_HIGHLIGHT_CHARS = 32_000;

export function tokenizeCode(code: string, lang: string): SyntaxToken[] {
  if (!code || code.length > MAX_HIGHLIGHT_CHARS) {
    return [{ kind: "plain", text: code }];
  }
  const family = normalizeLangFamily(lang);
  if (family === "diff") {
    return tokenizeLineDiff(code);
  }
  if (family === "markdown") {
    const out: SyntaxToken[] = [];
    const lines = code.split("\n");
    lines.forEach((line, idx) => {
      const kind: SyntaxTokenKind = /^#{1,6}\s/.test(line)
        ? "heading"
        : /^\s*```/.test(line)
          ? "keyword"
          : "plain";
      out.push({ kind, text: idx < lines.length - 1 ? `${line}\n` : line });
    });
    return out;
  }
  return tokenizeGeneric(code, family);
}

export const TOKEN_CLASS_MAP: Record<SyntaxTokenKind, string | null> = {
  plain: null,
  comment: "tok-cmt",
  keyword: "tok-kw",
  string: "tok-str",
  number: "tok-num",
  constant: "tok-const",
  function: "tok-fn",
  type: "tok-type",
  property: "tok-prop",
  operator: "tok-op",
  tag: "tok-tag",
  attribute: "tok-attr",
  inserted: "tok-ins",
  deleted: "tok-del",
  heading: "tok-head",
};
