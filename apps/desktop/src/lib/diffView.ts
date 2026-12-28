import type { DiffFile, DiffLine } from "./types";

export interface SplitDiffRow {
  kind: "hunk" | "pair";
  hunkText?: string;
  left?: DiffLine | null;
  right?: DiffLine | null;
}

export interface DiffFileSearchHit {
  file: DiffFile;
  matchingLines: number;
  pathMatched: boolean;
}

function normalizeWs(s: string): string {
  return s.replace(/\s+/g, " ").trim();
}

/** True when a deletion + addition pair only differs in whitespace/indentation. */
export function isWhitespaceOnlyChange(delText: string, addText: string): boolean {
  return normalizeWs(delText) === normalizeWs(addText);
}

/**
 * Filter unified diff lines when `ignoreWhitespace` is enabled:
 * pairs adjacent `del` and `add` runs and converts whitespace-only line pairs into context lines.
 */
export function filterUnifiedDiffLines(
  lines: DiffLine[],
  ignoreWhitespace: boolean,
): { lines: DiffLine[]; hiddenCount: number } {
  if (!ignoreWhitespace) {
    return { lines, hiddenCount: 0 };
  }
  const out: DiffLine[] = [];
  let hiddenCount = 0;
  let i = 0;
  while (i < lines.length) {
    if (lines[i].t !== "del") {
      if (lines[i].t === "add" && lines[i].text.trim() === "") {
        hiddenCount += 1;
        out.push({ ...lines[i], t: "ctx", s: " " });
      } else {
        out.push(lines[i]);
      }
      i += 1;
      continue;
    }
    const dels: DiffLine[] = [];
    while (i < lines.length && lines[i].t === "del") {
      dels.push(lines[i]);
      i += 1;
    }
    const adds: DiffLine[] = [];
    while (i < lines.length && lines[i].t === "add") {
      adds.push(lines[i]);
      i += 1;
    }
    const pairLen = Math.min(dels.length, adds.length);
    const keepDels: DiffLine[] = [];
    const keepAdds: DiffLine[] = [];
    for (let k = 0; k < pairLen; k++) {
      if (isWhitespaceOnlyChange(dels[k].text, adds[k].text)) {
        hiddenCount += 1;
        keepAdds.push({ ...adds[k], t: "ctx", s: " " });
      } else {
        keepDels.push(dels[k]);
        keepAdds.push(adds[k]);
      }
    }
    for (let k = pairLen; k < dels.length; k++) {
      if (dels[k].text.trim() === "") hiddenCount += 1;
      else keepDels.push(dels[k]);
    }
    for (let k = pairLen; k < adds.length; k++) {
      if (adds[k].text.trim() === "") {
        hiddenCount += 1;
        keepAdds.push({ ...adds[k], t: "ctx", s: " " });
      } else {
        keepAdds.push(adds[k]);
      }
    }
    out.push(...keepDels, ...keepAdds);
  }
  return { lines: out, hiddenCount };
}

/**
 * Convert unified diff lines into side-by-side paired rows for Split view.
 */
export function pairSplitDiffLines(
  lines: DiffLine[],
  ignoreWhitespace: boolean,
): { rows: SplitDiffRow[]; hiddenCount: number } {
  const rows: SplitDiffRow[] = [];
  let hiddenCount = 0;
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i];
    if (cur.t === "hunk") {
      rows.push({ kind: "hunk", hunkText: cur.text });
      i += 1;
      continue;
    }
    if (cur.t === "ctx") {
      rows.push({ kind: "pair", left: cur, right: cur });
      i += 1;
      continue;
    }
    const dels: DiffLine[] = [];
    while (i < lines.length && lines[i].t === "del") {
      dels.push(lines[i]);
      i += 1;
    }
    const adds: DiffLine[] = [];
    while (i < lines.length && lines[i].t === "add") {
      adds.push(lines[i]);
      i += 1;
    }
    const maxLen = Math.max(dels.length, adds.length);
    for (let k = 0; k < maxLen; k++) {
      const l = dels[k] || null;
      const r = adds[k] || null;
      if (ignoreWhitespace && l && r && isWhitespaceOnlyChange(l.text, r.text)) {
        hiddenCount += 1;
        rows.push({
          kind: "pair",
          left: { ...l, t: "ctx", s: " " },
          right: { ...r, t: "ctx", s: " " },
        });
      } else if (ignoreWhitespace && !l && r && r.text.trim() === "") {
        hiddenCount += 1;
        rows.push({ kind: "pair", left: null, right: { ...r, t: "ctx", s: " " } });
      } else if (ignoreWhitespace && l && !r && l.text.trim() === "") {
        hiddenCount += 1;
      } else {
        rows.push({ kind: "pair", left: l, right: r });
      }
    }
  }
  return { rows, hiddenCount };
}

/**
 * Search across all diff files (both file paths and every hunk line, even when collapsed).
 */
export function filterDiffFilesByQuery(files: DiffFile[], query: string): DiffFileSearchHit[] {
  const q = query.trim().toLowerCase();
  if (!q) {
    return files.map((file) => ({ file, matchingLines: 0, pathMatched: false }));
  }
  const hits: DiffFileSearchHit[] = [];
  for (const file of files) {
    const pathMatched = file.path.toLowerCase().includes(q);
    let matchingLines = 0;
    for (const line of file.lines) {
      if (line.t !== "hunk" && line.text.toLowerCase().includes(q)) {
        matchingLines += 1;
      }
    }
    if (pathMatched || matchingLines > 0) {
      hits.push({ file, matchingLines, pathMatched });
    }
  }
  return hits;
}
