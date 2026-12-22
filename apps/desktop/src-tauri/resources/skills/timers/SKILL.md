---
name: timers
description: Schedule zero-token deferred check-backs (`oneai-timer in <dur>`) or zero-LLM shell gate watchers (`oneai-timer watch <interval> --cmd "..."`) whenever a task needs to wait on long builds, CI runs, deploys, or benchmarks instead of blocking bash with `sleep`.
---

# Deferred Check-Backs & Zero-LLM Watchers (`oneai-timer`)

Use `oneai-timer` whenever an external job, CI pipeline, deployment, or benchmark takes **more than ~30 seconds** and you need to observe or check back later. **Never block `bash` with long `sleep` or polling loops** — sleeping in `bash` hits timeouts, wastes foreground turns, and blocks user interaction.

## Choosing the Right Mode

1. **Zero-LLM Condition Watcher (Preferred whenever you can check status via a command):**
   ```bash
   oneai-timer watch 30s --timeout 45m \
     --cmd "gh run view 12345 --json status -q .status | grep -qx completed" \
     --label "CI run #12345" \
     --prompt "CI run #12345 completed. Inspect results, fix any failures, and report back."
   ```
   - The harness polls `--cmd` locally in pure Rust with **$0.00 LLM cost** every `<interval>` (min `5s`, default `30s`).
   - The instant `--cmd` exits `0`, your thread wakes up automatically with the command output + your `--prompt`.
   - If `--timeout` expires first, you still wake up with the last check's exit code and output so you can decide what to do next.

2. **One-Shot Deferred Timer (when there is no cheap exit-0 gate or you want a check-in at a specific delay):**
   ```bash
   oneai-timer in 40m \
     --label "40m benchmark check" \
     --prompt "Check benchmark progress, verify completion, and commit/push results if finished."
   ```
   - Supports `30s`, `5m`, `40m`, `1h30m`, `2h`, `1d`.
   - Survives app restarts and Mac sleep via UTC wall-clock timestamps.

3. **Recurring Check (capped to protect spend):**
   ```bash
   oneai-timer every 15m --max 6 \
     --label "Monitor rollout" \
     --prompt "Check Cloud Run error logs and latency; cancel timer once rollout is healthy."
   ```

4. **Inspect or Cancel Active Timers:**
   ```bash
   oneai-timer list
   oneai-timer cancel <timer_id>
   oneai-timer cancel all
   ```

## Critical Rule: End Your Turn Immediately After Scheduling
Once `oneai-timer` confirms the timer/watcher is armed, briefly tell the user what you scheduled and **stop calling tools** so your turn finishes cleanly. The thread enters `waiting` state ($0.00 cost while sleeping) and wakes you automatically when ready.
