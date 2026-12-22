//! Durable deferred check-back timers, zero-LLM shell gate watchers, and compiled `oneai-timer` CLI.
//!
//! Design principles:
//! 1. Zero Turn-1 tool bloat: exposed via `oneai-timer` CLI (`oneai-harness --timer-cli`) + `timers/SKILL.md`.
//! 2. Zero LLM tokens while sleeping: Rust polls `--cmd` gate scripts inside the exact same
//!    macOS Seatbelt sandbox + secret redactor, waking the agent ONLY when exit_code == 0 or timeout hits.
//! 3. Survives app restarts and macOS sleep via UTC wall-clock timestamps (`wake_at_ms`) + dispatch receipts.
//! 4. Scoped per-thread HMAC authentication (`X-OneAI-Timer-Token`) so untrusted bash cannot touch other threads.

use crate::security::redact_secrets;
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadTimer {
    pub id: String,
    pub thread_id: String,
    /// "once" | "watch" | "every"
    pub kind: String,
    pub prompt: String,
    pub label: String,
    pub duration_secs: u64,
    pub interval_secs: u64,
    pub max_runs: u32,
    pub runs: u32,
    pub gate_cmd: String,
    /// "armed" | "triggered" | "cancelled" | "expired"
    pub status: String,
    pub created_at_ms: i64,
    pub wake_at_ms: i64,
    pub next_check_at_ms: i64,
    pub last_check_at_ms: i64,
    pub last_check_exit: Option<i32>,
    pub last_check_output: String,
    pub last_dispatched_at_ms: i64,
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Parse human duration strings like `30s`, `5m`, `40m`, `1h30m`, `2h`, `1d`, or plain seconds `90`.
pub fn parse_duration_secs(raw: &str) -> Result<u64, String> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return Err("Duration cannot be empty (examples: 30s, 5m, 40m, 1h30m)".into());
    }
    if let Ok(plain) = s.parse::<u64>() {
        return Ok(plain);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(\d+)\s*([dhms])").unwrap());
    let mut total: u64 = 0;
    let mut matched_len: usize = 0;
    for cap in re.captures_iter(&s) {
        let m = cap.get(0).unwrap();
        matched_len += m.as_str().len();
        let n: u64 = cap[1]
            .parse()
            .map_err(|_| format!("Invalid number in duration `{raw}`"))?;
        let mult: u64 = match &cap[2] {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86400,
            _ => 1,
        };
        total = total.saturating_add(n.saturating_mul(mult));
    }
    let stripped_ws: usize = s.chars().filter(|c| !c.is_whitespace()).count();
    if total == 0 || matched_len < stripped_ws {
        return Err(format!(
            "Could not parse duration `{raw}` (use e.g. 30s, 5m, 40m, 1h30m, 2h)"
        ));
    }
    Ok(total)
}

pub fn format_duration_short(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 {
        if h > 0 { format!("{d}d{h}h") } else { format!("{d}d") }
    } else if h > 0 {
        if m > 0 { format!("{h}h{m}m") } else { format!("{h}h") }
    } else if s > 0 && secs < 300 {
        format!("{m}m{s}s")
    } else {
        format!("{m}m")
    }
}

