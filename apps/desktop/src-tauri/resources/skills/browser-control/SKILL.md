---
name: browser-control
description: Drive the live embedded Chrome browser via `oneai-browser` CLI (open URLs, inspect interactive DOM refs, click, fill forms, read console/network errors, and capture screenshots for `view_image`). Use whenever verifying a web UI, localhost app, or live web page.
---

# Live Browser Control (`oneai-browser`)

`oneai-browser` controls the persistent Chrome instance shared live with the **Browser** tab in One AI Harness's Inspector (cookies, tabs, and state persist across turns in an isolated profile).

## Commands
- `oneai-browser open <url>` — navigate to a URL (supports `localhost:PORT`), capture console/network errors, print numbered interactive elements `[e1]..[e45]`, and save `browser-latest.png`.
- `oneai-browser snapshot` — refresh numbered interactive elements `[e1]..[e45]` and visible text excerpt.
- `oneai-browser click <eN|css_selector>` — click an element by ref (`e3`) or CSS selector (`#submit`).
- `oneai-browser fill <eN|css_selector> "<text>" [--submit]` — fill an input/textarea (optionally press Enter).
- `oneai-browser press <key>` — send `Enter`, `Escape`, `Tab`, `ArrowDown`, etc.
- `oneai-browser scroll <down|up> [px]` — scroll vertically (default `600`).
- `oneai-browser eval "<js>"` — evaluate JavaScript in page context and print return value.
- `oneai-browser console` — dump recent console logs, uncaught JS exceptions, and HTTP >=400 / failed network calls.
- `oneai-browser screenshot [name.png]` — save full PNG into `$SESSION_LOGS/name.png`.
- `oneai-browser back | forward | reload | close`

## Visual QA Loop
1. Run `oneai-browser open http://localhost:3000` (or target URL).
2. Check printed console/network errors and interactive `[eN]` refs.
3. Call `view_image` on the printed `Screenshot saved: ...` path to verify layout, alignment, colors, and rendered components visually.
4. Never attempt to bypass CAPTCHAs or bot challenges — if a page requires login or verification, ask the user to interact directly in the **Browser** tab (or pop out Chrome), then continue.
