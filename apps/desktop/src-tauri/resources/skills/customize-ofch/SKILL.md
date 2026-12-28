---
name: customize-ofch
description: Restyle OFCH Desktop and CLI live (colors, custom themes, sandboxed CSS, background images) or rearrange sidebar thread rows whenever the user asks to change OFCH's look, theme, palette, or sidebar layout.
---

# Customizing OFCH Live (`ofch theme`)

Use `ofch theme` **only when the user explicitly asks to restyle OFCH or customize sidebar thread rows**. Changes apply live to OFCH Desktop and sync to the Rust CLI immediately.

## 1. Always Read the Live Guide & State First
```bash
ofch theme guide
ofch theme show
```
`ofch theme guide` prints the exact theme JSON format, every guaranteed stable `data-*` CSS selector, and all valid sidebar row items.

## 2. Switch to an Existing Preset or Custom Theme
```bash
ofch theme set tokyo-night
ofch theme set light --appearance system
```

## 3. Create & Activate a Custom Theme (Minimal Seed or Full Palette + CSS)
You can publish using minimal seed colors (`canvas` + `accent`, which auto-harmonizes the other 7 tokens) or explicit `tokens` + optional `syntax` colors + optional sandboxed `css`:
```bash
ofch theme publish --json '{
  "name": "Kanagawa Wave",
  "mode": "dark",
  "canvas": "#1f1f28",
  "accent": "#7e9cd8",
  "css": "[data-slot=\"sidebar\"] { border-right-width: 1px; }"
}'
```
- **CSS safety rules:** `@import`, `@font-face`, `image-set()`, `src()`, and external `url(...)` are blocked. Only `data:image/*` and `#id` are allowed.
- **Stable selectors only:** Target `[data-slot="sidebar"]`, `[data-slot="titlebar"]`, `[data-slot="chat-header"]`, `[data-workspace-area="conversation"]`, `[data-thread-item]`, `[data-slot="composer"]`, `[data-code-block]`, etc.
- **Background image:** Save a `.webp`, `.png`, or `.jpg` (<= 16 MB) at `<themes_dir>/<theme-id>.webp` (from `ofch theme show`), then reference `background: var(--theme-background-image) center / cover no-repeat;` in `css`.

## 4. Rearrange Sidebar Thread Rows
```bash
ofch theme layout --json '{
  "top": ["status", "title:truncate", "spacer", "time"],
  "middle": ["branch:wide", "spacer", "model", "cost"],
  "bottom": [],
  "hidden": ["worktree", "turns", "folders", "pin", "timer"],
  "keep": []
}'
```
- Valid items: `status`, `title` (`truncate` | `wrap`, cannot be hidden), `branch` (`wide` | `compact`), `worktree`, `model`, `cost`, `turns`, `time`, `folders`, `pin`, `timer`, `spacer` (up to 6).
- Pass `ofch theme layout --reset` to restore OFCH's clean single-line default.

## 5. Undo / Recovery
- Switch back to stock theme: `ofch theme set light` or `ofch theme set dark`
- Reset everything (theme, fonts, density, width, panel sizes/dock, diff view, sidebar rows) to OFCH defaults: `ofch theme reset`
- Strip custom CSS if something hid a control: `ofch theme clear-css`
- Ask the user how it looks after small incremental changes.