/// Deterministic zero-LLM guard that catches long blocking foreground `sleep` or `while ... sleep`
/// polling loops inside agent `bash`, guiding the model to use `oneai-timer` instead.
pub fn detect_blocking_sleep_command(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.contains("oneai-timer") {
        return None;
    }

    // 1. Detect `while ... do ... sleep ... done` or `until ... do ... sleep ... done` polling loops
    static LOOP_SLEEP_RE: OnceLock<Regex> = OnceLock::new();
    let loop_re = LOOP_SLEEP_RE.get_or_init(|| {
        Regex::new(r"(?is)\b(?:while|until)\b.{0,220}\bsleep\s+(\d+(?:\.\d+)?)\s*([smhd]?)").unwrap()
    });
    if let Some(cap) = loop_re.captures(trimmed) {
        let secs = sleep_arg_to_secs(&cap[1], &cap[2]);
        if secs >= 5 {
            return Some(format!(
                "[Harness guard] Blocked foreground polling loop (`while/until ... sleep {}`) in bash — never tie up turns polling.\n\
                 Use `oneai-timer watch` so Rust polls at $0.00 LLM cost and wakes you the instant it succeeds:\n\
                   oneai-timer watch {} --timeout 45m --cmd \"<single check command exiting 0 when ready>\" --prompt \"<next step>\"\n\
                 Or for a simple timed check-back:\n\
                   oneai-timer in 10m --prompt \"<what to check>\"\n\
                 Then end your turn cleanly without calling bash again.",
                cap.get(0).map(|m| m.as_str()).unwrap_or("sleep"),
                format_duration_short(secs.clamp(10, 300))
            ));
        }
    }

    // 2. Detect standalone or chained long `sleep >= 30s` (e.g. `sleep 60`, `sleep 5m`, `sleep 2400 && ...`)
    static LONG_SLEEP_RE: OnceLock<Regex> = OnceLock::new();
    let sleep_re = LONG_SLEEP_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[;&|\n]\s*)sleep\s+(\d+(?:\.\d+)?)\s*([smhd]?)\b").unwrap()
    });
    for cap in sleep_re.captures_iter(trimmed) {
        let secs = sleep_arg_to_secs(&cap[1], &cap[2]);
        if secs >= 30 {
            return Some(format!(
                "[Harness guard] Blocked long foreground `sleep {}` ({}) in bash — never burn turn timeouts waiting.\n\
                 Schedule a zero-token wakeup with `oneai-timer` instead:\n\
                   oneai-timer in {} --prompt \"<what to check when timer fires>\"\n\
                 Or watch a shell condition at $0.00 LLM cost:\n\
                   oneai-timer watch 30s --timeout {} --cmd \"<check exiting 0 when ready>\" --prompt \"<next step>\"\n\
                 Then end your turn cleanly without calling bash again.",
                format!("{}{}", &cap[1], &cap[2]),
                format_duration_short(secs),
                format_duration_short(secs),
                format_duration_short(secs.max(60)),
            ));
        }
    }

    None
}

fn sleep_arg_to_secs(num: &str, unit: &str) -> u64 {
    let val: f64 = num.parse().unwrap_or(0.0);
    let mult = match unit.to_lowercase().as_str() {
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => 1.0,
    };
    (val * mult).round().max(0.0) as u64
}

pub fn build_wakeup_prompt(timer: &ThreadTimer, reason: &str, queued_user_notes: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    match timer.kind.as_str() {
        "watch" => {
            parts.push(format!(
                "[Automatic wakeup · watcher `{}` ({}) — {}]",
                timer.id, timer.label, reason
            ));
            if !timer.gate_cmd.trim().is_empty() {
                parts.push(format!("Watched command: `{}`", timer.gate_cmd.trim()));
            }
            if let Some(rc) = timer.last_check_exit {
                let tail = redact_secrets(&timer.last_check_output);
                let snippet: String = tail.trim().chars().take(1200).collect();
                if snippet.is_empty() {
                    parts.push(format!("Last check exit code: {rc}"));
                } else {
                    parts.push(format!("Last check (exit {rc}):\n```\n{snippet}\n```"));
                }
            }
        }
        "every" => {
            parts.push(format!(
                "[Automatic wakeup · recurring timer `{}` ({}) — run {}/{} ({})]",
                timer.id,
                timer.label,
                timer.runs.max(1),
                timer.max_runs,
                reason
            ));
        }
        _ => {
            parts.push(format!(
                "[Automatic wakeup · timer `{}` ({}) — {}]",
                timer.id, timer.label, reason
            ));
        }
    }
    parts.push(timer.prompt.trim().to_string());

    if !queued_user_notes.is_empty() {
        let mut block = String::from("\n[Queued user instructions added while waiting]:");
        for (idx, q) in queued_user_notes.iter().enumerate() {
            block.push_str(&format!("\n{}. {}", idx + 1, q.trim()));
        }
        parts.push(block);
    }

    parts.join("\n\n")
}

