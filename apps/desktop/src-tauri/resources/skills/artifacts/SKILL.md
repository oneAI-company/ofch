---
name: artifacts
description: Create and iterate on rich visual artifacts (.html interactive prototypes/charts, .mmd Mermaid diagrams, .svg graphics, .md reports, .csv tables) in $ONEAI_ARTIFACTS_DIR so they render live in the Artifacts pane with version history.
---

# Creating Artifacts (`$ONEAI_ARTIFACTS_DIR`)

Write standalone deliverables directly into `$ONEAI_ARTIFACTS_DIR` via `bash`. Every file created or updated there is automatically versioned (`v1`, `v2`, `v3`) and rendered live in One AI Harness's **Artifacts** pane.

## When to create an artifact
- **Create an artifact** for substantial standalone outputs: interactive HTML prototypes/dashboards/calculators, architecture or sequence diagrams (`.mmd` / `.svg`), structured reports/audits/plans (`.md`), or datasets/comparisons (`.csv`).
- **Reply inline in chat** for short answers, single commands, or quick code explanations.

## Format guidelines
- **Interactive HTML (`.html`):** Keep it self-contained (inline `<style>` and `<script>`, no external CDNs required). Runs inside `<iframe sandbox="allow-scripts">` — avoid `localStorage`, cookies, or `window.top`.
- **Mermaid diagrams (`.mmd`):** Use standard diagram types (`flowchart TD/LR`, `sequenceDiagram`, `stateDiagram-v2`, `classDiagram`, `erDiagram`). Quote node labels containing parentheses, brackets, or colons.
- **SVG (`.svg`):** Include explicit `viewBox` and `xmlns="http://www.w3.org/2000/svg"`.
- **Markdown (`.md`) & CSV (`.csv`):** Use clean GFM tables/headings in `.md` and a header row with properly quoted fields in `.csv`.

## Iteration & versioning
- Overwrite the exact same filename in `$ONEAI_ARTIFACTS_DIR` to snapshot `v1`, `v2`, `v3` automatically.