/// Zero-Python compiled `oneai-timer` CLI mode invoked via `oneai-harness --timer-cli <subcmd> ...`.
pub fn run_timer_cli(args: &[String]) -> i32 {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!(
            "Usage: oneai-timer <command> [options]\n\
             \x20 in <duration> --prompt \"...\" [--label \"...\"]\n\
             \x20     One-shot deferred wakeup (e.g. `oneai-timer in 40m --prompt \"Check benchmark\"`)\n\
             \x20 watch <interval> --timeout <dur> --cmd \"<shell check>\" --prompt \"...\" [--label \"...\"]\n\
             \x20     Zero-LLM gate watcher: polls --cmd every <interval>, wakes immediately on exit 0 or timeout\n\
             \x20 every <interval> [--max <N>] --prompt \"...\" [--label \"...\"]\n\
             \x20     Recurring check-back up to N times (default max 8)\n\
             \x20 list\n\
             \x20     Show active timers on this thread\n\
             \x20 cancel <timer_id|all>\n\
             \x20     Cancel an armed timer"
        );
        return 0;
    }

    let base = std::env::var("ONEAI_DAEMON_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:4110".into())
        .trim_end_matches('/')
        .to_string();
    let tid = std::env::var("ONEAI_THREAD_ID").unwrap_or_default().trim().to_string();
    let ttok = std::env::var("ONEAI_TIMER_TOKEN").unwrap_or_default().trim().to_string();
    if tid.is_empty() {
        eprintln!("Error: ONEAI_THREAD_ID is not set in this shell.");
        return 2;
    }

    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Runtime error: {e}");
            return 1;
        }
    };
    let client = crate::transport::build_standard_local_client(15);

    let sub = args[0].to_lowercase();
    match sub.as_str() {
        "list" | "ls" => {
            let url = format!("{base}/api/threads/{tid}/timers");
            let res = rt.block_on(async {
                let mut req = client.get(&url);
                if !ttok.is_empty() {
                    req = req.header("X-OneAI-Timer-Token", &ttok);
                }
                req.send().await
            });
            match res {
                Ok(r) => {
                    let ok = r.status().is_success();
                    let body: Value = rt.block_on(r.json()).unwrap_or_else(|_| json!({}));
                    if !ok {
                        eprintln!("Error: {}", body.get("detail").and_then(|v| v.as_str()).unwrap_or("request failed"));
                        return 1;
                    }
                    let timers = body.get("timers").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    if timers.is_empty() {
                        println!("No active timers on this thread.");
                    } else {
                        let now = now_ms();
                        for t in timers {
                            let id = t.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                            let label = t.get("label").and_then(|v| v.as_str()).unwrap_or("");
                            let wake = t.get("wake_at_ms").and_then(|v| v.as_i64()).unwrap_or(now);
                            let rem = ((wake - now).max(0) / 1000) as u64;
                            println!("{id}  [{kind}]  {label}  ({} left)", format_duration_short(rem));
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("Error contacting One AI daemon: {e}");
                    1
                }
            }
        }
        "cancel" | "rm" | "delete" => {
            if args.len() < 2 {
                eprintln!("Usage: oneai-timer cancel <timer_id|all>");
                return 2;
            }
            let target = args[1].trim();
            let url = format!("{base}/api/threads/{tid}/timers/{target}");
            let res = rt.block_on(async {
                let mut req = client.delete(&url);
                if !ttok.is_empty() {
                    req = req.header("X-OneAI-Timer-Token", &ttok);
                }
                req.send().await
            });
            match res {
                Ok(r) => {
                    let ok = r.status().is_success();
                    let body: Value = rt.block_on(r.json()).unwrap_or_else(|_| json!({}));
                    if !ok {
                        eprintln!("Error: {}", body.get("detail").and_then(|v| v.as_str()).unwrap_or("cancel failed"));
                        return 1;
                    }
                    println!("Cancelled timer `{target}`.");
                    0
                }
                Err(e) => {
                    eprintln!("Error contacting One AI daemon: {e}");
                    1
                }
            }
        }
        "in" | "after" | "watch" | "every" => {
            let Some(parsed) = parse_schedule_cli_args(&sub, &args[1..]) else {
                return 2;
            };
            let url = format!("{base}/api/threads/{tid}/timers");
            let res = rt.block_on(async {
                let mut req = client.post(&url).json(&parsed);
                if !ttok.is_empty() {
                    req = req.header("X-OneAI-Timer-Token", &ttok);
                }
                req.send().await
            });
            match res {
                Ok(r) => {
                    let ok = r.status().is_success();
                    let body: Value = rt.block_on(r.json()).unwrap_or_else(|_| json!({}));
                    if !ok {
                        eprintln!("Error: {}", body.get("detail").and_then(|v| v.as_str()).unwrap_or("schedule failed"));
                        return 1;
                    }
                    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("tmr");
                    let label = body.get("label").and_then(|v| v.as_str()).unwrap_or("");
                    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("once");
                    println!(
                        "Armed {kind} timer `{id}` ({label}).\n\
                         End your turn now without calling bash or sleep — this thread will sleep at $0.00 and wake automatically when ready."
                    );
                    0
                }
                Err(e) => {
                    eprintln!("Error contacting One AI daemon: {e}");
                    1
                }
            }
        }
        _ => {
            eprintln!("Unknown subcommand `{sub}`. Run `oneai-timer --help`.");
            2
        }
    }
}

fn parse_schedule_cli_args(sub: &str, rest: &[String]) -> Option<Value> {
    if rest.is_empty() {
        eprintln!("Missing duration argument. Run `oneai-timer --help`.");
        return None;
    }
    let first_dur = match parse_duration_secs(&rest[0]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error: {e}");
            return None;
        }
    };

    let mut prompt = String::new();
    let mut label = String::new();
    let mut gate_cmd = String::new();
    let mut timeout_secs: Option<u64> = None;
    let mut max_runs: u32 = if sub == "every" { 8 } else { 1 };

    let mut i = 1;
    while i < rest.len() {
        match rest[i].as_str() {
            "--prompt" | "-p" if i + 1 < rest.len() => {
                prompt = rest[i + 1].clone();
                i += 2;
            }
            "--label" | "-l" if i + 1 < rest.len() => {
                label = rest[i + 1].clone();
                i += 2;
            }
            "--cmd" | "--gate" | "-c" if i + 1 < rest.len() => {
                gate_cmd = rest[i + 1].clone();
                i += 2;
            }
            "--timeout" | "-t" if i + 1 < rest.len() => match parse_duration_secs(&rest[i + 1]) {
                Ok(s) => {
                    timeout_secs = Some(s);
                    i += 2;
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return None;
                }
            },
            "--max" | "-m" if i + 1 < rest.len() => {
                max_runs = rest[i + 1].parse::<u32>().unwrap_or(8).clamp(1, 50);
                i += 2;
            }
            other => {
                if prompt.is_empty() && !other.starts_with('-') {
                    prompt = other.to_string();
                }
                i += 1;
            }
        }
    }

    if prompt.trim().is_empty() {
        eprintln!("Error: --prompt \"...\" is required.");
        return None;
    }

    match sub {
        "watch" => {
            if gate_cmd.trim().is_empty() {
                eprintln!("Error: `oneai-timer watch` requires --cmd \"<shell command exiting 0 when ready>\".");
                return None;
            }
            let interval_secs = first_dur.clamp(5, 3600);
            let dur_secs = timeout_secs.unwrap_or(1800).clamp(15, 86400);
            Some(json!({
                "kind": "watch",
                "interval_secs": interval_secs,
                "duration_secs": dur_secs,
                "gate_cmd": gate_cmd,
                "prompt": prompt,
                "label": label,
                "max_runs": 1,
            }))
        }
        "every" => {
            let interval_secs = first_dur.clamp(30, 86400);
            Some(json!({
                "kind": "every",
                "interval_secs": interval_secs,
                "duration_secs": interval_secs,
                "gate_cmd": "",
                "prompt": prompt,
                "label": label,
                "max_runs": max_runs.clamp(1, 50),
            }))
        }
        _ => {
            let dur_secs = first_dur.clamp(5, 604800);
            Some(json!({
                "kind": "once",
                "interval_secs": 0,
                "duration_secs": dur_secs,
                "gate_cmd": "",
                "prompt": prompt,
                "label": label,
                "max_runs": 1,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_duration_secs_variants() {
        assert_eq!(parse_duration_secs("30s").unwrap(), 30);
        assert_eq!(parse_duration_secs("40m").unwrap(), 2400);
        assert_eq!(parse_duration_secs("1h30m").unwrap(), 5400);
        assert_eq!(parse_duration_secs("2h").unwrap(), 7200);
        assert_eq!(parse_duration_secs("1d").unwrap(), 86400);
        assert_eq!(parse_duration_secs("90").unwrap(), 90);
        assert!(parse_duration_secs("").is_err());
        assert!(parse_duration_secs("soon").is_err());
    }

    #[test]
    fn test_blocking_sleep_guard_catches_long_sleeps_and_polling_loops() {
        // Short 2s sleep after starting a dev server is totally fine
        assert!(detect_blocking_sleep_command("npm run dev & sleep 2 && curl http://127.0.0.1:3000").is_none());
        // Already calling oneai-timer is always allowed
        assert!(detect_blocking_sleep_command("oneai-timer in 40m --prompt 'check'").is_none());
        // Long sleep >= 30s is intercepted with actionable oneai-timer guidance
        assert!(detect_blocking_sleep_command("sleep 120 && echo done").is_some());
        assert!(detect_blocking_sleep_command("sleep 5m").is_some());
        // Polling while loop with sleep >= 5s is intercepted
        assert!(detect_blocking_sleep_command("while true; do gh run view 1; sleep 15; done").is_some());
    }
}
